use crate::{normalized_evidence, read_bounded, read_log, USAGE};
use aot_tuner::calibration::{self, Calibration, Source};
use aot_tuner::fastplan::{self, PreparedSwitch, MAX_FASTPLAN_BYTES};
use aot_tuner::fingerprint::{Fingerprint, FingerprintHashes, Hash};
use aot_tuner::hw::{Graphics, ProbeStatus, ReportFile, VulkanProbe};
use aot_tuner::kernel::FsBackend;
use aot_tuner::pace::{Contract, ExercisedSurface, Guard, PresentPath, Request};
use aot_tuner::planner::Profile;
use aot_tuner::power::LimiterOwner;
use aot_tuner::profile::{Artifact, Snapshot, Workload};
use aot_tuner::runtime::Runtime;
use aot_tuner::transaction::Fault;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

type CliResult<T> = Result<T, Box<dyn std::error::Error>>;
const PROFILES: [Profile; 3] = [Profile::Performance, Profile::Balanced, Profile::Battery];
const DEFAULT_STORE: &str = "/var/lib/aot-tune";

struct Options {
    values: BTreeMap<&'static str, OsString>,
    selected: Option<Profile>,
    workload: Workload,
    limiter: LimiterOwner,
    present_path: Option<PresentPath>,
    calibrate: bool,
    fast: bool,
    dry: bool,
}

impl Options {
    fn parse(command: &str, mut args: impl Iterator<Item = OsString>) -> CliResult<Self> {
        let mut values = BTreeMap::new();
        let (mut calibrate, mut fast, mut dry) = (false, false, false);
        while let Some(flag) = args.next() {
            let text = flag.to_str();
            let toggle = match (command, text) {
                ("compile" | "plan", Some("--calibrate")) => Some(&mut calibrate),
                ("apply", Some("--fast-switch")) => Some(&mut fast),
                (
                    "compile" | "calibrate" | "plan" | "apply" | "switch-profile"
                    | "approve-profile",
                    Some("--dry-run"),
                ) => Some(&mut dry),
                _ => None,
            };
            if let Some(toggle) = toggle {
                if *toggle {
                    return Err(USAGE.into());
                }
                *toggle = true;
                continue;
            }
            let key = match (command, text) {
                (_, Some("--sysroot")) => "sysroot",
                ("provision-cgroup", _) => return Err(USAGE.into()),
                (_, Some("--evidence")) => "evidence",
                ("revert" | "recover", _) => return Err(USAGE.into()),
                (_, Some("--profile")) => "profile",
                (_, Some("--workload")) => "workload",
                (_, Some("--out-dir")) => "out-dir",
                ("compile", Some("--calibration")) => "calibration",
                ("calibrate" | "compile" | "plan", Some("--calibration-fixture")) => {
                    "calibration-fixture"
                }
                (
                    "apply" | "switch-profile" | "approve-profile" | "launch-profile",
                    Some("--plan"),
                ) => "plan",
                ("launch-profile", Some("--limiter")) => "limiter",
                ("launch-profile", Some("--present-path")) => "present-path",
                ("launch-profile", Some("--pacing-guard")) => "pacing-guard",
                ("launch-profile", Some("--surface-report")) => "surface-report",
                ("launch-profile", Some("--vulkan-report")) => "vulkan-report",
                ("apply" | "switch-profile" | "approve-profile", Some("--approve-plan")) => {
                    "approval"
                }
                _ => return Err(USAGE.into()),
            };
            if values.insert(key, args.next().ok_or(USAGE)?).is_some() {
                return Err(USAGE.into());
            }
        }
        let selected = values
            .get("profile")
            .map(|name| match name.to_str() {
                Some("performance") => Ok(Profile::Performance),
                Some("balanced") => Ok(Profile::Balanced),
                Some("battery") => Ok(Profile::Battery),
                _ => Err("Unknown profile."),
            })
            .transpose()?;
        let workload = values
            .get("workload")
            .map(|name| match name.to_str() {
                Some("general") => Ok(Workload::General),
                Some("nika-interactive") => Ok(Workload::NikaInteractive),
                Some("nika-relinked") => Ok(Workload::NikaRelinked),
                _ => Err("Unknown workload."),
            })
            .transpose()?
            .unwrap_or_default();
        let limiter = values
            .get("limiter")
            .map(|name| {
                name.to_str()
                    .and_then(LimiterOwner::from_name)
                    .ok_or("Unknown limiter.")
            })
            .transpose()?
            .unwrap_or_default();
        let present_path = values
            .get("present-path")
            .map(|name| {
                name.to_str()
                    .and_then(PresentPath::from_name)
                    .ok_or("Unknown presentation path.")
            })
            .transpose()?;
        if present_path.is_none()
            && ["vulkan-report", "pacing-guard", "surface-report"]
                .iter()
                .any(|key| values.contains_key(key))
        {
            return Err(USAGE.into());
        }
        Ok(Self {
            values,
            selected,
            workload,
            limiter,
            present_path,
            calibrate,
            fast,
            dry,
        })
    }

    fn path(&self, key: &str) -> Option<&Path> {
        self.values.get(key).map(Path::new)
    }

    fn store(&self) -> &Path {
        self.path("out-dir")
            .unwrap_or_else(|| Path::new(DEFAULT_STORE))
    }

    fn destination(&self, profile: Profile, h_hw: Hash) -> PathBuf {
        let base = self.store().join(h_hw.to_string());
        let folder = if self.workload == Workload::General {
            base
        } else {
            base.join(self.workload.name())
        };
        folder.join(format!("{}.json", name(profile)))
    }

    /// A stored plan, falling back to one compiled under fingerprint schema 1.
    fn stored(&self, profile: Profile, hashes: FingerprintHashes) -> PathBuf {
        let current = self.destination(profile, hashes.h_hw);
        if present(&current) {
            return current;
        }
        let old = self.destination(profile, hashes.legacy.h_hw);
        if present(&old) {
            old
        } else {
            current
        }
    }

    fn artifact_path(&self, hashes: FingerprintHashes) -> CliResult<PathBuf> {
        match (self.path("plan"), self.selected) {
            (Some(path), None) if self.path("out-dir").is_none() => Ok(path.to_path_buf()),
            (None, Some(profile)) => Ok(self.stored(profile, hashes)),
            _ => Err(USAGE.into()),
        }
    }

    /// Contention is not known here: the journal belongs to root. A launcher
    /// passes on `pacing_guard` from the switch reports it receives.
    fn contract(&self, mode: Profile) -> CliResult<Option<Contract>> {
        let Some(path) = self.present_path else {
            return Ok(None);
        };
        let graphics = self
            .path("vulkan-report")
            .map(|file| {
                let graphics = Graphics::from_report(&ReportFile(file.into()).report());
                if graphics.status == ProbeStatus::Probed {
                    Ok(graphics)
                } else {
                    Err("No Vulkan device in the supplied report.")
                }
            })
            .transpose()?;
        let surface = self
            .path("surface-report")
            .map(|file| -> CliResult<ExercisedSurface> {
                ExercisedSurface::from_log(&read_log(file)?)
                    .ok_or_else(|| "No surface report in the supplied log.".into())
            })
            .transpose()?;
        Ok(Some(Contract::new(&Request {
            path,
            mode,
            limiter: self.limiter,
            guard: Guard::reported(
                self.values
                    .get("pacing-guard")
                    .map(|name| name.to_str().unwrap_or_default()),
            ),
            graphics: graphics.as_ref(),
            surface: surface.as_ref(),
        })?))
    }

    fn check_scope(&self, artifact: &Artifact) -> CliResult<()> {
        if self
            .selected
            .is_some_and(|profile| artifact.plan.profile != profile)
            || ((self.selected.is_some() || self.values.contains_key("workload"))
                && artifact.workload() != self.workload)
        {
            return Err("Artifact profile or workload differs from the requested scope.".into());
        }
        Ok(())
    }
}

pub(crate) fn run(command: &str, args: impl Iterator<Item = OsString>) -> CliResult<()> {
    let started = Instant::now();
    let options = Options::parse(command, args)?;
    let mut backend = if let Some(root) = options.path("sysroot") {
        FsBackend::fixture(root)?
    } else {
        #[cfg(target_os = "linux")]
        {
            FsBackend::live()
        }
        #[cfg(not(target_os = "linux"))]
        {
            return Err("Use --sysroot DIR to supply a fixture on this platform.".into());
        }
    };
    // Runs before a profile store exists, so it needs no fingerprint or journal.
    if command == "provision-cgroup" {
        return write_json(&json!({"status": backend.provision_workload_cgroup()}));
    }
    if backend.is_live() && options.path("calibration-fixture").is_some() {
        return Err("Calibration fixtures require --sysroot.".into());
    }
    let evidence = if let Some(file) = options.path("evidence") {
        if backend.is_live() {
            return Err("Normalized evidence overrides require a fixture sysroot.".into());
        }
        serde_json::from_slice(&read_bounded(file)?).map_err(|_| "Invalid fingerprint evidence.")?
    } else {
        normalized_evidence(backend.root())
    };
    if backend.is_live()
        && (evidence.hardware.cpu.is_empty()
            || evidence.hardware.memory_mib.is_none()
            || evidence.software.kernel.is_none())
    {
        return Err(
            "Live profile execution requires a readable CPU, memory, and kernel fingerprint."
                .into(),
        );
    }
    let hashes = Fingerprint::new(evidence).hashes()?;
    match command {
        "plan" | "compile" | "calibrate" => compile_command(command, &options, &backend, hashes),
        "serve" => serve(&options, &mut backend, hashes),
        "apply" | "approve-profile" | "switch-profile" | "launch-profile" => {
            let path = options.artifact_path(hashes)?;
            let fast = command == "switch-profile" || options.fast;
            let binary_input = path
                .extension()
                .is_some_and(|extension| extension == "fastplan");
            let prepared = (binary_input || (fast && !options.dry))
                .then(|| load_prepared(&path, &backend, hashes))
                .transpose()?;
            let review;
            let (artifact, hash) = if let Some(prepared) = &prepared {
                (prepared.artifact(), prepared.hash())
            } else {
                review = read_artifact(&path)?;
                (&review, Runtime::validate_plan(&review, hashes)?)
            };
            options.check_scope(artifact)?;
            Runtime::check_source(&backend, artifact)?;
            if command == "launch-profile" {
                let mut record = artifact.launcher_profile(options.limiter);
                if let Some(contract) = options.contract(artifact.plan.profile)? {
                    record.pacing = contract.pacing;
                    record.nika_pace = Some(contract);
                }
                return write_json(&record);
            }
            let approval = options
                .values
                .get("approval")
                .map(|value| {
                    value
                        .to_str()
                        .and_then(Hash::parse_hex)
                        .ok_or("Expected a SHA-256 approval hash.")
                })
                .transpose()?;
            if approval.is_some_and(|approval| approval != hash) {
                return Err(aot_tuner::runtime::Error::ConsentMismatch.into());
            }
            if options.dry {
                return write_json(artifact);
            }
            if !fast && approval.is_none() {
                return Err("Supply the reviewed SHA-256 hash using --approve-plan.".into());
            }
            if (fast || command == "approve-profile") && artifact.calibration().is_none() {
                return Err(aot_tuner::runtime::Error::CalibrationRequired.into());
            }
            let mut runtime = Runtime::for_backend(&backend, hashes)?;
            if command == "approve-profile" || (fast && approval.is_some()) {
                runtime.approve_profile(&mut backend, artifact, hash)?;
                if command == "approve-profile" {
                    return write_json(&json!({"approved": artifact.plan_hash}));
                }
            }
            let mut report = if fast {
                let prepared = prepared
                    .as_ref()
                    .ok_or(aot_tuner::runtime::Error::InvalidPlan)?;
                runtime.switch_prepared(&mut backend, prepared, Fault::None)?
            } else {
                runtime.apply(&mut backend, artifact, hash, Fault::None)?
            };
            if let Some(timing) = &mut report.timing {
                timing.record_cli_time(started);
            }
            write_json(&report)
        }
        "revert" | "recover" => {
            let mut runtime = Runtime::for_backend(&backend, hashes)?;
            let report = if command == "revert" {
                runtime.revert(&mut backend, Fault::None)?
            } else {
                runtime.recover(&mut backend, Fault::None)?
            };
            write_json(&report)
        }
        _ => Err(USAGE.into()),
    }
}

fn present(path: &Path) -> bool {
    path.exists() || path.with_extension("fastplan").exists()
}

fn load_prepared(
    path: &Path,
    backend: &FsBackend,
    hashes: FingerprintHashes,
) -> CliResult<PreparedSwitch> {
    let explicit = path.extension().is_some_and(|ext| ext == "fastplan");
    let binary = path.with_extension("fastplan");
    match File::open(binary) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take((MAX_FASTPLAN_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            Ok(PreparedSwitch::decode(&bytes, hashes)?)
        }
        Err(error) if !explicit && error.kind() == io::ErrorKind::NotFound => Ok(
            PreparedSwitch::prepare(backend, read_artifact(path)?, hashes)?,
        ),
        Err(error) => Err(error.into()),
    }
}

fn serve(options: &Options, backend: &mut FsBackend, hashes: FingerprintHashes) -> CliResult<()> {
    if options.selected.is_some() {
        return Err(USAGE.into());
    }
    let plans: Vec<_> = PROFILES
        .iter()
        .map(|&profile| (profile, options.stored(profile, hashes)))
        .filter(|(_, path)| present(path))
        .map(|(profile, path)| {
            let plan = load_prepared(&path, backend, hashes)?;
            if plan.artifact().plan.profile != profile
                || plan.artifact().workload() != options.workload
            {
                return Err("Artifact profile or workload differs from the service scope.".into());
            }
            Runtime::check_source(backend, plan.artifact())?;
            Ok(plan)
        })
        .collect::<CliResult<_>>()?;
    if plans.is_empty() {
        return Err("No compiled plans for this machine and workload.".into());
    }
    let mut runtime = Runtime::for_backend(backend, hashes)?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut line = Vec::with_capacity(64);
    loop {
        line.clear();
        if (&mut input).take(64).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.len() == 64 {
            return Err("Switch service request exceeds 63 bytes.".into());
        }
        let command = std::str::from_utf8(&line)?.trim();
        if command == "quit" {
            return Ok(());
        }
        if let Some(plan) = plans
            .iter()
            .find(|plan| name(plan.artifact().plan.profile) == command)
        {
            match runtime.switch_prepared(backend, plan, Fault::None) {
                Ok(report) => serde_json::to_writer(&mut output, &report)?,
                Err(error) => {
                    serde_json::to_writer(&mut output, &json!({"error": error.to_string()}))?
                }
            }
        } else {
            let known = PROFILES.iter().any(|&profile| name(profile) == command);
            let error = if known {
                "profile_not_compiled"
            } else {
                "unknown_profile"
            };
            serde_json::to_writer(&mut output, &json!({"error": error}))?;
        }
        output.write_all(b"\n")?;
        output.flush()?;
    }
}

fn compile_command(
    command: &str,
    options: &Options,
    backend: &FsBackend,
    hashes: FingerprintHashes,
) -> CliResult<()> {
    if command == "plan" && options.selected.is_none() {
        return Err(USAGE.into());
    }
    let plan_only = command == "plan" || options.dry;
    let calibrate = command == "calibrate"
        || options.calibrate
        || options.path("calibration-fixture").is_some();
    let snapshot = std::cell::OnceCell::new();
    let discovered = || snapshot.get_or_init(|| Snapshot::capture(backend));
    let (calibration, reused) = if let Some(file) = options.path("calibration") {
        if plan_only || calibrate {
            return Err(USAGE.into());
        }
        let entry = calibration::import(file, hashes.h_hw)?;
        if backend.is_live() && entry.evidence.source == Source::Fixture {
            return Err("Fixture calibration cannot generate live profiles.".into());
        }
        calibration::persist(&calibration::path(options.store(), hashes.h_hw), &entry)?;
        (Some(entry), false)
    } else if let Some((existing, rebound)) =
        calibration::load_compatible(options.store(), hashes)?
    {
        if rebound && !plan_only {
            calibration::persist(&calibration::path(options.store(), hashes.h_hw), &existing)?;
        }
        (Some(existing), true)
    } else if let Some(file) = options.path("calibration-fixture").filter(|_| plan_only) {
        (
            Some(make_calibration(backend, discovered(), hashes, Some(file))?),
            false,
        )
    } else if calibrate && !plan_only {
        let (entry, reused) = calibration::load_or_measure(options.store(), hashes.h_hw, || {
            make_calibration(
                backend,
                discovered(),
                hashes,
                options.path("calibration-fixture"),
            )
        })?;
        (Some(entry), reused)
    } else if calibrate {
        return Err("This read-only invocation needs cached calibration or a fixture file.".into());
    } else {
        (None, false)
    };
    if backend.is_live()
        && calibration
            .as_ref()
            .is_some_and(|entry| entry.evidence.source == Source::Fixture)
    {
        return Err("Fixture calibration cannot generate live profiles.".into());
    }
    let profiles = options
        .selected
        .as_ref()
        .map_or(PROFILES.as_slice(), std::slice::from_ref);
    let mut artifacts = Vec::new();
    let mut previews = Vec::new();
    for &profile in profiles {
        let path = options.destination(profile, hashes.h_hw);
        let cached = (reused && command == "calibrate" && !plan_only)
            .then(|| read_artifact(&path).ok())
            .flatten()
            .filter(|artifact| {
                Runtime::validate_plan(artifact, hashes).is_ok()
                    && artifact.plan.profile == profile
                    && artifact.workload() == options.workload
                    && artifact.calibration().map(|reference| reference.digest)
                        == calibration.as_ref().map(|entry| entry.digest)
            });
        let reused_plan = cached.is_some();
        let artifact = if let Some(artifact) = cached {
            artifact
        } else {
            let artifact = discovered().compile_with(
                hashes,
                profile,
                options.workload,
                calibration.as_ref(),
            )?;
            if !plan_only {
                calibration::persist(&path, &artifact)?;
            }
            artifact
        };
        if plan_only {
            previews.push(artifact);
        } else {
            let binary = path.with_extension("fastplan");
            if !reused_plan || !binary.is_file() {
                calibration::persist_bytes(&binary, &fastplan::compile_bytes(backend, &artifact)?)?;
            }
            artifacts.push(
                json!({"profile": name(profile), "path": path, "fastplan": binary, "plan_hash": artifact.plan_hash}),
            );
        }
    }
    if plan_only {
        if let [preview] = previews.as_slice() {
            write_json(preview)
        } else {
            write_json(&previews)
        }
    } else if command == "calibrate" || options.calibrate {
        write_json(&json!({
            "reused": reused,
            "calibration_path": calibration::path(options.store(), hashes.h_hw),
            "calibration_hash": calibration.as_ref().map(|entry| entry.digest.to_string()),
            "plans": artifacts,
        }))
    } else {
        write_json(&artifacts)
    }
}

fn make_calibration(
    backend: &FsBackend,
    snapshot: &Snapshot,
    hashes: FingerprintHashes,
    fixture: Option<&Path>,
) -> io::Result<Calibration> {
    let topology = snapshot.topology().map(Hash::of).transpose()?;
    if let Some(path) = fixture {
        return Calibration::new(
            hashes.h_hw,
            Source::Fixture,
            topology,
            calibration::fixture(path)?,
        );
    }
    if !backend.is_live() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "provide --calibration-fixture for the initial fixture calibration",
        ));
    }
    #[cfg(target_os = "linux")]
    {
        let graph = snapshot
            .topology()
            .ok_or_else(|| io::Error::other("local calibration needs complete CPU topology"))?;
        Calibration::new(
            hashes.h_hw,
            Source::Local,
            topology,
            calibration::linux::measure(backend.root(), graph)?,
        )
    }
    #[cfg(not(target_os = "linux"))]
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "local calibration requires Linux",
    ))
}

fn name(profile: Profile) -> &'static str {
    match profile {
        Profile::Performance => "performance",
        Profile::Balanced => "balanced",
        Profile::Battery => "battery",
    }
}

fn read_artifact(path: &Path) -> CliResult<Artifact> {
    Ok(serde_json::from_slice(&read_bounded(path)?).map_err(|_| "Invalid profile artifact.")?)
}

fn write_json(data: &impl Serialize) -> CliResult<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer_pretty(&mut stdout, data)?;
    stdout.write_all(b"\n")?;
    Ok(())
}
