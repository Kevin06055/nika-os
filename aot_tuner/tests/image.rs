//! Files the image ships beside the binary, checked against the binary.

use std::fs;
use std::path::{Path, PathBuf};

fn shipped(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../system_files")
        .join(path)
}

fn text(path: &str) -> String {
    fs::read_to_string(shipped(path)).unwrap()
}

/// scx_loader parses the name before it starts, and an empty one is an error, so
/// "no default" has to be a missing key.
#[test]
fn scx_loader_is_not_given_an_empty_scheduler_name() {
    let config = text("usr/share/scx_loader/config.toml");
    for line in config.lines().map(str::trim) {
        if let Some(value) = line.strip_prefix("default_sched") {
            assert!(value.contains("scx_"), "{line}");
        }
    }
}

#[cfg(unix)]
mod scripts {
    use super::{shipped, text};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::path::Path;
    use std::process::{Command, Output};

    fn bash(script: &str, args: &[&str], env: &[(&str, &str)]) -> Output {
        Command::new("bash")
            .arg(shipped(script))
            .args(args)
            .env_remove("NIKA_PACING_GUARD")
            .envs(env.iter().copied())
            .output()
            .unwrap()
    }

    fn stub(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/bash\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn the_socket_unit_listens_where_the_client_connects() {
        let unit = text("usr/lib/systemd/system/nika-aotd.socket");
        let listen = unit
            .lines()
            .find_map(|line| line.strip_prefix("ListenStream="))
            .unwrap();
        let client = Command::new(env!("CARGO_BIN_EXE_aot_tuner"))
            .args(["request-profile", "balanced"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&client.stderr).contains(listen));
    }

    /// Updates are checked only when the policy names this image, the key is in
    /// place and signatures are looked up in the registry.
    #[test]
    fn updates_of_this_image_must_carry_its_signature() {
        let temp = tempfile::tempdir().unwrap();
        let etc = temp.path().join("etc");
        let policy = etc.join("containers/policy.json");
        fs::create_dir_all(etc.join("containers")).unwrap();
        let trust = |default: &str| {
            let upstream = format!(
                r#"{{"default":[{{"type":"{default}"}}],"transports":{{"docker":{{
                "ghcr.io/ublue-os":[{{"type":"sigstoreSigned","keyPath":"/u.pub"}}],
                "":[{{"type":"insecureAcceptAnything"}}]}}}}}}"#
            );
            fs::write(&policy, upstream).unwrap();
            let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
            Command::new("bash")
                .arg(repo.join("build_files/trust-image.sh"))
                .arg(repo.join("cosign.pub"))
                .arg(temp.path())
                .output()
                .unwrap()
        };
        let output = trust("reject");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let merged: serde_json::Value =
            serde_json::from_slice(&fs::read(&policy).unwrap()).unwrap();
        let docker = &merged["transports"]["docker"];
        let ours = &docker["ghcr.io/kevin06055/nika-os"][0];
        assert_eq!(ours["type"], "sigstoreSigned");
        assert_eq!(docker["ghcr.io/ublue-os"][0]["keyPath"], "/u.pub");
        let key = ours["keyPath"].as_str().unwrap().trim_start_matches('/');
        assert!(fs::read_to_string(temp.path().join(key))
            .unwrap()
            .starts_with("-----BEGIN PUBLIC KEY-----"));
        assert!(text("etc/containers/registries.d/nika-os.yaml")
            .contains("ghcr.io/kevin06055/nika-os:\n    use-sigstore-attachments: true"));

        // bootc refuses to update at all under a permissive default.
        assert!(!trust("insecureAcceptAnything").status.success());
    }

    #[test]
    fn first_boot_setup_runs_only_without_a_regular_user() {
        let temp = tempfile::tempdir().unwrap();
        let passwd = temp.path().join("passwd");
        let needed = |extra: &str| {
            let system = "root:x:0:0::/root:/bin/bash\nnobody:x:65534:65534::/:/sbin/nologin\n\
                          plasma-setup:x:970:970::/run/plasma-setup:/bin/bash\n";
            fs::write(&passwd, format!("{system}{extra}")).unwrap();
            bash(
                "usr/libexec/nika/needs-first-user",
                &[passwd.to_str().unwrap()],
                &[],
            )
            .status
            .success()
        };
        assert!(needed(""));
        assert!(!needed("someone:x:1000:1000::/home/someone:/bin/bash\n"));
    }

    /// Runs the launcher with a player that prints its arguments.
    fn launch(args: &[&str], env: &[(&str, &str)], help: &str) -> Output {
        let temp = tempfile::tempdir().unwrap();
        let player = temp.path().join("player");
        stub(
            &player,
            &format!(
                "[[ $1 == --help ]] && {{ echo '{help}'; exit; }}\necho \"$NIKA_PACING_GUARD|$*\""
            ),
        );
        let missing = temp.path().join("absent.sock");
        let mut all = vec![
            ("NIKA_TUNER", env!("CARGO_BIN_EXE_aot_tuner")),
            ("NIKA_AOTD_SOCKET", missing.to_str().unwrap()),
        ];
        all.extend(env);
        let mut command = args.to_vec();
        command.insert(command.len().min(1), player.to_str().unwrap());
        bash("usr/libexec/nika/ps1-launch", &command, &all)
    }

    fn printed(output: Output) -> String {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }

    const NEW: &str = "--power-mode --pacing-guard --limiter-owner";

    #[test]
    fn the_launcher_passes_the_mode_and_guard_to_the_player() {
        assert_eq!(
            printed(launch(&["battery", "--disc", "a b.cue"], &[], NEW)),
            "clear|--power-mode battery --pacing-guard clear --limiter-owner guest_runtime --disc a b.cue"
        );
        assert!(printed(launch(
            &["balanced"],
            &[("NIKA_PACING_GUARD", "downgrade")],
            NEW
        ))
        .starts_with("downgrade|--power-mode balanced --pacing-guard downgrade"));
        // The player rejects unknown names, so they become the strictest one.
        assert!(
            printed(launch(&["balanced"], &[("NIKA_PACING_GUARD", "?")], NEW))
                .starts_with("yield|--power-mode balanced --pacing-guard yield")
        );
        assert!(!launch(&["turbo"], &[], NEW).status.success());
    }

    #[test]
    fn the_launcher_leaves_other_players_and_unpaced_runs_alone() {
        assert_eq!(
            printed(launch(&["balanced", "--disc", "x"], &[], "--disc")),
            "clear|--disc x"
        );
        for flag in ["--headless", "--no-pace"] {
            assert_eq!(
                printed(launch(&["balanced", flag], &[], NEW)),
                format!("clear|{flag}")
            );
        }
        assert_eq!(
            printed(launch(&["balanced", "--power-mode", "battery"], &[], NEW)),
            "clear|--power-mode battery"
        );
    }

    /// A service that is there but cannot answer leaves the guard unknown.
    #[test]
    fn an_unanswered_switch_becomes_yield() {
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("aotd.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let service = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let result = launch(
            &["balanced"],
            &[("NIKA_AOTD_SOCKET", socket.to_str().unwrap())],
            NEW,
        );
        service.join().unwrap();
        assert!(printed(result).starts_with("yield|--power-mode balanced --pacing-guard yield"));
    }

    /// The whole hand-over with a stand-in for sudo: measure as a user, rebuild
    /// in the system store, apply one plan and approve the others.
    #[test]
    fn setup_fills_the_system_store_with_the_reviewed_plans() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let log = root.join("log");
        let tuner = root.join("tuner");
        // Same answers as the real tool for the calls the script makes.
        stub(
            &tuner,
            r#"echo "$ROLE $*" >>"$LOG"
plans='[{"profile":"performance","path":"/s/p","plan_hash":"aa"},{"profile":"balanced","path":"/s/b","plan_hash":"bb"},{"profile":"battery","path":"/s/y","plan_hash":"cc"}]'
case $1 in
calibrate) echo "{\"calibration_path\":\"/u/c.json\",\"plans\":$plans}" ;;
compile) echo "${ROOT_PLANS:-$plans}" ;;
apply) [[ $* == *--dry-run* ]] && echo '{"plan":{"steps":[{"target":"thp","value":{"primary":"madvise"}}]}}' || echo '{"state":"committed"}' ;;
*) echo '{}' ;;
esac"#,
        );
        let sudo = root.join("sudo");
        stub(&sudo, "ROLE=root exec \"$@\"");
        stub(&root.join("systemctl"), "echo \"systemctl $*\" >>\"$LOG\"");
        let path = format!("{}:{}", root.display(), std::env::var("PATH").unwrap());
        let run = |answer: &str, extra: &[(&str, &str)]| {
            let _ = fs::remove_file(&log);
            let mut command = Command::new("bash");
            command
                .arg("-c")
                .arg(format!("echo {answer} | bash \"$0\""))
                .arg(shipped("usr/libexec/nika/tune-setup"))
                .env("PATH", &path)
                .env("LOG", &log)
                .env("ROLE", "user")
                .env("NIKA_TUNER", &tuner)
                .env("XDG_DATA_HOME", root.join("data"))
                .envs(extra.iter().copied());
            let output = command.output().unwrap();
            (output, fs::read_to_string(&log).unwrap_or_default())
        };
        let (output, calls) = run("yes", &[]);
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(calls.contains("user calibrate"));
        assert!(calls.contains("root compile --workload nika-interactive --calibration /u/c.json"));
        assert!(calls.contains(
            "root apply --workload nika-interactive --profile balanced --approve-plan bb"
        ));
        for (profile, hash) in [("performance", "aa"), ("battery", "cc")] {
            assert!(calls.contains(&format!(
                "root approve-profile --workload nika-interactive --profile {profile} --approve-plan {hash}"
            )));
        }
        assert!(calls.contains("systemctl enable --now nika-aotd.socket"));

        let (output, calls) = run("no", &[]);
        assert!(!output.status.success());
        assert!(!calls.contains("--approve-plan") && !calls.contains("systemctl"));

        let other = r#"[{"profile":"balanced","path":"/s/b","plan_hash":"zz"}]"#;
        let (output, calls) = run("yes", &[("ROOT_PLANS", other)]);
        assert!(!output.status.success());
        assert!(!calls.contains("--approve-plan"));
    }
}
