//! Presentation metadata is reported beside the fingerprint and never hashed.

use aot_tuner::hw::{parse_vulkaninfo, Graphics, MemoryClass, ProbeFailure, ProbeStatus};
use aot_tuner::presentation::{Presentation, Verification};
use serde_json::{json, Value as Json};
use std::process::Command;

const WINDOWS: &str = include_str!("fixtures/vulkaninfo-presentation-windows.txt");
const LINUX: &str = include_str!("fixtures/vulkaninfo-radv-presentation.txt");
const HYBRID: &str = include_str!("fixtures/vulkaninfo-hybrid-laptop.txt");
const SUMMARY: &str = include_str!("fixtures/vulkaninfo-summary-llvmpipe.txt");

fn classes(report: &str) -> Vec<Option<MemoryClass>> {
    parse_vulkaninfo(report)
        .iter()
        .map(|device| device.memory_class)
        .collect()
}

#[test]
fn radv_layouts_are_classified() {
    for (report, class) in [
        (
            include_str!("fixtures/vulkaninfo-radv-rebar.txt"),
            MemoryClass::DiscreteRebar,
        ),
        (
            include_str!("fixtures/vulkaninfo-radv-split.txt"),
            MemoryClass::DiscreteSplit,
        ),
        (
            include_str!("fixtures/vulkaninfo-radv-apu.txt"),
            MemoryClass::UmaShared,
        ),
        // RADV's VRAM heap holds only what lies outside the aperture.
        (
            include_str!("fixtures/vulkaninfo-radv-partial-aperture.txt"),
            MemoryClass::DiscreteSplit,
        ),
    ] {
        assert_eq!(classes(report), [Some(class)]);
    }
}

#[test]
fn a_real_capture_yields_surfaces_extensions_and_features() {
    let report = Presentation::from_report(&Ok(WINDOWS.into()));
    assert_eq!(report.status, ProbeStatus::Probed);
    assert_eq!(report.verification, Verification::ReportedUnverified);
    let nvidia = report
        .devices
        .iter()
        .find(|device| device.vendor_id == Some(0x10de))
        .unwrap();
    let extensions = nvidia.extensions.as_ref().unwrap();
    for name in [
        "VK_KHR_present_wait2",
        "VK_KHR_present_id2",
        "VK_NV_low_latency2",
        "VK_KHR_swapchain_maintenance1",
    ] {
        assert!(extensions.contains(name), "{name}");
    }
    assert!(!extensions.contains("VK_AMD_anti_lag"));
    assert_eq!(nvidia.features.get("presentWait"), Some(&true));
    let surface = &nvidia.surfaces[0];
    assert_eq!(surface.surface_type, "VK_KHR_win32_surface");
    assert_eq!(surface.present_modes.len(), 5);
    assert_eq!(
        (surface.min_image_count, surface.max_image_count),
        (Some(2), Some(8))
    );
    assert_eq!(surface.present_wait2, Some(true));
    let intel = &report.devices[0];
    assert_eq!(intel.surfaces[0].present_modes.len(), 2);
    assert_eq!(intel.surfaces[0].present_wait2, None);
    assert!(!intel
        .extensions
        .as_ref()
        .unwrap()
        .contains("VK_KHR_present_wait2"));
}

#[test]
fn linux_latency_hooks_and_the_installed_layer_are_listed() {
    let report = Presentation::from_report(&Ok(LINUX.into()));
    assert_eq!(report.layers, ["VK_LAYER_KORTHOS_low_latency"]);
    let device = &report.devices[0];
    assert!(device
        .extensions
        .as_ref()
        .unwrap()
        .contains("VK_AMD_anti_lag"));
    assert_eq!(device.features.get("antiLag"), Some(&true));
    let surface = &device.surfaces[0];
    assert_eq!(
        surface.present_modes,
        ["PRESENT_MODE_FIFO_KHR", "PRESENT_MODE_MAILBOX_KHR"]
    );
    assert_eq!(surface.max_image_count, Some(0));
    assert_eq!(surface.present_wait2, Some(false));
}

#[test]
fn what_a_report_omits_stays_unknown() {
    let report = Presentation::from_report(&Ok(SUMMARY.into()));
    let device = &report.devices[0];
    assert_eq!(device.extensions, None);
    assert!(device.features.is_empty() && device.surfaces.is_empty());
    let failed = Presentation::from_report(&Err(ProbeFailure::Missing));
    assert_eq!(failed.status, ProbeStatus::Missing);
    assert!(failed.devices.is_empty());
}

/// Recorded from the 5775ef0 binary, so existing consumers see no churn.
#[test]
fn h_hw_and_graphics_hash_are_unchanged_since_commit_3() {
    let temp = tempfile::tempdir().unwrap();
    let report = temp.path().join("vulkan.txt");
    std::fs::write(&report, HYBRID.replace("\r\n", "\n")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
        .args(["discover", "--sysfs"])
        .arg(temp.path())
        .arg("--vulkan-report")
        .arg(&report)
        .output()
        .unwrap();
    assert!(output.status.success());
    let parsed: Json = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        parsed["h_hw"],
        json!("f7d01c0cdb73344653f13063398d5db330dc76d6aabc17deccc163f41d401fb6")
    );
    assert_eq!(
        parsed["graphics_hash"],
        json!("e51b1f7ba01982310a9dbdbc796494d7bde9c1b807606fa02e7874ff2115dc06")
    );
    assert_eq!(
        parsed["graphics_hash"],
        json!(Graphics::from_report(&Ok(HYBRID.into()))
            .hash()
            .unwrap()
            .to_string())
    );
    assert_eq!(
        parsed["presentation"]["verification"],
        "reported_unverified"
    );
}
