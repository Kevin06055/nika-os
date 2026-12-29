use crate::scx_dbus::{ScxControl, ScxMode};
use crate::state::{PersistedState, StateStore};
use nika_aot_core::hardware::HardwareProfile;
use nika_aot_core::planner::{Planner, ProfileKind};
use std::fmt;
use std::fmt::Write as _;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliMode {
    Help,
    Probe,
    Plan,
    DryRun,
    Daemon,
    Status,
    Rollback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliOptions {
    pub mode: CliMode,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub argument: String,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown argument: {}", self.argument)
    }
}

impl std::error::Error for CliError {}

pub fn usage_text() -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Nika AOT-Tune v1 (nika-aotd)");
    let _ = writeln!(out);
    let _ = writeln!(out, "Usage: nika-aotd [MODE]");
    let _ = writeln!(out);
    let _ = writeln!(out, "Modes:");
    let _ = writeln!(out, "  --probe     Show hardware profile summary (v1 safe fallback)");
    let _ = writeln!(out, "  --plan      Compute Performance/Balanced/Battery scheduler plans");
    let _ = writeln!(out, "  --dry-run   Compute plans without applying changes (default)");
    let _ = writeln!(
        out,
        "  --daemon    Single safe cycle for systemd; exits cleanly if org.scx.Loader is absent"
    );
    let _ = writeln!(out, "  --status    Show scx_loader and persisted state");
    let _ = writeln!(out, "  --rollback  Restore the default kernel scheduler and clear applied state");
    let _ = writeln!(out, "  --help      Show this help");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "v1 defaults to dry-run and never applies live scheduler changes; the live zbus backend is parked for v2."
    );
    out
}

pub fn parse_args<I, S>(args: I) -> Result<CliOptions, CliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut mode = CliMode::DryRun;
    let dry_run = true;
    for arg in args {
        let text = arg.as_ref();
        match text {
            "--help" | "-h" => mode = CliMode::Help,
            "--probe" => mode = CliMode::Probe,
            "--plan" => mode = CliMode::Plan,
            "--dry-run" => mode = CliMode::DryRun,
            "--daemon" => mode = CliMode::Daemon,
            "--status" => mode = CliMode::Status,
            "--rollback" => mode = CliMode::Rollback,
            other => {
                return Err(CliError {
                    argument: other.to_string(),
                })
            }
        }
    }
    Ok(CliOptions { mode, dry_run })
}

pub fn run(
    options: CliOptions,
    control: &mut dyn ScxControl,
    store: &StateStore,
) -> Result<String, String> {
    match options.mode {
        CliMode::Help => Ok(usage_text()),
        CliMode::Probe => Ok(render_probe()),
        CliMode::Plan => render_plans(),
        CliMode::DryRun => Ok(render_dry_run(options, control)),
        CliMode::Daemon => Ok(render_daemon(control)),
        CliMode::Status => Ok(render_status(control, store)),
        CliMode::Rollback => rollback(control, store),
    }
}

fn render_plans() -> Result<String, String> {
    let planner = Planner::default_planner().map_err(|err| err.to_string())?;
    let mut out = String::new();
    for profile in ProfileKind::ALL {
        let plan = planner.solve(profile).map_err(|err| err.to_string())?;
        let selection = plan.scheduler_plan;
        let _ = writeln!(
            out,
            "profile={}: scheduler={} mode={} cost={:.2} path={}",
            profile,
            selection.scheduler.display_name(),
            selection.mode,
            plan.cost,
            plan.path.join(" -> ")
        );
    }
    Ok(out)
}

fn render_probe() -> String {
    let profile = HardwareProfile::fallback();
    let mut out = String::new();
    let _ = writeln!(
        out,
        "nika-aotd probe (v1): live /sys and /proc probing is parked for v2; showing safe fallback profile"
    );
    let _ = writeln!(
        out,
        "cpu: logical={} physical={} hybrid={} model={}",
        profile.cpu.logical_cpus,
        profile.cpu.physical_cores,
        profile.cpu.hybrid,
        profile.cpu.model_name.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(
        out,
        "caches: L1={}B L2={}B L3={}B",
        profile.caches.l1_bytes, profile.caches.l2_bytes, profile.caches.l3_bytes
    );
    let gpu = match profile.gpu {
        Some(info) if info.is_nvidia() => "nvidia",
        Some(_) => "other",
        None => "unknown",
    };
    let _ = writeln!(
        out,
        "ram_mib={} gpu={} power={:?}",
        profile.ram_mib, gpu, profile.power
    );
    let backend = nika_aot_bench::default_backend();
    let _ = writeln!(out, "benchmark_backend={}", backend.backend_name());
    out
}

fn render_dry_run(options: CliOptions, control: &mut dyn ScxControl) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "nika-aotd: dry-run={} (v1 never applies live changes)",
        options.dry_run
    );
    match control.current_scheduler() {
        Ok(Some(current)) => {
            let _ = writeln!(
                out,
                "org.scx.Loader reachable; current scheduler: {current}"
            );
        }
        Ok(None) => {
            let _ = writeln!(
                out,
                "org.scx.Loader reachable; current scheduler: <kernel-default>"
            );
        }
        Err(err) => {
            let _ = writeln!(out, "org.scx.Loader unavailable: {err}");
            let _ = writeln!(out, "leaving default kernel scheduler untouched");
        }
    }
    match render_plans() {
        Ok(plans) => {
            let _ = write!(out, "{plans}");
        }
        Err(err) => {
            let _ = writeln!(out, "planner error: {err}");
        }
    }
    let _ = writeln!(out, "dry-run: no changes applied");
    out
}

fn render_daemon(control: &mut dyn ScxControl) -> String {
    let mut out = String::new();
    match control.current_scheduler() {
        Ok(Some(current)) => {
            let _ = writeln!(
                out,
                "nika-aotd daemon: org.scx.Loader reachable; current scheduler: {current}"
            );
            match render_plans() {
                Ok(plans) => {
                    let _ = write!(out, "{plans}");
                }
                Err(err) => {
                    let _ = writeln!(out, "planner error: {err}");
                }
            }
            let _ = writeln!(
                out,
                "v1 daemon cycle complete in dry-run mode (live apply parked for v2); default kernel scheduler untouched"
            );
        }
        Ok(None) => {
            let _ = writeln!(
                out,
                "nika-aotd daemon: org.scx.Loader reachable; current scheduler: <kernel-default>"
            );
            let _ = writeln!(
                out,
                "v1 daemon cycle complete in dry-run mode (live apply parked for v2); default kernel scheduler untouched"
            );
        }
        Err(err) => {
            let _ = writeln!(out, "nika-aotd daemon: org.scx.Loader unavailable: {err}");
            let _ = writeln!(
                out,
                "staying in safe dry-run; default kernel scheduler untouched; exiting cleanly without restart loop"
            );
        }
    }
    out
}

fn render_status(control: &mut dyn ScxControl, store: &StateStore) -> String {
    let mut out = String::new();
    match control.current_scheduler() {
        Ok(Some(current)) => {
            let _ = writeln!(out, "current_scheduler={current}");
        }
        Ok(None) => {
            let _ = writeln!(out, "current_scheduler=<kernel-default>");
        }
        Err(err) => {
            let _ = writeln!(out, "current_scheduler=unavailable ({err})");
        }
    }
    match control.supported_schedulers() {
        Ok(list) => {
            let _ = writeln!(out, "supported_schedulers={}", list.join(","));
        }
        Err(err) => {
            let _ = writeln!(out, "supported_schedulers=unavailable ({err})");
        }
    }
    match store.load() {
        Ok(Some(state)) => {
            let _ = writeln!(out, "persisted_state={}", state.state);
            let _ = writeln!(
                out,
                "persisted_change_id={}",
                state.change_id.as_deref().unwrap_or("")
            );
            let _ = writeln!(
                out,
                "persisted_scheduler={}",
                state.scheduler.as_deref().unwrap_or("")
            );
            if let Some(mode) = state.mode {
                let label = ScxMode::from_u32(mode)
                    .map(|mode| mode.label().to_string())
                    .unwrap_or_else(|| format!("unknown({mode})"));
                let _ = writeln!(out, "persisted_mode={label}");
            }
        }
        Ok(None) => {
            let _ = writeln!(out, "persisted_state=none");
        }
        Err(err) => {
            let _ = writeln!(out, "persisted_state=unreadable ({err})");
        }
    }
    out
}

fn rollback(control: &mut dyn ScxControl, store: &StateStore) -> Result<String, String> {
    let mut out = String::new();
    let prior = match store.load() {
        Ok(state) => state,
        Err(err) => {
            let _ = writeln!(out, "warning: could not read persisted state: {err}");
            None
        }
    };
    match control.restore_default() {
        Ok(()) => {
            let _ = writeln!(
                out,
                "rollback: restored default kernel scheduler (org.scx.Loader.RestoreDefault)"
            );
            let persisted = PersistedState {
                state: "RolledBack".to_string(),
                change_id: prior.and_then(|state| state.change_id),
                scheduler: None,
                mode: None,
            };
            if let Err(err) = store.save(&persisted) {
                let _ = writeln!(out, "warning: could not persist rollback state: {err}");
            }
        }
        Err(err) => {
            let _ = writeln!(out, "rollback skipped: org.scx.Loader unavailable: {err}");
            let _ = writeln!(out, "default kernel scheduler left untouched");
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scx_dbus::MockScxControl;
    use std::fs;

    fn temp_store(name: &str) -> StateStore {
        let dir = std::env::temp_dir().join(format!(
            "nika-aotd-app-test-{}-{}",
            name,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        StateStore::new(dir)
    }

    #[test]
    fn defaults_to_dry_run_and_parses_flags() {
        let default = parse_args(std::iter::empty::<&str>()).expect("default");
        assert_eq!(default.mode, CliMode::DryRun);
        assert!(default.dry_run);

        let cases = [
            ("--probe", CliMode::Probe),
            ("--plan", CliMode::Plan),
            ("--dry-run", CliMode::DryRun),
            ("--daemon", CliMode::Daemon),
            ("--status", CliMode::Status),
            ("--rollback", CliMode::Rollback),
            ("--help", CliMode::Help),
        ];
        for (arg, expected) in cases {
            let options = parse_args([arg]).expect("parses");
            assert_eq!(options.mode, expected);
            assert!(options.dry_run);
        }
        let err = parse_args(["--bogus"]).expect_err("rejected");
        assert!(err.to_string().contains("--bogus"));
    }

    #[test]
    fn dry_run_handles_unavailable_scx_without_side_effects() {
        let mut control = MockScxControl::unavailable();
        let store = temp_store("dry-run-offline");
        let options = parse_args(["--dry-run"]).expect("options");
        let output = run(options, &mut control, &store).expect("run succeeds");
        assert!(output.contains("org.scx.Loader unavailable"));
        assert!(output.contains("leaving default kernel scheduler untouched"));
        assert!(output.contains("profile=performance"));
        assert!(output.contains("dry-run: no changes applied"));
        assert!(control.calls.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn plan_and_probe_render_expected_profiles() {
        let mut control = MockScxControl::available();
        let store = temp_store("plan");
        let plan = run(
            parse_args(["--plan"]).expect("options"),
            &mut control,
            &store,
        )
        .expect("plan");
        assert!(plan.contains("profile=performance: scheduler=scx_lavd mode=Gaming (1)"));
        assert!(plan.contains("profile=balanced: scheduler=scx_bpfland mode=Auto (0)"));
        assert!(plan.contains("profile=battery: scheduler=scx_lavd mode=PowerSave (2)"));

        let probe = run(
            parse_args(["--probe"]).expect("options"),
            &mut control,
            &store,
        )
        .expect("probe");
        assert!(probe.contains("parked for v2"));
        assert!(probe.contains("ram_mib=4096"));
        assert!(control.calls.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn daemon_exits_cleanly_when_scx_is_unavailable() {
        let mut control = MockScxControl::unavailable();
        let store = temp_store("daemon");
        let output = run(
            parse_args(["--daemon"]).expect("options"),
            &mut control,
            &store,
        )
        .expect("daemon");
        assert!(output.contains("exiting cleanly without restart loop"));
        assert!(control.calls.is_empty());
        let _ = fs::remove_dir_all(store.root());
    }

    #[test]
    fn status_reports_unavailable_and_rollback_calls_restore_default() {
        let mut offline = MockScxControl::unavailable();
        let store = temp_store("status");
        let status = run(
            parse_args(["--status"]).expect("options"),
            &mut offline,
            &store,
        )
        .expect("status");
        assert!(status.contains("current_scheduler=unavailable"));
        assert!(status.contains("persisted_state=none"));

        let mut available = MockScxControl::available();
        let output = run(
            parse_args(["--rollback"]).expect("options"),
            &mut available,
            &store,
        )
        .expect("rollback");
        assert!(output.contains("restored default kernel scheduler"));
        assert_eq!(available.calls, vec!["RestoreDefault()".to_string()]);
        let persisted = store.load().expect("load").expect("persisted");
        assert_eq!(persisted.state, "RolledBack");

        let mut offline = MockScxControl::unavailable();
        let output = run(
            parse_args(["--rollback"]).expect("options"),
            &mut offline,
            &store,
        )
        .expect("rollback offline");
        assert!(output.contains("rollback skipped"));
        let _ = fs::remove_dir_all(store.root());
    }
}
