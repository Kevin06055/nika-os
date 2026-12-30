# AOT-Tune

Run from this Cargo workspace. For a fixture, populate its `sys/` and `proc/` directories with kernel-shaped attributes. On Windows, mock PCI entries encode colons as underscores, as in `0000_00_02.0`.

~~~text
cargo run -- calibrate --out-dir <store> --workload nika-interactive --sysroot <fixture> --calibration-fixture <measurements.json>
cargo run -- plan --profile balanced --out-dir <store> --workload nika-interactive --sysroot <fixture>
cargo run -- apply --profile balanced --out-dir <store> --workload nika-interactive --sysroot <fixture> --approve-plan <balanced-hash>
cargo run -- approve-profile --profile performance --out-dir <store> --workload nika-interactive --sysroot <fixture> --approve-plan <performance-hash>
cargo run -- switch-profile --profile performance --out-dir <store> --workload nika-interactive --sysroot <fixture>
cargo run -- launch-profile --profile performance --out-dir <store> --workload nika-interactive --sysroot <fixture>
~~~

## Calibration at install or first boot

For an opted-in install or first-boot job, invoke `aot_tuner calibrate --out-dir <store>` as an unprivileged Linux user. `aot_tuner --calibrate` and `aot_tuner compile --calibrate` also run the cache-aware calibration pass. Keep the store across boots. `<store>/<h_hw>/calibration.json` contains the method and schema versions, hardware and topology hashes, typed measurements, derived thresholds, provenance, and the canonical evidence digest. A per-hardware lock and atomic publication allow installers to retry after an interrupted sample. Subsequent invocations reuse the cache and report `reused: true`. Kernel-only fingerprint changes can require recompiling and reapproving plans while retaining calibration; a mismatched topology or damaged cache fails closed.

The local worker samples up to eight representative cores with temporary thread affinity, median dependent-load and integer throughput scores, and one SMT comparison when a sibling pair is available. It samples streaming reads and a first-touch NUMA comparison when a remote node is available. LLC scores group those dependent-load samples by domain. Available sensors provide a peak temperature and an optional package-power estimate. Storage inputs are read-only queue and rotation hints. The worker checks a cooperative 600 ms measurement budget, reduced to 400 ms without a readable thermal sensor, stops at 80 °C, and defers on a discharging battery. These are short workload proxies for profile synthesis. [Linux queue attributes](https://docs.kernel.org/admin-guide/abi-stable.html) · [Linux powercap counters](https://docs.kernel.org/power/powercap/powercap.html)

A fixture is a JSON object with the same typed fields as `calibration.json`’s `evidence.metrics`. Supply at least one measured input. For example, `{"memory_mib_per_second":8500,"numa_remote_penalty_permille":280,"peak_temp_millic":77000}` exercises memory, NUMA, and boost policies. The initial fixture import requires `--sysroot`. Live execution rejects fixture-tagged calibration plans.

## Profiles and Nika launcher integration

`compile` emits the selected profile or all three. The default workload stores profiles at `<store>/<h_hw>/<profile>.json`. Nika profiles are under `<store>/<h_hw>/<workload>/<profile>.json`, with `nika-interactive` and `nika-relinked` as supported workloads. `compile` and `calibrate` also publish adjacent `.fastplan` files with versioned MessagePack rows, resolved relative routes, and exact write bytes. `plan` and `apply --dry-run` print reviewable JSON. The approval hash covers the settings, dependencies, fingerprint, workload, and calibration reference. Older plans and WAL records remain readable. The CLI can prepare a fast plan from a legacy JSON artifact when its sidecar is absent. [MessagePack serde codec](https://docs.rs/rmp-serde/latest/rmp_serde/)

`launch-profile` returns a versioned JSON record (schema 2) keyed by the plan hash. Its CPU list, latency sensitivity, NUMA locality hint, THP choice, IRQ policy, frame pacing, hugepage advice, and scheduler choice are inputs for a launcher or daemon. The interactive profile can favor measured lower-latency LLC domains and a deadline I/O scheduler. The relinked profile adjusts EPP using calibration thresholds. IRQ placement remains under the existing system policy. Kernel affinity writes target the cgroup v2 `aot-tune-workload` and apply to processes already assigned to it. [Linux cgroup v2 cpusets](https://docs.kernel.org/admin-guide/cgroup-v2.html)

## Setting up a machine

`/usr/libexec/nika/tune-setup`, run as the desktop user, does the whole sequence below and asks before it applies anything. By hand:

~~~text
aot_tuner calibrate --workload nika-interactive --out-dir ~/.local/share/nika/aot-tune
sudo aot_tuner compile --workload nika-interactive --calibration <calibration_path from the first command>
sudo aot_tuner apply --workload nika-interactive --profile balanced --approve-plan <hash>
sudo aot_tuner approve-profile --workload nika-interactive --profile performance --approve-plan <hash>
sudo aot_tuner approve-profile --workload nika-interactive --profile battery --approve-plan <hash>
sudo systemctl enable --now nika-aotd.socket
~~~

Two stores are needed because calibration refuses to run as root, while `/var/lib/aot-tune` is readable by root only. `compile --calibration` takes the measurements across after checking their digest and hardware. Root rebuilds the plans, so nothing else from the user's store is trusted, and the same measurements give the same plan hashes. The user's own store stays readable for `launch-profile`.

The first `apply` matters: a switch touches only controls that an `apply` took ownership of. Repeat the sequence after an update that changes the kernel or a driver. Calibration is reused; plans are rebuilt and need approval again.

## Starting a game

~~~text
/usr/libexec/nika/ps1-launch <performance|balanced|battery> <nika_ps1_player> [player arguments]
~~~

This is the contract between a launcher and the tuner:

1. **Switch.** `aot_tuner request-profile <mode>` asks `nika-aotd.socket` (`/run/nika/aotd.sock`, group `wheel`) and prints the switch report. It needs no root, and can only select a plan that was already approved.
2. **Read the guard.** `aot_tuner pacing-guard` turns that report into `clear`, `downgrade` or `yield`. A refused or unreadable switch is `yield`. Without the socket the tuner holds nothing, so the guard is `clear`. A `NIKA_PACING_GUARD` that is already set wins; an unknown value counts as `yield`.
3. **Start the player** with `--power-mode <mode> --pacing-guard <guard> --limiter-owner guest_runtime`, and with `NIKA_PACING_GUARD` exported. The flags are left out for headless or unpaced runs, when the caller already chose a mode, and for players that do not list them in `--help`.

`launch-profile` is for a launcher that wants the CPU list, hugepage advice or upload path as well. A Vulkan host adds `--present-path vulkan-host --surface-report <runner log>` once it has shown frames. The PS1 player has no Vulkan surface, so it takes no surface report.

## Power modes and pacing

`src/power.rs` holds one baseline (balanced) and a delta per mode. Every mode sets THP to `madvise` and `vm.compaction_proactiveness` to `0`, and tells launchers to request hugepages with `MADV_HUGEPAGE`. Scheduler choices are `scx_lavd` gaming (performance), `scx_bpfland` auto (balanced), and `scx_lavd` powersave (battery); the tuner reports them and does not switch schedulers.

Only one component may limit the frame rate. `launch-profile --limiter <none|nika-pace|gamescope|driver-low-latency>` records it, and `nika_pace` waits only when it is the owner. Battery never spins. Balanced and performance spin for the last 250 and 700 µs and cap each sleep at 4 and 2 ms. These windows are starting values that have not been measured on target hardware.

### The `nika_pace` contract

`src/pace.rs` decides whether `nika_pace` may wait for frames. `launch-profile --present-path <ps1-host|vulkan-host>` adds the result to the record as `nika_pace`; without it the record is unchanged.

| Path | Limiter | `nika_pace` |
| --- | --- | --- |
| `ps1-host` | Always the player (`guest_runtime`); any `--limiter` is refused | Observes |
| `vulkan-host` | `nika-pace` | Waits within the mode's budget |
| `vulkan-host` | `gamescope`, `driver-low-latency` or `none` | Observes |

The PS1 player blits through X11 or GDI and runs its own guest and presenter clocks. Started with `--power-mode` and `--pacing-guard`, those clocks follow the same budgets as `nika_pace`. Without a mode, or on a player older than Commit 6A, they spin for up to 700 µs whatever the power mode.

On Vulkan, `nika_pace` waits on the clock alone until its own presenter hands over a surface that has completed a present wait. The `presentation` section of `discover`, or a saved report, never counts as that. `--vulkan-report` supplies the memory class, which picks shared, direct or staged uploads; an unknown class uses staging. `--surface-report <runner log>` reads the newest `event=surface_report` line from `nika_host_runner`: `present_wait2` and `present_wait` give display feedback, while the fences keep clock-only pacing. State keyed to `graphics_hash` also carries `device_hash`, which leaves the memory class out. That separates a reclassified device, such as a partial aperture moving to `discrete_split`, from a new device or driver.

Switch reports carry `pacing_guard` when CPU power controls are contested. `downgrade` (a power daemon is running) caps the budget at balanced. `yield` (the value changed behind the tuner) stops spinning until a reviewed `apply`. The sleep bound stays in both cases. The launcher passes the guard on, because the journal is readable only by root. `NIKA_PACING_GUARD=$(aot_tuner pacing-guard report.json)` reads it from a saved report, or from standard input; an unreadable report prints `yield` and fails.

### Spikes

`aot_tuner pace-report --ps1-log <file>` reads the summary that the PS1 player prints on exit. `--verify-telemetry` on the player adds the frame budget and variance.

| Spike | Rule |
| --- | --- |
| `frame_delta` | Root mean square change between frames exceeds one frame |
| `frame_outlier` | 99th percentile above 1.5 frames, or any frame above 6 |
| `slice_overrun` | At least 1% of guest slices exceed one frame |
| `audio_underrun` | Any source or device underrun |

The frame limits come from the player's own verification check. What cannot be judged is listed in `unmeasured`. An uncapped or headless run still shows its slices, but they are not judged, because such a frame need not hold a frame of console time. `telemetry::Recorder` takes live samples from the guest, presenter and audio threads for when a host sends them.

The player's `[NIKA-PS1-SLICE]` line counts guest work only. Time blocked on a full audio queue is reported beside it as `audio_wait_ns` and never makes an overrun. Its `[NIKA-PS1-PACING]` line fills `pacing`: the budget, the spinning done, and `overspent` when the average frame spun longer than the budget. `matches_policy` is false when the player's budget differs from this tuner's for the same mode and guard, since each keeps its own copy of the table.

### Comparing modes across games

`aot_tuner pace-compare <log|directory>...` scores a set of player logs. Record each title in all three modes with `--verify-telemetry` and the same `--frames`, and interleave the modes so that heat or background load cannot favour one.

- **Checks:** a budget that is not the policy's, overspent spin, any audio error or any unmeasured field sets a run's score to 0, fails the set and fails the command.
- **Cadence score:** median, 99th percentile and swing of the frame time, repeated frames and missed presents.
- **Headroom score:** overruns, worst slice, real-time share and time blocked on audio.
- **System score:** the weakest title's, so an easy game cannot hide a heavy one. A run that draws almost nothing is marked `blank` and does not count.

Runs are compared only when title, region, frames and instruction count match. Modes are compared with balanced, the default, and a guard with its own mode. A difference is `suspected_…` when every one of 3 runs a side agrees, and confirmed at 5. `guard_cost` marks a guard that wakes later than its own mode by no more than the spin it removed; that is its price, not a regression. `limited` means pacing is sound but a guest needs more time than a frame has. Zero audio underruns can still hide a slow guest, because the player stretches audio; `stretched_audio_periods` shows how much.

Each console is one `GuestSystem` in `src/system.rs`. Adding one there does not touch the scoring, and titles on different consoles are never compared.

`launch-profile --present-path <path> --pacing-guard <name>` applies a guard to the contract. An unknown name counts as `yield`.

A presenter hands over its surface as JSON. The fallback that only knows the GPU finished drawing is `render_fence`. The older name `acquire_fence`, which Commit 6A still writes, is read as the same method.

`pace::suppress` answers a spike with one step that only lowers the budget. An overrun or underrun halves the spin. A late frame whose work fit halves the sleep bound, down to 1 ms. Without slice or audio data it changes nothing.

`MesaCache` builds Mesa shader-cache environments that cannot combine a size cap, or the read-only Fossilize overlay, with single-file mode. Nothing sets these variables by default.

## Workload cgroup

`nika-workload-cgroup.service` runs `aot_tuner provision-cgroup` at boot. It enables the `cpuset` controller and creates `/sys/fs/cgroup/aot-tune-workload`. It applies no tuning and assigns no processes. A host without cgroup v2 or `cpuset` gets a status such as `unmounted` or `controller_unavailable`, exit code 0, and affinity stays skipped.

## Contention with power daemons

The tuner yields CPU policy, boost, ASPM, and GPU runtime power controls when `power-profiles-daemon`, `tuned`, `tuned-ppd`, `tlp`, or `auto-cpufreq` is running, and NVIDIA GPU controls when `nvidia-powerd` is running. It also yields any of these controls whose value changed behind it. Both cases are journalled as `contested` records and reported with state `contested`. A daemon record lifts when the daemon exits. A drifted control stays released until a reviewed `apply` or a `revert`. Swappiness and the dirty ratios are yielded only on drift: Bazzite's `tuned` writes them when a profile that sets them is selected, not while it merely runs.

Bazzite runs `tuned` and `tuned-ppd`, and its NVIDIA images enable `nvidia-powerd`. So on a stock install the tuner manages memory, storage and CPU affinity, and leaves CPU frequency, boost, ASPM and GPU power to those daemons. Older binaries cannot read a journal that contains these records or the compaction target.

## Hardware discovery and the fingerprint

`aot_tuner discover` prints the fingerprint, its hashes and a `graphics` section. A live run reads PCI display controllers from sysfs and runs `/usr/bin/vulkaninfo`. A fixture passes `--sysfs <dir>` and, optionally, `--vulkan-report <saved vulkaninfo output>`.

Fingerprint schema 2 binds three things:

| Hash | Covers | Used for |
| --- | --- | --- |
| `h_hw` | CPU models and microcode, memory to the GiB, board, BIOS, storage, PCI GPU models | Calibration and plan directories |
| `full_hash` | `h_hw` plus kernel and driver versions | Plan validity |
| platform | CPU models without microcode, memory to the GiB, board | Journal records |

Each Vulkan device gets a memory class: `uma_shared` (integrated or CPU), `discrete_rebar` (one host-visible device-local heap covers at least 90% of all device-local memory) or `discrete_split`. A report without memory data leaves a discrete device unclassified. The Vulkan section has its own `graphics_hash` and stays out of the hashes above, because it depends on the loader, the drivers and the user running the probe. Device and driver UUIDs are not read.

`hardware.gpu` is empty in a live report. It holds only GPUs given in supplied evidence. Discovery fills `pci_gpus`, and `h_hw` covers both, so plans follow the real GPU; copying one into the other would change the hashes of every existing plan. `software.distribution` comes from `/etc/os-release`, then `/usr/lib/os-release`, and is left out of every hash for the same reason.

`preferred_gpu` is the device a renderer should choose by default: discrete, then integrated, then virtual, and a software rasterizer only when nothing else exists. It is advice. The presenter's surface report names the device that was really used, and the pacing contract follows that one. On a hybrid laptop without such a report the memory class stays unknown and uploads are staged, which works on both GPUs.

A virtual machine may have no cpufreq and report microcode `0xffffffff`. Compilation then skips the missing controls and lists them.

A GPU mode switch that removes a device from the PCI bus changes `h_hw`, so each mode needs its own calibrated and approved plans. The journal is unaffected.

### Presentation metadata

`discover` also prints a `presentation` section from the same report: watched present, swapchain and latency extensions and features, surface present modes and image counts, and whether the low-latency or Gamescope WSI layer is listed. Every value is `reported_unverified`, and none of it is hashed. Surface data appears only when the probe runs inside a display session. A listed layer is installed, not enabled.

### `vulkaninfo` in the image

Bazzite installs `vulkan-tools`. `build_files/build.sh` adds it if that ever changes, and the live ISO build stops when `vulkaninfo` is missing. Without the tool, the probe reports `missing` and nothing else changes.

## Reboots

Journal records carry the kernel boot ID. The first operation after a reboot writes a `reboot` record: approvals are kept, controls owned before the reboot are owned again at their present values, and an unfinished transaction is dropped. Those controls are listed in `rebaselined`. A control that cannot be read at that moment is released. Within one boot an outside change is still contested, and a running power daemon keeps its controls after a reboot too. Records written before boot IDs existed are dated by comparing the journal's modification time with `btime` in `/proc/stat`, so a badly set clock can misdate them.

## Upgrading from fingerprint schema 1

No step is needed. Journal records, plans and approvals made under schema 1 are accepted while the machine's schema-1 hashes still match. `--profile` finds an old plan when no new one exists, and the next compile copies old calibration to the new `h_hw` directory, leaving the original in place. A kernel update rejects old plans, as it did before. If microcode or the reported memory size also changed, calibration is measured again. The journal still opens after the reboot.

## Rolling back

An older binary cannot read a journal written by this version and reports `InvalidJournal`. `bootc` keeps `/var` across deployments, so the journal survives `bootc rollback`. After rolling back and rebooting, set it aside:

~~~text
sudo mv /var/lib/aot-tune/runtime.wal /var/lib/aot-tune/runtime.wal.schema2
~~~

The reboot has already restored the kernel defaults, so no restore information is needed. Then `apply` the old reviewed plan again, because approvals live in the journal. Plans and calibration from before the upgrade are untouched; the older binary rejects plans compiled by this one. If you swap binaries without rebooting, run `revert` with this version before moving the journal.

## Apply, switch, and recovery

Omit `--sysroot` for Linux host execution. Live apply, approval, revert, and recovery run as root and use `/var/lib/aot-tune/runtime.wal`. Fixtures use `.aot-tune/runtime.wal` inside the fixture root. Either use a stored profile selection or supply `--plan <file>`.

A reviewed ordinary `apply` enrolls eligible resources and approves the applied calibrated artifact. Use `approve-profile` with each additional reviewed hash to approve more profiles. `switch-profile` and `apply --fast-switch` reuse exact approvals and touch owned targets only. A switch appends and syncs one intent with the hardware fingerprint, plan hash, target profile, and exact prior and requested values of changed controls. After readback it appends and syncs a compact completion bitmap. An unchanged switch appends zero records. `recover` rolls back an unfinished batch. `revert` restores the original owned values in reverse dependency order and clears switch approvals. Foreign changes are reported and preserved.

### Reuse a switch session

For an in-process Rust caller, load a `PreparedSwitch` with `PreparedSwitch::decode` and keep the same `Runtime` and `FsBackend` across `Runtime::switch_prepared` calls. The session keeps positioned read and write descriptors open and uses a 256-byte stack buffer for ordinary kernel attributes. It rechecks typed routes, file identity, ownership, and the capability checks needed for each write. Prerequisites are verified before their dependents run. Independent writes share the final readback pass. [Linux sysfs attribute I/O](https://docs.kernel.org/filesystems/sysfs.html)

For a launcher or compositor process, start `aot_tuner serve --out-dir <store> --workload <workload>` once, with `--sysroot <fixture>` for a fixture. It loads the prepared profiles that exist and fails if there are none; a known profile without a plan answers `profile_not_compiled`. Send `performance`, `balanced`, or `battery` as one line per request and read one JSON reply per request. Each selected profile still requires its recorded approval. Send `quit` or close stdin to release the journal lock before running a separate `revert` or `recover`. Windows fixture sessions hold their open control files against replacement until the session ends. In-place edits remain observable.

## Timing

The switch report includes `transaction_us` for execution on an open runtime, `preflight_us` for inspecting controls and capturing the delta, `wal_write_us` for journal appends and durability flushes, and `wal_records` for the append count. One-shot calls also report `cli_us` through completion, before JSON output. `below_target` uses the CLI duration when available and the transaction duration in a reusable session.

~~~text
cargo test --release --locked --test profiles warm_switch_latency_sample -- --ignored --nocapture
~~~

The benchmark runs 30 changed and 30 unchanged switches after warming both directions. It reports min, median, p95, and max. Set `AOT_TUNE_BENCH_MODE=legacy` for the unpooled control path in the same release build. Initial calibration, approvals, process startup, and WAL replay are outside these warm samples. The named WAL retains both flushes for changed switches.

For WSL2, build the Linux test executable with `cargo test --release --locked --target x86_64-unknown-linux-gnu --test profiles --no-run`. Pass the resulting ELF path to `sh tools/bench-wsl-tmpfs.sh <executable>` inside WSL2. The script creates a private mount namespace and a temporary tmpfs under `/tmp`. Run it once for each benchmark mode. This exercises fixture settings on a Linux filesystem. Real kernel control and durable storage latency can differ. [WSL command reference](https://learn.microsoft.com/en-us/windows/wsl/basic-commands)

### Measured release timings

Each row contains 30 samples. The unpooled control and prepared path ran sequentially on the same host. The earlier M3 Windows medians were 34.2 ms changed and 5.7 ms unchanged.

| Fixture | Path | Mode | Min (µs) | Median (µs) | p95 (µs) | Max (µs) |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| Windows | Changed | Unpooled | 17,535 | 58,885 | 78,976 | 80,173 |
| Windows | Changed | Prepared | 1,801 | 3,953 | 5,005 | 5,078 |
| Windows | Unchanged | Unpooled | 1,716 | 13,157 | 14,545 | 14,855 |
| Windows | Unchanged | Prepared | 130 | 669 | 818 | 834 |
| WSL2 Ubuntu tmpfs | Changed | Unpooled | 442 | 489 | 538 | 564 |
| WSL2 Ubuntu tmpfs | Changed | Prepared | 101 | 113 | 150 | 218 |
| WSL2 Ubuntu tmpfs | Unchanged | Unpooled | 75 | 83 | 112 | 114 |
| WSL2 Ubuntu tmpfs | Unchanged | Prepared | 23 | 24 | 28 | 29 |

Windows changed-switch preflight fell from 12,541 µs to 670 µs at the median. WAL writes and flushes moved from 2,107 µs to 1,993 µs, with both flushes retained. The prepared path met the 5 ms median target in each fixture family. Windows changed p95 exceeded it by 5 µs in this run. One-shot CLI startup and live Linux controls were outside the warm benchmark.

## Image integration and safety boundaries

`nika-os` builds this workspace with `cargo build --release --locked` in a Fedora 45 builder stage of `Containerfile` and copies only the binary to `/usr/libexec/nika/aot_tuner` (mode `0755`), with `/usr/libexec/nika/aot_tune` kept as a compatibility symlink. The default `--out-dir` is `/var/lib/aot-tune`, matching the WAL path and `nika-aotd@.service`'s `StateDirectory=aot-tune` (`StateDirectoryMode=0700`). The image build runs both names once, and the live ISO build stops if its base image lacks the tuner, `vulkaninfo` or the cgroup unit. On a fresh install a missing `runtime.wal` is treated as an empty journal and initialized on first use.

`aot_tuner serve` speaks over standard input and output. `nika-aotd.socket` starts one `nika-aotd@.service` per connection with the connection as both, so nothing runs between switches. A session holds the journal lock and is stopped after 60 seconds. The socket is not enabled in the image; `tune-setup` enables it. These units replace `nika-aotd.service`, whose `serve` got no input and exited at once. They do not depend on `scx_loader.service`, because the tuner only recommends a scheduler.

Tier 3 changes (kernel builds, kernel arguments, or image variant changes) stay recommendation-only on immutable `bootc`; the tuner never performs runtime kernel builds, and `Consent::approve` refuses that tier. `src/scx.rs` keeps the `org.scx.Loader` names and mode numbers behind a mock; no live D-Bus client is wired in, so default and offline builds do not depend on `zbus`.

`aot_tuner` is the only plan, state, and tier owner. The former `nika-aotd` workspace was retired; its graph, set-cover, tactic-search, roofline, and scheduler-mode modules now live in `src/` with their tests in `tests/`. The roofline model is deferred: nothing measures peak FLOPs, so it has no default figures and builds nothing from calibration.
