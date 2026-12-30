#![forbid(unsafe_code)]

mod profile_cli;

use aot_tuner::capability::{Capability, Registry};
use aot_tuner::compare::{compare, Verdict};
use aot_tuner::fingerprint::{canonical_bytes, Evidence, Fingerprint};
use aot_tuner::hw::{pci_gpus, Graphics, ReportFile, VulkanInfo, VulkanProbe};
use aot_tuner::presentation::Presentation;
use aot_tuner::pace::Guard;
use aot_tuner::planner::{Action, ActionNode, Plan, Profile};
use aot_tuner::topology::Sysfs;
use serde_json::json;
use std::env;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "Usage:
  aot_tuner <discover|dry-run> [--sysfs DIR] [--evidence FILE] [--vulkan-report FILE]
  aot_tuner <compile|calibrate> [--profile NAME] [--workload NAME] [--out-dir DIR] [--sysroot DIR]
  aot_tuner compile --calibration FILE [--profile NAME] [--workload NAME] [--out-dir DIR]
  aot_tuner plan --profile NAME [--workload NAME] [--out-dir DIR] [--sysroot DIR]
  aot_tuner <apply|approve-profile> (--plan FILE | --profile NAME) --approve-plan HASH [--dry-run]
  aot_tuner <switch-profile|launch-profile> (--plan FILE | --profile NAME) [--workload NAME] [--out-dir DIR] [--sysroot DIR]
  aot_tuner launch-profile ... [--limiter NAME] [--present-path NAME [--vulkan-report FILE] [--surface-report FILE] [--pacing-guard NAME]]
  aot_tuner serve [--workload NAME] [--out-dir DIR] [--sysroot DIR]
  aot_tuner request-profile NAME [--socket PATH]
  aot_tuner <revert|recover> [--sysroot DIR] [--evidence FILE]
  aot_tuner provision-cgroup [--sysroot DIR]
  aot_tuner pace-report --ps1-log FILE
  aot_tuner pace-compare <LOG|DIR>...
  aot_tuner pacing-guard [REPORT]
  Profiles: performance, balanced, battery
  Workloads: general, nika-interactive, nika-relinked
  Limiters: none, nika-pace, gamescope, driver-low-latency
  Presentation paths: ps1-host, vulkan-host";
const MAX_INPUT_BYTES: u64 = 256 * 1024;
const MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;
/// Where `nika-aotd.socket` listens.
#[cfg(unix)]
const SERVICE_SOCKET: &str = "/run/nika/aotd.sock";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let command = args.next().ok_or(USAGE)?;
    if command == "--help" || command == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    if command == "--calibrate" {
        return profile_cli::run("calibrate", args);
    }
    if let Some(
        command @ ("compile" | "calibrate" | "plan" | "apply" | "approve-profile"
        | "switch-profile" | "launch-profile" | "revert" | "recover" | "serve"
        | "provision-cgroup"),
    ) = command.to_str()
    {
        return profile_cli::run(command, args);
    }
    if command == "pace-report" {
        return pace_report(args);
    }
    if command == "pace-compare" {
        return pace_compare(args);
    }
    if command == "pacing-guard" {
        return pacing_guard(args);
    }
    if command == "request-profile" {
        return request_profile(args);
    }
    let dry_run = match command.to_str() {
        Some("discover") => false,
        Some("dry-run" | "--dry-run") => true,
        _ => return Err(USAGE.into()),
    };
    let mut fixture = None;
    let mut supplied = None;
    let mut vulkan = None;
    while let Some(flag) = args.next() {
        let target = match flag.to_str() {
            Some("--sysfs") if fixture.is_none() => &mut fixture,
            Some("--evidence") if supplied.is_none() => &mut supplied,
            Some("--vulkan-report") if vulkan.is_none() => &mut vulkan,
            _ => return Err(USAGE.into()),
        };
        *target = Some(PathBuf::from(args.next().ok_or(USAGE)?));
    }
    let live = fixture.is_none() && cfg!(target_os = "linux");
    let root = fixture
        .or_else(|| live.then(|| PathBuf::from("/sys")))
        .ok_or("Use --sysfs DIR to supply a Linux sysfs fixture on this platform.")?;
    let sysfs = Sysfs::new(root.clone());
    let evidence = match supplied {
        Some(path) => serde_json::from_slice::<Evidence>(
            &read_bounded(&path).map_err(|_| "Unable to read fingerprint evidence.")?,
        )
        .map_err(|_| "Invalid fingerprint evidence.")?,
        None if live => normalized_evidence(Path::new("/")),
        None => Evidence {
            pci_gpus: pci_gpus(&root),
            ..Evidence::default()
        },
    };
    // One run of the tool feeds both views.
    let probed = match vulkan {
        Some(report) => Some(ReportFile(report).report()),
        None if live => Some(VulkanInfo::system().report()),
        None => None,
    };
    let (graphics, presentation) = probed.map_or_else(
        || (Graphics::not_run(), Presentation::not_run()),
        |report| {
            (
                Graphics::from_report(&report),
                Presentation::from_report(&report),
            )
        },
    );
    let kernel = evidence.software.kernel;
    let fingerprint = Fingerprint::new(evidence);
    let hashes = fingerprint.hashes()?;
    let discovery = Registry::discover(&sysfs, kernel, &Default::default());
    let mut report = json!({
        "schema": 1,
        "fingerprint": fingerprint,
        "full_hash": hashes.full.to_string(),
        "h_hw": hashes.h_hw.to_string(),
        "legacy_h_hw": hashes.legacy.h_hw.to_string(),
        "graphics_hash": graphics.hash()?.to_string(),
        "preferred_gpu": graphics.preferred(),
        "graphics": graphics,
        "presentation": presentation,
        "capabilities": discovery.registry.records().collect::<Vec<_>>(),
        "topology": discovery.topology.ok(),
    });
    if dry_run {
        let capabilities = [
            Capability::CpuTopology,
            Capability::CpuFreqGovernor,
            Capability::TransparentHugePages,
        ];
        let nodes = capabilities.into_iter().zip(1..).map(|(capability, id)| {
            let mut node = ActionNode::new(id, Action::Inspect { capability }, []);
            node.required = false;
            node
        });
        let plan = Plan::build(hashes.full, Profile::Balanced, nodes, &discovery.registry)?;
        report["plan_hash"] = json!(plan.hash()?.to_string());
        report["plan"] = serde_json::to_value(plan)?;
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(&canonical_bytes(&report)?)?;
    stdout.write_all(b"\n")?;
    Ok(())
}

/// Reads one log and writes nothing, so it needs no fixture root or privileges.
fn pace_report(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (Some(flag), Some(file), None) = (args.next(), args.next(), args.next()) else {
        return Err(USAGE.into());
    };
    if flag != "--ps1-log" {
        return Err(USAGE.into());
    }
    let report = aot_tuner::telemetry::ps1_player_log(&read_log(Path::new(&file))?)
        .ok_or("No PS1 player telemetry in this file.")?;
    print_json(&report)
}

/// Scores logs, or the `.log` and `.txt` files of a directory. Output names files
/// without their folders. A failed check also fails the command.
fn pace_compare(
    args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    for path in args.map(PathBuf::from) {
        if !path.is_dir() {
            files.push(path);
            continue;
        }
        for entry in std::fs::read_dir(path)? {
            let path = entry?.path();
            let log = path
                .extension()
                .is_some_and(|extension| extension == "log" || extension == "txt");
            if log && path.is_file() {
                files.push(path);
            }
        }
    }
    if files.is_empty() {
        return Err(USAGE.into());
    }
    let logs = files
        .iter()
        .map(|path| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            Ok((name.into_owned(), read_log(path)?))
        })
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    let summary = compare(&logs);
    print_json(&summary)?;
    if summary.verdict == Verdict::Fail {
        return Err("A pacing check failed.".into());
    }
    Ok(())
}

/// Prints the guard of a switch report, from a file or standard input, for a
/// wrapper to export as NIKA_PACING_GUARD. An unreadable report still prints the
/// strictest guard, so a script that ignores the exit code stays safe.
fn pacing_guard(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (file, None) = (args.next(), args.next()) else {
        return Err(USAGE.into());
    };
    let text = match file {
        Some(file) => read_log(Path::new(&file)),
        None => {
            let mut bytes = Vec::new();
            io::stdin()
                .lock()
                .take(MAX_LOG_BYTES)
                .read_to_end(&mut bytes)
                .map(|_| String::from_utf8_lossy(&bytes).into_owned())
                .map_err(Into::into)
        }
    };
    let guard = text.and_then(|text| {
        Guard::from_switch_report(&text).ok_or_else(|| "This is not a switch report.".into())
    });
    println!("{}", guard.as_ref().map_or(Guard::Yield, |guard| *guard).name());
    guard.map(|_| ())
}

/// Asks the socket-activated service for one switch and prints its report. The
/// caller needs access to the socket, not root.
#[cfg(unix)]
fn request_profile(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::BufRead;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    let profile = args.next().ok_or(USAGE)?;
    let profile = profile
        .to_str()
        .filter(|name| matches!(*name, "performance" | "balanced" | "battery"))
        .ok_or(USAGE)?;
    let socket = match (args.next(), args.next(), args.next()) {
        (None, None, None) => PathBuf::from(SERVICE_SOCKET),
        (Some(flag), Some(path), None) if flag == "--socket" => path.into(),
        _ => return Err(USAGE.into()),
    };
    let mut stream = UnixStream::connect(&socket)
        .map_err(|error| format!("Unable to reach {}: {error}", socket.display()))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(format!("{profile}\nquit\n").as_bytes())?;
    let mut reply = String::new();
    io::BufReader::new(stream.take(MAX_INPUT_BYTES)).read_line(&mut reply)?;
    let report: serde_json::Value =
        serde_json::from_str(&reply).map_err(|_| "The service closed without a report.")?;
    print_json(&report)?;
    if report.get("state").is_none() {
        return Err("The service refused the switch.".into());
    }
    Ok(())
}

#[cfg(not(unix))]
fn request_profile(
    _args: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(), Box<dyn std::error::Error>> {
    Err("The switch service needs a Unix socket.".into())
}

fn read_log(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let log = File::open(path)?;
    if log.metadata()?.len() > MAX_LOG_BYTES {
        return Err("The player log is too large.".into());
    }
    let mut bytes = Vec::new();
    log.take(MAX_LOG_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn print_json(value: &impl serde::Serialize) -> Result<(), Box<dyn std::error::Error>> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, value)?;
    stdout.write_all(b"\n")?;
    Ok(())
}

fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized discovery input",
        ));
    }
    Ok(bytes)
}

fn normalized_evidence(root: &Path) -> Evidence {
    use aot_tuner::fingerprint::{CpuIdentity, CpuVendor, Distribution};
    use std::collections::{BTreeMap, BTreeSet};

    let proc_read = |path: &str| {
        read_bounded(&root.join(path))
            .ok()
            .and_then(|data| String::from_utf8(data).ok())
    };
    let mut evidence = Evidence {
        pci_gpus: pci_gpus(&root.join("sys")),
        ..Evidence::default()
    };
    evidence.software.distribution = Distribution::read(root);
    if let Some(release) = proc_read("proc/sys/kernel/osrelease") {
        let numeric = release.trim().split('-').next().unwrap_or_default();
        let version: Option<Vec<u32>> = numeric.split('.').map(|part| part.parse().ok()).collect();
        evidence.software.kernel = version.and_then(|parts| parts.try_into().ok());
    }
    if let Some(cpuinfo) = proc_read("proc/cpuinfo") {
        let cpus: BTreeSet<_> = cpuinfo
            .split("\n\n")
            .filter_map(|section| {
                let fields: BTreeMap<_, _> = section
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .map(|(key, value)| (key.trim(), value.trim()))
                    .collect();
                Some(CpuIdentity {
                    vendor: match *fields.get("vendor_id")? {
                        "GenuineIntel" => CpuVendor::Intel,
                        "AuthenticAMD" => CpuVendor::Amd,
                        _ => CpuVendor::Other,
                    },
                    family: fields.get("cpu family")?.parse().ok()?,
                    model: fields.get("model")?.parse().ok()?,
                    stepping: fields.get("stepping")?.parse().ok()?,
                    microcode: fields
                        .get("microcode")
                        .and_then(|text| u32::from_str_radix(text.strip_prefix("0x")?, 16).ok()),
                })
            })
            .collect();
        evidence.hardware.cpu = cpus.into_iter().collect();
    }
    if let Some(meminfo) = proc_read("proc/meminfo") {
        evidence.hardware.memory_mib = meminfo
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))
            .and_then(|line| {
                let mut fields = line.split_whitespace();
                let kib: u64 = fields.next()?.parse().ok()?;
                (fields.next()? == "kB")
                    .then(|| u32::try_from(kib / 1024).ok())
                    .flatten()
            });
    }
    evidence
}
