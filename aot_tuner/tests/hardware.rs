use aot_tuner::fingerprint::{DeviceModel, Evidence, Fingerprint};
use aot_tuner::hw::{
    parse_vulkaninfo, pci_gpus, DeviceType, Graphics, MemoryClass, ProbeFailure, ProbeStatus,
    VulkanInfo, VulkanProbe,
};
use serde_json::{json, Value as Json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Trimmed from a real hybrid Intel + NVIDIA laptop capture, identifiers replaced.
const HYBRID: &str = include_str!("fixtures/vulkaninfo-hybrid-laptop.txt");
const LLVMPIPE: &str = include_str!("fixtures/vulkaninfo-summary-llvmpipe.txt");

/// Synthetic: a discrete card with the classic 256 MiB aperture.
const SPLIT: &str = "GPU0:
VkPhysicalDeviceProperties:
\tvendorID          = 0x1002
\tdeviceID          = 0x73bf
\tdeviceType        = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
VkPhysicalDeviceMemoryProperties:
memoryHeaps: count = 3
\tmemoryHeaps[0]:
\t\tsize   = 16911433728 (0x3f0000000) (15.75 GiB)
\t\tflags: count = 1
\t\t\tMEMORY_HEAP_DEVICE_LOCAL_BIT
\tmemoryHeaps[1]:
\t\tsize   = 16911433728 (0x3f0000000) (15.75 GiB)
\t\tflags:
\t\t\tNone
\tmemoryHeaps[2]:
\t\tsize   = 268435456 (0x10000000) (256.00 MiB)
\t\tflags: count = 1
\t\t\tMEMORY_HEAP_DEVICE_LOCAL_BIT
memoryTypes: count = 3
\tmemoryTypes[0]:
\t\theapIndex     = 0
\t\tpropertyFlags = 0x0001: count = 1
\t\t\tMEMORY_PROPERTY_DEVICE_LOCAL_BIT
\tmemoryTypes[1]:
\t\theapIndex     = 1
\t\tpropertyFlags = 0x0006: count = 2
\t\t\tMEMORY_PROPERTY_HOST_VISIBLE_BIT
\t\t\tMEMORY_PROPERTY_HOST_COHERENT_BIT
\tmemoryTypes[2]:
\t\theapIndex     = 2
\t\tpropertyFlags = 0x0007: count = 3
\t\t\tMEMORY_PROPERTY_DEVICE_LOCAL_BIT
\t\t\tMEMORY_PROPERTY_HOST_VISIBLE_BIT
\t\t\tMEMORY_PROPERTY_HOST_COHERENT_BIT
";

fn classes(report: &str) -> Vec<(u16, DeviceType, Option<MemoryClass>)> {
    parse_vulkaninfo(report)
        .into_iter()
        .map(|device| (device.vendor_id, device.device_type, device.memory_class))
        .collect()
}

#[test]
fn a_hybrid_laptop_has_one_shared_and_one_rebar_device() {
    // The capture lists the Intel GPU twice.
    assert_eq!(
        classes(HYBRID),
        [
            (
                0x10de,
                DeviceType::Discrete,
                Some(MemoryClass::DiscreteRebar)
            ),
            (0x8086, DeviceType::Integrated, Some(MemoryClass::UmaShared)),
        ]
    );
}

#[test]
fn driver_identity_is_read_and_device_identifiers_are_not() {
    let devices = parse_vulkaninfo(HYBRID);
    let nvidia = &devices[0];
    assert_eq!(nvidia.device_id, 0x27e0);
    assert_eq!(
        nvidia.driver_id.as_deref(),
        Some("DRIVER_ID_NVIDIA_PROPRIETARY")
    );
    assert_eq!(nvidia.driver_name.as_deref(), Some("NVIDIA"));
    assert_eq!(nvidia.driver_info.as_deref(), Some("621.47"));
    assert_eq!(nvidia.api_version.as_deref(), Some("1.4.357"));
    assert_eq!(nvidia.pipeline_cache_uuid.as_ref().unwrap().len(), 36);
    let text = serde_json::to_string(&devices).unwrap();
    assert!(!text.contains("99999999"));
}

#[test]
fn a_small_host_visible_aperture_is_a_split_discrete_device() {
    assert_eq!(
        classes(SPLIT),
        [(
            0x1002,
            DeviceType::Discrete,
            Some(MemoryClass::DiscreteSplit)
        )]
    );
}

#[test]
fn a_software_rasterizer_shares_system_memory() {
    assert_eq!(
        classes(LLVMPIPE),
        [(0x0005, DeviceType::Cpu, Some(MemoryClass::UmaShared))]
    );
}

#[test]
fn a_discrete_device_without_memory_data_is_left_unclassified() {
    let summary = "GPU0:\n\tvendorID = 0x10de\n\tdeviceID = 0x27e0\n\
                   \tdeviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU\n";
    assert_eq!(classes(summary), [(0x10de, DeviceType::Discrete, None)]);
    assert!(classes("Vulkan Instance Version: 1.4.0\n").is_empty());
}

struct Canned(Result<&'static str, ProbeFailure>);

impl VulkanProbe for Canned {
    fn report(&self) -> Result<String, ProbeFailure> {
        self.0.map(str::to_owned)
    }
}

#[test]
fn probe_failures_are_recorded_and_never_invent_devices() {
    for (input, status) in [
        (Err(ProbeFailure::Missing), ProbeStatus::Missing),
        (Err(ProbeFailure::Failed), ProbeStatus::Failed),
        (Err(ProbeFailure::TimedOut), ProbeStatus::TimedOut),
        (Ok("ERROR: no devices"), ProbeStatus::Unparsed),
    ] {
        let graphics = Graphics::probe(&Canned(input));
        assert_eq!(graphics.status, status);
        assert!(graphics.devices.is_empty());
    }
    let graphics = Graphics::probe(&Canned(Ok(HYBRID)));
    assert_eq!(graphics.status, ProbeStatus::Probed);
    assert_ne!(
        graphics.hash().unwrap(),
        Graphics::probe(&Canned(Ok(LLVMPIPE))).hash().unwrap()
    );
}

fn command(program: &str, args: &[&str], timeout_ms: u64) -> VulkanInfo {
    VulkanInfo {
        program: program.into(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        timeout: Duration::from_millis(timeout_ms),
    }
}

#[test]
fn the_subprocess_probe_reports_missing_failing_and_stuck_tools() {
    assert_eq!(
        command("no-such-vulkaninfo", &[], 5_000).report(),
        Err(ProbeFailure::Missing)
    );
    let (failing, stuck) = if cfg!(windows) {
        (
            command("cmd", &["/c", "exit 3"], 5_000),
            command("ping", &["-n", "30", "127.0.0.1"], 200),
        )
    } else {
        (command("false", &[], 5_000), command("sleep", &["30"], 200))
    };
    assert_eq!(failing.report(), Err(ProbeFailure::Failed));
    assert_eq!(stuck.report(), Err(ProbeFailure::TimedOut));
}

fn attribute(root: &Path, path: &str, value: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, format!("{value}\n")).unwrap();
}

fn pci(sys: &Path, address: &str, class: &str, vendor: &str, device: &str) {
    let base = format!("bus/pci/devices/{address}");
    attribute(sys, &format!("{base}/class"), class);
    attribute(sys, &format!("{base}/vendor"), vendor);
    attribute(sys, &format!("{base}/device"), device);
}

fn hybrid_sysfs(sys: &Path) {
    pci(sys, "0000_01_00.0", "0x030000", "0x10de", "0x27e0");
    pci(sys, "0000_00_02.0", "0x030000", "0x8086", "0xa788");
    pci(sys, "0000_00_1f.3", "0x040300", "0x8086", "0x7a50");
    pci(sys, "0000_02_00.0", "0x030200", "bad", "0x0001");
}

fn model(vendor_id: u16, model_id: u32) -> DeviceModel {
    DeviceModel {
        vendor_id,
        model_id,
        firmware: None,
    }
}

#[test]
fn only_well_formed_display_controllers_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    assert!(pci_gpus(temp.path()).is_empty());
    hybrid_sysfs(temp.path());
    assert_eq!(
        pci_gpus(temp.path()),
        [model(0x10de, 0x27e0), model(0x8086, 0xa788)]
    );
}

fn discover(sys: &Path, extra: &[PathBuf]) -> Json {
    let mut process = Command::new(env!("CARGO_BIN_EXE_aot_tuner"));
    process.args(["discover", "--sysfs"]).arg(sys);
    if let [report] = extra {
        process.arg("--vulkan-report").arg(report);
    }
    let output = process.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn discover_reports_gpus_in_h_hw_and_vulkan_beside_it() {
    let temp = tempfile::tempdir().unwrap();
    let sys = temp.path().join("sys");
    hybrid_sysfs(&sys);
    let report = temp.path().join("vulkan.txt");
    fs::write(&report, HYBRID).unwrap();

    let without = discover(&sys, &[]);
    assert_eq!(without["graphics"]["status"], "not_run");
    let with = discover(&sys, &[report]);
    assert_eq!(with["graphics"]["status"], "probed");
    assert_eq!(
        with["graphics"]["devices"][0]["memory_class"],
        "discrete_rebar"
    );
    assert_eq!(with["graphics"]["devices"][1]["memory_class"], "uma_shared");
    assert_ne!(with["graphics_hash"], without["graphics_hash"]);

    // The identity hashes follow sysfs only, so a probe cannot move them.
    assert_eq!(with["h_hw"], without["h_hw"]);
    assert_eq!(with["full_hash"], without["full_hash"]);
    let expected = Fingerprint::new(Evidence {
        pci_gpus: vec![model(0x10de, 0x27e0), model(0x8086, 0xa788)],
        ..Evidence::default()
    })
    .hashes()
    .unwrap();
    assert_eq!(with["h_hw"], json!(expected.h_hw.to_string()));
}
