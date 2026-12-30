# NikaOS × Nika Static-Recompilation Architecture Baseline Audit

Baseline: `D:\MyWorks\Nika\nika-os` at commit `54d89d7`, audited against the
parent `D:\MyWorks\Nika` runtime/spec tree and the pinned `thirdparty/` repos.
This is a docs-only audit. Grounding for every driver/Vulkan fact is in
`README.md`, `vulkan-extensions.md`, `amd-runtime.md`, `nvidia-runtime.md`.
Terminology: guest targets are **static recompilation / statically recompiled
runtimes** (native AOT-recompiled binaries + host hardware shims), never
"emulation" for the Nika runtime path.

---

## 1. Ecosystem Map, `aot_tune` / `nika-aotd` Audit, Rename Impact

### 1.1 Two-repo boundary

| Side | Path | Role |
| --- | --- | --- |
| `nika-os` | `aot_tune/` | Monolithic Rust crate (single package `aot_tune`, `edition 2021`, `publish = false`). CLI: `discover`, `dry-run`, `compile`, `calibrate`, `plan`, `apply`, `approve-profile`, `switch-profile`, `launch-profile`, `revert`, `recover`, `serve`. |
| `nika-os` | `aot_tune/src/profile_cli.rs` | All profile/state commands; `DEFAULT_STORE = "/var/lib/aot-tune"`; stdin/stdout `serve` session server; `--out-dir`, `--sysroot`, `--workload`, `--profile`, `--plan`, `--approve-plan`, `--calibration-fixture`, `--fast-switch`. |
| `nika-os` | `aot_tune/src/fingerprint.rs` | `Hardware`, `Software`, `Evidence`, `Fingerprint`, `Hash` (SHA-256 over RFC 8785 canonical JSON), `h_hw = Hash(schema, hardware)`. |
| `nika-os` | `aot_tune/src/capability.rs` | Capability registry: `CpuTopology`, `CpuFreqGovernor`, `TransparentHugePages`, `FixtureStore`; drivers `IntelPstate`, `IntelCpufreq`, `AmdPstate`, `AmdPstateEpp`, `AcpiCpufreq`. |
| `nika-os` | `aot_tune/src/topology.rs` | Linux sysfs CPU topology (cores, siblings, LLC domains, NUMA). |
| `nika-os` | `aot_tune/src/kernel.rs` | `Target` control protocol, `Backend`/`FsBackend` (fixture or live), `Target::targets()`, routes, readback, ownership. |
| `nika-os` | `aot_tune/src/profile.rs` | `ProfilePlan` (schema 1/2), `Step`, `Affinity`, `Workload`, `choose()` per target/profile, `launcher_profile()`. |
| `nika-os` | `aot_tune/src/calibration.rs`, `src/calibration/linux.rs` | Calibration evidence/thresholds; Linux proxy measurement. |
| `nika-os` | `aot_tune/src/runtime.rs`, `src/transaction.rs` | WAL (`runtime.wal`, `MAX_JOURNAL_BYTES = 16 MiB`), ownership, apply/switch/revert/recover, fault injection. |
| `nika-os` | `aot_tune/src/fastplan.rs` | MessagePack `.fastplan` (`VERSION = 1`, `MAX_FASTPLAN_BYTES = 1 MiB`), `PreparedSwitch`. |
| `nika-os` | `aot_tune/src/planner.rs` | Closed action protocol (`Inspect`, `SetFixtureValue`), DAG ordering, `Profile`, `Tier`. |
| `nika-os` | `aot_tune/tests/{discovery,planner,profiles,transaction}.rs` | Fixture tests + `profiles` includes CLI black-box tests and `warm_switch_latency_sample`. |
| `nika-os` | `nika-aotd/` | Separate Cargo workspace (`nika-aot-core`, `nika-aot-bench`, `nika-aotd`). **Not built or installed by `Containerfile`/`build_files/build.sh`**; README states live probing and zbus wiring are "parked for v2". |
| `nika-os` | `system_files/usr/lib/systemd/system/nika-aotd.service` | Installed, **not enabled** by `build.sh`. Runs `/usr/libexec/nika/aot_tune serve --out-dir /var/lib/aot-tune --workload nika-interactive`, `ConditionPathExists=/usr/libexec/nika/aot_tune`, `StateDirectory=aot-tune`, `Restart=no`, `StandardInput=null`. |
| `nika-os` | `system_files/usr/share/scx_loader/config.toml` | `default_sched = ""`, `default_mode = "Auto"`; presets for `scx_lavd`, `scx_bpfland`, `scx_rusty`. `build.sh` enables `scx_loader.service`. |
| `nika-os` | `system_files/usr/share/polkit-1/rules.d/50-nika-scx.rules` | Allows `wheel` to call `org.scx.*` actions. |
| `nika-os` | `Containerfile` | Fedora 45 builder (`rustc >= 1.89` for zbus 6 check, `--locked`), copies `aot_tune/Cargo.toml`, `Cargo.lock`, `src/`, builds, installs `/usr/libexec/nika/aot_tune`. Base `ghcr.io/ublue-os/bazzite-nvidia-open:stable`. Runs `/ctx/build.sh`, `bootc container lint`. |
| `nika-os` | `build_files/build.sh` | Copies `system_files/`, creates `/usr/libexec/nika/runtimes`, installs `scx-tools`/`scx-scheds` if missing, enables `podman.socket` and `scx_loader.service`. |
| `D:\MyWorks\Nika` | `src/ps1/**` | PS1 static-recompilation pipeline (`ingest`, `analysis`, `semantics`, `relink`) + runtime (`bios_services`, `cdrom_dma_mmio`, `gpu_vram`, `gte_cop2`, `mdec`, `spu`, `timers`, `pad_sio0`, `disc_image`) + host (`ps1_host_*`, `ps1_player_main.cpp`, `ps1_native_launch.cpp`, `ps1_frame_pacing.hpp`). |
| `D:\MyWorks\Nika` | `src/psp/**`, `src/ps2/**`, `src/ps3/**` | PSP Allegrex/HLE startup, PS2 full EE/VU/GS/IOP stack + `host/runner/ps2_session.cpp`, PS3 ingest stubs. |
| `D:\MyWorks\Nika` | `src/host/**`, `src/common/**` | Shared host window/audio/input/Vulkan presenter (`src/host/vulkan/presenter.cpp`), `nika_host_runner` (supports `NIKA_RUN_PS2`). |
| `D:\MyWorks\Nika` | `specs/ps1/`, `specs/psp/`, `specs/ps2/`, `specs/ps3/`, `specs/os/`, `specs/media/`, `specs/tuner/AOT_TUNE_SPEC.md` | Behavioral/ABI contracts. Note `specs/tuner/AOT_TUNE_SPEC.md` is 275 KB and encodes a much larger "AOT-Tune" model (Section 26 capability registry, Section 23 typed privileged executor, `$E \cdot T^n`, `INV-1..INV-15`). |

### 1.2 What already works (and what is stubbed)

| Area | Implemented today | Gap / hardcoded assumption |
| --- | --- | --- |
| Fingerprinting | CPU identity, board/BIOS, memory, storage, GPU `DeviceModel { vendor_id, model_id, firmware }`; canonical SHA-256 `full_hash` + `h_hw` | `Software.distribution` enum only `Arch`/`CachyOs` (base image is Bazzite/Fedora, so distribution is `None`); `gpu_drivers: Vec<DriverVersion{catalog_id, version}>` is catalog-ID based and has no `driverID`, `driverInfo`, `pipelineCacheUUID`, queue families, swapchain modes, or capability flags; no Vulkan loader/device probe; no memory-architecture classification. |
| Capabilities | `CpuTopology`, `CpuFreqGovernor` (policy0 only, `SupportedLimited`/`DiscoveryOnly`), `TransparentHugePages` (`SupportedLimited`) | No `scx`, `cpuidle`, `cpu_dma_latency`, GPU power, shader cache, `present_id2`, GPL, pipeline-binary, NV low-latency2, anti-lag, or VRAM/memory-class capabilities. `denied` set exists but unused by CLI. |
| Profile compilation | 3 profiles (`performance`, `balanced`, `battery`), 3 workloads (`general`, `nika-interactive`, `nika-relinked`), calibration threshold overrides, `.json` + `.fastplan` | "Tactics" are fixed `choose()` match arms, not an enumerated candidate set with a cost model. No generation (`ps1`/`psp`/`ps2`/...) axis. No per-title override. |
| Controlled targets | `CpuPolicy{id,driver}` (+ EPP secondary), `Boost`, `IntelNoTurbo`, `WorkloadCpus`, `Thp`, `Swappiness`, `DirtyRatios`, `NumaBalancing`, `BlockScheduler{Nvme|Sata}`, `Aspm`, `GpuRuntimePm` | No `scx_loader`, no per-device EPP on multi-policy, no `cpuidle`, no `cpu_dma_latency`, no `vm.compaction_proactiveness`, no `vm.max_map_count`, no `vm.page-cluster`, no IRQ affinity, no GPU clock/power/profile (only runtime-PM on/auto), no shader cache env, no `memfd`. `WorkloadCpus` writes a **pre-existing** cgroup `sys/fs/cgroup/aot-tune-workload/cpuset.cpus`. |
| Calibration | Per-core dependent-load/throughput, LLC latency, SMT, memory bandwidth, NUMA penalty, NVMe hint, rotation, peak temp, package power; 600 ms budget (400 ms without sensor), stop at 80 °C, defer on discharging battery; cached per `h_hw` | Only proxy micro-benchmarks; no frame-time/tail-latency or power-per-watt objective; no holdout/title scene model. |
| WAL / ownership | Write-ahead journal with single intent + completion bitmap, readback, ownership tracking, `ForeignModified` preservation, `recover`, `revert`, open-fd `PreparedSwitch` | WAL is a JSON/bytes journal in `/var/lib/aot-tune/runtime.wal`; no migration/version field for schema evolution beyond serde defaults; no cross-boot `bootc` hook. |
| `serve` | Line protocol over stdin/stdout (`performance|balanced|battery|quit`), one JSON reply per line, requires recorded approvals; released on EOF | It is **not** a daemon; unit has `StandardInput=null` and is disabled. No Unix socket, no event subscription, no AC/battery auto mode (README notes async/daemon deferred). |
| `launch-profile` | Emits JSON record: `schema`, `plan_hash`, `h_hw`, `profile`, `workload`, `calibration_digest`, `cpus`, `latency_sensitive`, `prefer_local_numa`, `irq_policy: "preserve"`, `transparent_hugepages` | Not an exec bundle; no env vars, no GPU/PRIME selection, no Gamescope args, no `nika_pace` config, no guest profile, no `memfd` handoff. |
| `nika-aotd` | Pure domain logic: `hardware.rs` fixture parsers, `roofline.rs`, `graph.rs`, `batch.rs`, `planner.rs`, `tactic_search.rs` (successive halving), `tiers.rs` (Tier0–Tier3; Tier3 declarative only), `executor.rs` state machine, `scx_dbus.rs` guarded stub + `MockScxControl` | **Not integrated**: no live `/sys` or `/proc` probe (README: "v1 only parses synthetic fixtures"), no `zbus`, no live `scx_loader` call, state in `/var/lib/nika-aotd` (no `StateDirectory=nika-aotd` in the unit), not built by `Containerfile`. Its planner maps profiles to `scx_lavd`/`scx_bpfland`/`scx_rusty`/`KernelDefault` with `org.scx.Loader` mode numbers `0..=4` — that contract is **duplicated** in `aot_tune`'s roadmap and must be consolidated into one owner. |

### 1.3 Power/workload naming mapping (existing → target)

| Existing | Target axis | Notes |
| --- | --- | --- |
| `Profile::{Performance,Balanced,Battery}` (serde `snake_case`) | `power_mode` (`performance`/`balanced`/`battery`) | Same three names; keep wire compatibility. |
| `Workload::{General,NikaInteractive,NikaRelinked}` | keep, then add `guest: "ps1" \| "psp" \| "ps2" \| ...` and `title_hash: Option<...>` | `nika-interactive`/`nika-relinked` are session shapes, not consoles. |
| `Distribution::{Arch,CachyOs}` | extend with `Bazzite`/`Fedora`/`Other`, and make unknown distributions non-fatal | Current base image would not match. |

### 1.4 Rename impact `aot_tune` → `aot_tuner`

**Decision: keep `/var/lib/aot-tune` and `aot-tune-workload` as the canonical
on-disk/contract identifiers for Commit 1.** The rename is binary/package-name
only; changing the store path would invalidate every existing WAL, calibration
cache, `.fastplan`, and `StateDirectory` without benefit. Add a one-release
alias (`/usr/libexec/nika/aot_tune` → `aot_tuner` symlink) so a partially
upgraded image still satisfies the unit.

| Item | Current | After |
| --- | --- | --- |
| Directory | `aot_tune/` | `aot_tuner/` |
| Cargo package / lock root | `name = "aot_tune"` | `name = "aot_tuner"` (regenerate `Cargo.lock`; Containerfile uses `--locked`) |
| Crate imports | `use aot_tune::...` in `main.rs`, `profile_cli.rs`, all four `tests/*.rs` | `use aot_tuner::...` |
| Test binary macro | `env!("CARGO_BIN_EXE_aot_tune")` (`tests/profiles.rs`, `tests/discovery.rs`) | `CARGO_BIN_EXE_aot_tuner` |
| `Containerfile` | `WORKDIR /src/aot_tune`, `COPY aot_tune/...`, `./target/release/aot_tune`, install `/usr/libexec/nika/aot_tune` | `aot_tuner/...`, install `/usr/libexec/nika/aot_tuner` (+ alias symlink) |
| `build_files/build.sh` | comment mentions `aot_tune serve` | update comment; keep unit enablement unchanged |
| `nika-aotd.service` | `ConditionPathExists=/usr/libexec/nika/aot_tune`, `ExecStart=.../aot_tune serve` | `/usr/libexec/nika/aot_tuner`; keep `--out-dir /var/lib/aot-tune`, `StateDirectory=aot-tune` |
| Env var | `AOT_TUNE_BENCH_MODE` (`tests/profiles.rs` / README) | accept `AOT_TUNER_BENCH_MODE` with `AOT_TUNE_BENCH_MODE` fallback |
| Bench script tmp prefix | `/tmp/aot-tune-bench.XXXXXX` (`tools/bench-wsl-tmpfs.sh`) | cosmetic rename |
| Docs | `aot_tune/README.md` | update binary/package names, keep store paths |
| `specs/tuner/AOT_TUNE_SPEC.md` (parent) | read-only | do not edit in this repo; note divergence |
| `cgroup` contract | `sys/fs/cgroup/aot-tune-workload` (`kernel.rs` `WORKLOAD`, `tests/profiles.rs`) | **keep** (external launcher contract) |
| State dir | `/var/lib/aot-tune` (`runtime.rs`, `profile_cli.rs`, unit) | **keep**; add schema-version field to WAL/calibration before any migration |

### 1.5 Cargo dependency evaluation

Current deps: `rmp-serde`, `serde` (derive), `serde_json`,
`serde_json_canonicalizer`, `sha2`, `tempfile`, and `rustix` (Linux:
`fs, process, thread`). No `ash`, no `libloading`, no `nvml-wrapper`.

| Option | Assessment |
| --- | --- |
| `ash` | Rejected for this stage: hundreds of generated bindings + type-level unsafe everywhere, conflicts with `#![forbid(unsafe_code)]` in both `main.rs` and `lib.rs`. |
| `nvml-wrapper` | Adds an FFI chain and a version-coupled API surface for ~20 functions that are one `dlopen` table; prefer dynamic loading or `nvidia-smi` parsing behind a trait. |
| `libloading` | Small and sufficient for Vulkan/NVML symbol loading, but `Library::new`/`get` are `unsafe`; requires a dedicated FFI module with `#[allow(unsafe_code)]`, not the current `forbid`. |
| Zero-new-dep (recommended for Commit 1) | Sysfs/procfs parsing + optional structured subprocess adapters (`vulkaninfo`, `nvidia-smi`) behind a trait, so CI/offline/locked builds stay clean and `forbid(unsafe_code)` holds. Introduce an isolated `nika-probe-ffi` crate only when in-process loading is required. |

Containerfile already validates `rustc >= 1.89.0` for zbus 6 but does **not**
`cargo test` or `cargo clippy`; CI only runs `just check` + image build.

---

## 2. Full Hardware, Driver & Memory-Architecture Discovery (`h_hw`)

### 2.1 Vulkan layer/runtime probe

- Primary: `libvulkan.so.1` (`vkEnumerateInstanceExtensionProperties`,
  `vkCreateInstance`, `vkEnumeratePhysicalDevices`,
  `vkGetPhysicalDeviceProperties`, `vkGetPhysicalDeviceProperties2` for
  `VkPhysicalDeviceDriverProperties` / `VkPhysicalDeviceIDProperties`,
  `vkGetPhysicalDeviceQueueFamilyProperties`, `vkGetPhysicalDeviceMemoryProperties`,
  extension enumeration). Fallback: `vulkaninfo --json` when loading is
  disallowed (VM/sandbox). Snapshot capture already relies on `vulkaninfo`
  text (`rtx4080-vulkan.txt`, `vm-vulkan.txt`), so a text/JSON parser is
  needed either way for re-baselining.
- New `h_hw` fields (schema bump, e.g. `fingerprint.schema = 2`):

| Field | Source | Invalidation role |
| --- | --- | --- |
| `api_version` | `VkPhysicalDeviceProperties.apiVersion` | Feature gating |
| `driver_id` | `VkPhysicalDeviceDriverProperties.driverID` | Driver family rules (version-gated Mesa/RADV/NVIDIA/Intel) |
| `driver_name`, `driver_info` | `VkPhysicalDeviceDriverProperties` | Human/audit identity; version gates |
| `driver_version` | `VkPhysicalDeviceProperties.driverVersion` | Driver update invalidation |
| `pipeline_cache_uuid` | `VkPhysicalDeviceProperties.pipelineCacheUUID[16]` | Mandatory invalidation for shader/pipeline caches |
| `device_uuid`, `driver_uuid` | `VkPhysicalDeviceIDProperties` | Per-device identity (hashed; do not publish raw serials) |
| `queue_families` | `vkGetPhysicalDeviceQueueFamilyProperties`: flags/count | Graphics/compute/transfer capability |
| `present_modes` | `vkGetPhysicalDeviceSurfacePresentModesKHR` when a surface exists | FIFO/MAILBOX/IMMEDIATE, VRR planning |
| `swapchain_min_max_images` | `VkSurfaceCapabilitiesKHR` | Queue-depth control in `nika_pace` |
| capabilities | extension/feature presence | `present_id`, `present_id2`, `present_wait`, `present_wait2`, `present_wait2` surface support, `graphics_pipeline_library`, `pipeline_binary`, `low_latency2`, `anti_lag`, `swapchain_maintenance1` |
| memory heaps/types | `vkGetPhysicalDeviceMemoryProperties` | UMA vs discrete classification |

Important: `rtx4080-vulkan.txt` was captured without a surface (`DISPLAY` unset),
so `present_modes`/`swapchain` caps must remain nullable and tested against
`vm-vulkan.txt` (also surface-less).

### 2.2 Memory architecture classification

| Class | Probe signal | Physics | Tuning path |
| --- | --- | --- | --- |
| `uma_shared` | Integrated/CPU device with `DEVICE_LOCAL \| HOST_VISIBLE \| HOST_COHERENT` in one heap; also llvmpipe | Single physical pool, no PCIe staging; closer to console UMA but still shared with the OS/compositor | Budget CPU+GPU jointly (one thermal/power envelope); prefer shared-buffer zero-copy; avoid separate staging rings; shared-TDP guards in all profiles |
| `discrete_rebar` | Discrete device whose device-local heap also reports `HOST_VISIBLE` | Full BAR lets host map VRAM, lower staging overhead, still separate VRAM | Allow direct host-visible VRAM uploads for streamed assets; keep explicit barriers/fences; still do not assume coherence |
| `discrete_split` | Discrete device with a small host-visible heap | PCIe transfer bottleneck; staging matters | Prefer explicit async transfer/staging ring buffers; classify asset-transfer spikes separately from compute/display jitter |

PC discrete PCIe is not console UMA: the runtime/GPU split, PCIe latency, and
copy-engine scheduling remain even under ReBAR. The closest practical tuning is
`discrete_rebar` + async transfer ring; do not model it as zero-copy UMA.

### 2.3 GPU drivers

| Driver | Detection | Read-only / runtime controls | Version-gating rule |
| --- | --- | --- | --- |
| AMD open (`amdgpu` + RADV) | `/sys/class/drm/card*/device/` + `driver` symlink; `VkPhysicalDeviceDriverProperties` (`driverID` Mesa/RADV); sysfs `power_dpm_force_performance_level`, `pp_power_profile_mode`, `gpu_busy_percent`, `mem_busy_percent`, `gpu_metrics`, `pp_dpm_*`; module `parameters/rebar`, `parameters/ppfeaturemask` (0444 read) | See `amd-runtime.md`; `ppfeaturemask` is boot-time only | Parse Mesa `driverInfo` / `30.0.0-mesa`-style version; never apply `RADV_PERFTEST`/`RADV_DEBUG` without an explicit version gate. `RADV_DEBUG` is diagnostic only. |
| NVIDIA | `libnvidia-ml.so.1` dynamic load (or `nvidia-smi`), `/sys/module/nvidia_drm/parameters/{modeset,fbdev,vblank,color_pipeline}`, PCI vendor `0x10de`, `driverID` | NVML power limit/constraints, persistence, P-state, clocks, throttle reasons, temp; `nvidia_drm` params read-only | Closed userspace; do not infer capabilities from kernel version. `nvidia-powerd` behavior `UNVERIFIED`. Hybrid PRIME: `VK_LAYER_NV_optimus` present; per-app offload env (`__NV_PRIME_RENDER_OFFLOAD`, `__VK_LAYER_NV_optimus`) is a launch-time tier-3 item (probe presence, do not assume). |
| Intel (future slot) | `i915`/`xe` sysfs + ANV `driverID`; integrated/`uma_shared` | No verified knobs in this workspace | `UNVERIFIED (missing ref: Intel kernel/ANV reference)`. Add detection fields only; no tuning actions until verified. |

### 2.4 CPU drivers & kernel interfaces (read-only audit + existence checks)

| Interface | Current probe | Add (existence-checked, fail-closed) |
| --- | --- | --- |
| Scaling driver | `scaling_driver` on `policy0` only | Enumerate all `cpufreq/policy*`; `amd_pstate`/`intel_pstate` active/guided/passive; EPP `energy_performance_preference` + `energy_performance_available_preferences` |
| Governor/boost | `scaling_available_governors`, `scaling_governor`, `cpu/boost`, `intel_pstate/no_turbo` | per-policy boost; `intel_pstate/status` |
| Idle / PM QoS | none | `cpuidle/state*/{name,latency,disable,usage}`; `/dev/cpu_dma_latency` (open, write u32 ns, close) |
| Topology | cores/threads/llc/numa | P/E core types (`core_type`), dual-CCD/L3 domains, SMT sibling map already present; validate against `vm-discover.json` |
| `sched_ext` | none (unit installs `scx_loader`) | D-Bus `org.scx.Loader` availability probe + current scheduler/mode; `scx_loader/config.toml` presets (`scx_lavd`, `scx_bpfland`, `scx_rusty`) |
| THP / hugepages | `transparent_hugepage/enabled` | `defrag`, `shmem_enabled`, `/proc/meminfo` `HugePages_*`; targeted `MADV_HUGEPAGE` at runtime (not a sysfs knob) |
| VM | `swappiness`, `dirty_*`, `numa_balancing` | `vm.compaction_proactiveness`, `vm.max_map_count`, `vm.page-cluster` (only meaningful with zram) |
| Block I/O | `Disk::{Nvme,Sata}`, queue scheduler | scheduler `none` for NVMe vs `bfq`/`mq-deadline`; `nr_requests`; read-only rotation hint |
| IRQ | none (`irq_policy: "preserve"`) | read-only `/proc/interrupts` + per-IRQ affinity; write only at launch-time or Tier 2 with WAL |
| Host conflicts | none | detect `power-profiles-daemon`/`tuned-ppd` units and D-Bus names; treat as contested |

Host ownership conflicts (`power-profiles-daemon`, `tuned-ppd`, desktop power
sliders, `nvidia-powerd`) are **not** handled by the current WAL ownership model,
which only compares sysfs readback (`ForeignModified`). A daemon that rewrites
EPP/governor after `aot_tune apply` will be detected only on the next switch, not
prevented.

---

## 3. TensorRT-Style AOT Tactic Compiler & `battery`/`balanced`/`performance` Matrix

### 3.1 Pipeline

```
discover(h_hw, caps)
  -> load_guest_manifest(guest, title_override?)
  -> enumerate_legal_tactics(power_mode, caps, memory_class, thermal_envelope)
  -> select_tactic(constraints, calibrated_cost_model)
  -> serialize_engine_plan(.json + .fastplan, keyed by composite hash)
  -> zero_overhead_load_at_launch (PreparedSwitch / fastplan)
  -> auto_invalidate_on_h_hw_or_bootc_change
```

Key correction to the TensorRT analogy: TensorRT enumerates kernels and measures
them on the target. NikaOS must **not** run a runtime search on every launch.
Tactics are enumerated statically from capability/version tables and selected
from a calibrated cost model; the measured search belongs to offline
calibration/CI, not the hot path.

### 3.2 Composite cache key and bloat control

Proposed key:
`(tuner_schema_ver, power_mode, guest_arch, guest_profile_ver, optional_title_hash, h_hw_cpu_gpu_mem_hash, driver_info, pipelineCacheUUID, display_mode)`.

| Key dimension | Cardinality today | Recommendation |
| --- | --- | --- |
| `tuner_schema_ver`, `power_mode`, `guest_arch`, `guest_profile_ver` | 3 modes × ~9 guests | Factor into **per-guest baseline plan** + **per-power-mode delta** |
| `title_hash` | unbounded | Optional override only; never emit a title plan unless a trait override exists |
| `h_hw_*`, `driver_info`, `pipelineCacheUUID` | per machine/driver update | Single machine key; store once |
| `display_mode` | refresh/VRR/scale | Emit as a small runtime table, not a full plan copy |

Flat keying multiplies every combination; emit a **factored** plan
(`baseline + mode delta + display table`) and materialize a flat `.fastplan`
only for the active tuple. `.fastplan` already caps at 1 MiB and `PreparedSwitch`
decodes it in-memory, so factored plans reduce disk and rebuild work, not decode
cost.

### 3.3 Concrete behaviour by power mode

| Subsystem | `battery` | `balanced` | `performance` |
| --- | --- | --- | --- |
| CPU governor / EPP | `powersave`/`schedutil`, EPP `power`/`balance_power`; boost off | `schedutil`/`powersave`, EPP `balance_performance`/`default`; boost on unless calibration `conserve_boost` | `performance`, EPP `performance` (Intel pstate: governor `performance` only) |
| `cpuidle` / `cpu_dma_latency` | default, no writes | default; short PM-QoS window only if calibrated | low safe `cpu_dma_latency` during active session, restored on exit |
| `scx_loader` | `PowerSave` (mode 2) / `scx_lavd --powersave` | `Auto` (mode 0) / `scx_lavd --autopilot` or `scx_bpfland` | `Gaming`/`LowLatency` (mode 1/3), `scx_lavd --performance` |
| Affinity | efficiency LLC domain; no P-core force | all-core or calibrated best domain; P-core pinning only when `smt_contention` | dedicated P-core / best LLC domain |
| THP / memory | `madvise` (never `always`) | `madvise`; `always` only when not `low_bandwidth`/`prefer_local_numa` (already in `profile.rs`) | `madvise` for `nika-interactive`; `always` otherwise |
| VM sysctls | swappiness 80, dirty 12/8 | 60, 12/5 | 20, 20/8; compaction proactiveness 0 |
| GPU (AMD) | `auto`/`low`, GFXOFF on | default heuristics | higher forced level only on AC + thermal headroom |
| GPU (NVIDIA) | default limit, no persistence force | default limit, persistence unchanged | sustained limit within constraints, never above max; read throttle reasons |
| PRIME | iGPU unless guest needs dGPU | dGPU on demand | dGPU preferred on hybrid laptops |
| Shader prewarm | deferred to AC+idle | AC or idle | allowed at pre-launch |
| `nika_pace` spin | pure `TIMER_ABSTIME` or ≤50–100 µs window | moderate calibrated window | full calibrated window (~0.5–1 ms class) |
| Queue depth / low-latency | default depth, no low-latency ext | depth cap, low-latency on when surface supports | tight depth + `VK_NV_low_latency2` / `VK_AMD_anti_lag` passthrough |
| Frame cap / upscale / interpolation | power-saving cap, optional disabled by default | console-like cap, upscale optional | max 99.99% stability, upscale/CRT allowed, interpolation opt-in Phase 2 |

### 3.4 Mode switching (zero background polling)

- Explicit override: `--power-mode battery|balanced|performance`.
- `auto`: resolve once at launch from AC/battery state (sysfs power supply) or
  subscribe to UPower/udev events; no timer loop. `aot_tune serve` already exits
  on EOF and holds no poll loop, which is the right shape.
- Switching is event-driven: one `switch_prepared` per mode transition; the WAL
  records intent/completion; unchanged switch appends zero records (existing
  behaviour).

### 3.5 Fallback hierarchy

1. Exact verified tactic: every target present + capability `Supported` + calibration matches `h_hw`.
2. Family-generalized tactic: same `guest_arch`/driver family, no title override; drop targets whose capability is `SupportedLimited`/`Unknown`.
3. Safe baseline: no writes; launch-time env only; document `skipped: Absent/CapabilityMismatch`.

This mirrors `compile_snapshot`'s `CompileSkip` behaviour; extend `Skip` with
`PolicyBlocked` (host-daemon contested) rather than overloading `Contested`.

---

## 4. Console-Generation Fusion (`ps1` Concrete + Real `D:\MyWorks\Nika` Audit → `psp`/`ps2`/PS3–5 & Xbox)

### 4.0 Real PS1 transfer & call-boundary audit (grounded in `D:\MyWorks\Nika`)

| Boundary | Real code | Behaviour / hazard |
| --- | --- | --- |
| Guest CPU stepping | `Ps1BootSession::step_slices`, `step_slices_with_audio`, `step_frame` (`src/ps1/runtime/ps1_boot_harness.cpp`); `run_cpu_s1b_machine_inplace` (`src/ps1/relink/cpu_s1b_runtime.cpp`) | **Single-threaded** synchronous slices inside one guest thread. There is no per-subsystem thread pool. VBlank is derived from step counts (`clocked_vblank` computes `frame_steps` from `kSystemClockHz` and the region frame rate). |
| Indirect jump / overlay | `NikaPs1S1bIndirectSiteAbi`, `OverlaySlot/Candidate` (`ps1_s1b_abi.h`); `runtime_harness.cpp` Pass A/B, atomic overlay publish (`cpu_s1b_runtime.cpp` ~1505); `analysis/indirect_recovery.cpp` | Overlay activation and dynamic-code invalidation happen inline during a slice; a large overlay install can overrun one frame budget. |
| BIOS / syscall / GTE / MMIO | `bios_services.cpp` (A0/B0/C0, `kThreadTableGlobal 0x80000110`, `GuestThreadTable`), `ps1_s1b_runtime.cpp` (`SVC_BIOS_VECTOR`, `syscall_fn`, `mmio_read/write_fn`, `cop2_fn`), `gte_cop2.cpp` | Callbacks are synchronous from the guest slice; `bios_services` also implements guest *cooperative* threads (thread table), not host threads. |
| GPU GP0/GP1 + DMA2 | `gpu_vram.cpp` (`write_gp0`, GP0 FIFO, `exec_*`, `rasterize_triangle/line`, `on_vblank`), `cdrom_dma_mmio.cpp` | **Software rasterizer** into a 1024×512 16-bit VRAM; no Vulkan, no shaders, no pipeline cache. Draw cost is CPU time inside the guest slice. DMA/IRQ advance synchronously. |
| MDEC | `mdec.cpp` (`kMaxMacroblocks`, macroblock counters in diagnostics) | Synchronous decode inside slices; FMV density is a real spike source. |
| CD-ROM / disc I/O | `disc_image.cpp`, `cdrom_dma_mmio.cpp` (`advance_cd_cycles`, `sector`/CDDA paths) | Host file I/O is driven inline; sector bursts can stall a slice. There is no `cd_io` thread today. |
| SPU / audio | `spu.cpp` (registers, IRQ9), `step_frame` → `mix_audio` → `IPs1AudioSink::submit_audio_pcm16` (`ps1_host_io.hpp`), host `Ps1AudioOutput` (`ps1_host_audio.hpp`, `ps1_host_audio.cpp`) | Mixing is synchronous per frame; host playback is a **separate `std::jthread`** with mutex + condvar, 441-frame period (`kPs1AudioOutputPeriodFrames = 441`), FIFO + rate matching, PulseAudio `pa_simple_write` or ALSA `snd_pcm_writei` (2 ms sleep on `-EAGAIN`). |
| Presentation | `ps1_player_main.cpp` `live_pacing` branch; `ps1_host_linux.cpp` (`present_frame` → per-pixel RGBA8888→BGRX + `XPutImage` + `XFlush`), `ps1_host_win32.cpp` (GDI `StretchDIBits`) | Two host threads: guest `std::jthread` and presenter. Both call `wait_for_frame` (700 µs spin tail, 3 ms poll via `sleep_until`). `Ps1FrameClock` (`ps1_frame_pacing.hpp`) is an exact rational accumulator with a 100 ms debt clamp (`advance_guest_after`) and missed-deadline skipping (`advance_past`). |
| Standalone native output | `ps1_native_launch.cpp` `try_launch_native_ps1` → `Games_Rebuilt/<name>/game{,}.exe` + `.build` receipt; `ps1_s1b_runner_main.cpp` | The standalone executable is an **AOT state-in/state-out runner** (`s1b_in.bin`/`s1b_out.bin`), not a windowed player; it has no present/audio/pacing. `build_key` already hashes guest, player, toolchain versions, and PS1 runtime sources. |
| Existing NikaOS hooks | none | No `aot_tune`, `nika_pace`, `memfd`, or `shm` references exist in `src/`. The only existing low-latency/extension work is `src/host/vulkan/presenter.cpp` (`vkWaitForPresent2KHR`/`vkWaitForPresentKHR`, `VkSwapchainPresentFenceInfoKHR`, FIFO/MAILBOX/IMMEDIATE) used by `nika_host_runner` (`NIKA_RUN_PS2`), not by PS1. |

Jitter hazards, ranked by expected tail impact on the current PS1 path:
1. **Software rasterizer + MDEC + `mix_audio` inside the guest slice** — frame work is CPU-bound and spiky; shared-TDP laptop throttling hits this directly.
2. **Two independent pacing loops** (guest `wait_for_frame` and present `wait_for_frame`) with 3 ms poll granularity — double limiting and wake skew are likely.
3. **Synchronous disc I/O** inside a slice — no isolation or burst flag exists yet.
4. **Per-pixel X11/GDI blit on the presenter thread** — scales with window size, not guest cost.
5. **Audio device write blocking / ALSA `-EAGAIN` 2 ms sleep** — audio underruns vs guest stall coupling.
6. **No Vulkan present path for PS1**, so a Vulkan implicit layer cannot intercept PS1 presentation.

### 4.1 Concrete `ps1` fusion surfaces

1. **AOT manifest (`recomp-profile.json`)**: exported once at recompilation time. Traits grounded in real code: R3000A native code profile, GTE command density (`cop2_ops`), GP0 command count, primitive count, MDEC macroblocks, CDDA sectors, `dynamic_code_lifts`/`invalidation`, indirect-site count, region NTSC (`60000/1001`) vs PAL (`50/1`), `vblank_ticks`. Architecture-wide `ps1` defaults generalize across titles; per-title overrides keyed by disc/build hash are optional.
2. **Host-matched relink**: feed `-march`/`-mtune`/cache-line alignment from `h_hw` into the local LLVM AOT relink (`llvm_aot_s1b.cpp` / `ps1_native_launch.cpp`), and add those flags to `build_key` so the receipt invalidates correctly. Use targeted `MADV_HUGEPAGE` on the 2 MiB RAM window and hot linked `.text` (see §9 for why not `THP=always`).
3. **Per-thread-role affinity**: today's actual roles are `r3000a_main` (guest `std::jthread`), `spu_audio` (`Ps1AudioOutput` worker), and the host presenter thread. There is **no `cd_io` thread**; disc I/O is inline. Pin the guest thread to a P-core/LLC domain, keep the audio worker un-migrated and at normal priority (rtkit/`SCHED_FIFO` is not used today), and leave presenter on the window/display core. Do not claim four role pins until the runtime has four threads.
4. **Lock-free shared-memory bridge**: single-cache-line `memfd`/shm ABI with a seqlock/versioned header carrying rational cadence (`60000/1001` or `50/1`) and phase-hint flags (`cd_rom_burst`, `mdec_fmv`, `overlay_or_bios_transfer`, `spu_underrun_risk`, `gpu_display_list_flush`). Because the current PS1 runtime is single-threaded and has no such hooks, the bridge is a **new runtime ABI** (versioned header + opt-in env) and must be optional; the standalone `s1b_runner` has no present loop to consume it.
5. **Core PS1 GPU pipeline cache**: **currently not applicable** — PS1 GPU is a CPU rasterizer (`gpu_vram.cpp`), so there is no Vulkan pipeline set to pre-warm. Revisit only if/when a Vulkan PS1 presenter exists; `host/vulkan/presenter.cpp` is the pattern to reuse.

### 4.2 Generation progression (from workspace evidence)

| Guest | Evidence in workspace | Fusion traits (no speculative weights) |
| --- | --- | --- |
| `ps1` | `src/ps1/**`, `specs/ps1/**` | Single guest thread + audio worker + presenter; synchronous slices; rasterizer; exact rational 59.94/50 cadence; 2 MiB RAM (+ 8 MiB mirror mode). |
| `psp` | `src/psp/allegrex/**`, `src/psp/hle/startup_*`, `specs/psp/**` | Allegrex MIPS32 + VFPU; HLE startup (`startup_partition_memory`, `startup_thread_create`, `startup_nid_metadata`); thread/NID dispatch boundaries; 32/64 MB RAM hugepage layout; fixed cadence; `battery` sweet spot. |
| `ps2` | `src/ps2/**` (EE/VU/GS/DMAC/VIF/GIF/IOP/SIF, `host/runner/ps2_session.cpp`), `specs/ps2/**` | EE + VU sync, 32 MB RAM, GS fillrate, DMA/VIF/GIF burst flags, IOP/FILEIO/CDVD, larger shader sets; **Vulkan presenter already exists** (`src/host/vulkan/presenter.cpp` behind `NIKA_ENABLE_PS2`). |
| `ps3` | `src/ps3/**` ingest only + stub channel/decode headers, `specs/ps3/**` | Ingestion/specs only today; future PPU/SPU mailbox/DMA burst scheduling, 256+256 MB staging, RSX shader cache. Mark as schema-only until runtime exists. |
| `ps4` / `ps5` | No runtime code in workspace | Reserved schema slots only: x86-64/GCN→RDNA heritage, `uma_shared` vs `discrete_*` divergence, large pipeline caches, async compute/storage. |
| `xbox`, `xbox360`, `xbox-one`, `xbox-series`, `pc-native`, `proton` | No code in workspace | Reserved enum/schema values only; same versioned tactic-compiler contract. |

---

## 5. Console-Like Experience & Shader Precompilation Audit

### 5.1 Gamescope session flags (verified in `thirdparty/gamescope` `7b1e43e`)

| Flag | Verified meaning (`src/main.cpp`) |
| --- | --- |
| `-r`, `--nested-refresh` | Game refresh rate in Hz (`ConvertHztomHz`) |
| `--framerate-limit` | "Set a simple framerate limit. Used as a divisor of the refresh rate, rounds down eg 60 / 59 -> 60fps, 60 / 25 -> 30fps. Default: 0, disabled." (`src/steamcompmgr.cpp` implements as refresh-cycle override when no FPS limit override) |
| `--adaptive-sync` | Enable adaptive sync if available |
| `--immediate-flips` | Enable immediate flips, may result in tearing |
| `--rt` | Use realtime scheduling; main warns if `CAP_SYS_NICE` is missing |
| `--force-composition` (`-c`) | Disable direct scan-out |
| `-S`/`--steam` | Steam integration |
| `-F`/`--fullscreen`, `-b`/`--borderless` | Window mode |
| `--expose-wayland`, `--backend` | Wayland exposure / backend selection |

Gamescope ships an implicit Vulkan layer `VK_LAYER_FROG_gamescope_wsi_<arch>`
(`ENABLE_GAMESCOPE_WSI` / `DISABLE_GAMESCOPE_WSI`) with
`GAMESCOPE_WSI_MIN_IMAGE_COUNT`, `GAMESCOPE_WSI_ENSURE_MIN_IMAGE_COUNT`,
`GAMESCOPE_WSI_FORCE_BYPASS`, `GAMESCOPE_WSI_FRAME_LIMITER_AWARE`, and forces
`VK_EXT_swapchain_maintenance1` in its path. `--framerate-limit` is a **divisor
of refresh**, not an arbitrary Hz limiter, and must not be combined with
`nika_pace` limiting.

Design: `aot_tuner launch-profile` / `serve` returns the gamescope argv and
env bundle; no runtime polling. Nested/VM fallback: `vm-vulkan.txt` has
Gamescope WSI + low_latency_layer loaded but no surface/display info, so the
profile must degrade to no-Gamescope/headless flags.

### 5.2 Shader precompilation

Why raw GPU ISA is non-portable: `VkPhysicalDeviceProperties.pipelineCacheUUID`,
`driverVersion`, `vendorID`/`deviceID`, `driverID`, and `driverInfo` participate
in cache identity; RADV even embeds the GPU id in `radv_device_get_cache_uuid`
(`thirdparty/mesa/src/amd/vulkan/radv_physical_device.c`) and uses it as the
`disk_cache_create` driver id. A driver or `bootc` upgrade changes the key.

| Tier | Mechanism | Use |
| --- | --- | --- |
| A (portable cross-driver) | Fossilize: `VK_LAYER_fossilize` capture (`FOSSILIZE_DUMP_PATH`, `FOSSILIZE_DUMP_SIGSEGV`, `FOSSILIZE_DUMP_SYNC`) → `.foz` DB; `fossilize-replay` replays SPIR-V/pipeline `CreateInfo` on the target driver; `FOSSILIZE_REPLAY_WRAPPER`, `FOSSILIZE_DISABLE_RATE_LIMITER` exist in `cli/fossilize_replay.cpp` | Large/unknown pipeline sets (PS2+, PS3+, Xbox, PC/Proton) where exact blobs cannot be shipped. Replay on AC/idle/pre-launch per power mode. Signed SHA-256 manifest + incremental buckets (existing CLI: `fossilize_feature_filter`, `fossilize_merge_db`, `fossilize_prune`, `fossilize_rehash`). |
| B (exact-match blobs) | `VK_KHR_pipeline_binary` (`VK_PIPELINE_CREATE_2_CAPTURE_DATA_BIT_KHR`, `vkGetPipelineKeyKHR`, `vkGetPipelineBinaryDataKHR`) keyed by `(app_id, app_build, device_id, driver_version, pipelineCacheUUID)`; or Mesa RO+RW overlay: `MESA_DISK_CACHE_SINGLE_FILE=1` + `MESA_DISK_CACHE_READ_ONLY_FOZ_DBS` (max 8), or `MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ=1` when single-file is unset | Precompiled by exact driver/device. Note `MESA_SHADER_CACHE_MAX_SIZE` is ignored with `MESA_DISK_CACHE_SINGLE_FILE`; if a size cap is required use `MESA_DISK_CACHE_DATABASE=1` or the RW overlay mode. |

Mesa env pitfalls verified in `thirdparty/mesa/src/util/disk_cache.c`:
- Default cache is multi-file, default max 1 GB.
- `MESA_DISK_CACHE_SINGLE_FILE` and `MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ` are
  mutually exclusive selectors; the overlay is only created when single-file is
  not selected.
- `MESA_DISK_CACHE_READ_ONLY_FOZ_DBS` is under single-file mode and relative to
  the cache directory, max 8 entries.

NVIDIA shader cache env vars (`__GL_SHADER_DISK_CACHE_SIZE`,
`__GL_SHADER_DISK_CACHE_PATH`, `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP`):
`UNVERIFIED (missing ref: not in workspace)`. Discovery must probe, and any
per-app isolation must be validated against the live driver before enabling.

Runtime cache-miss mitigation: detect `VK_EXT_graphics_pipeline_library` and
enable fast linking (`graphicsPipelineLibraryFastLinking`); this matters for
PS2+/PS3+/PC. For PS1/PSP the core shader set is tiny or absent (PS1 has no
shaders at all), so Tier A/B is overkill for PS1 today and should be limited to
PS2+ until a PS1 Vulkan presenter exists.

Lifecycle: hit-rate measurement (`MESA_SHADER_CACHE_SHOW_STATS=1` prints
hit/miss; `disk_cache_destroy` logs `disk shader cache: hits/misses`),
compile-stall duration tracking, disk quota/eviction, corrupt-cache recovery
(UUID mismatch → discard RO DB, keep RW), automatic re-warm when `h_hw` or
`pipelineCacheUUID` changes after `bootc upgrade`. Prefer a `aot_tuner shader`
subcommand over a standalone binary to reuse the WAL/capability model, but keep
the replay helper process separate (Fossilize replay needs a Vulkan device and
must not run inside the privileged planner).

---

## 6. Three-Tier Tuning Schema (Zero Background Polling)

| Tier | Application | Contents | Verified knobs |
| --- | --- | --- | --- |
| Tier 1 — boot-time recommendation | kargs / `modprobe.d`, never written at runtime | `nvidia_drm` flags (`modeset`, `fbdev`, `vblank`, `color_pipeline`), AMD `ppfeaturemask`, ReBAR status, optional opt-in `split_lock_mitigate=0` (explicit security trade-off; `UNVERIFIED` locally), IOMMU/ASPM | `nvidia_drm` params are `0444`; `ppfeaturemask` is boot/module-time; `rebar` is `-1/0/1` |
| Tier 2 — system-live, WAL-backed, root (`aot_tuner apply`) | existing `apply`/`switch-profile` path | `scx_loader` scheduler/mode, governor/EPP/boost, affinity via pre-existing cgroup, THP, `vm.compaction_proactiveness=0`, `vm.max_map_count`, `vm.page-cluster=0` (zram only), per-device scheduler (`none` NVMe vs `bfq`/`mq-deadline` SATA), AMD/NVIDIA GPU power profile (where permitted) | `kernel.rs` `Target`; `pp_power_profile_mode` requires `manual` first; NVML setters may return no-permission |
| Tier 3 — launch-time env/exec bundle (`aot_tuner launch-profile` / `serve`) | JSON/env consumed by launcher | Vulkan ICD/loader selection, PRIME offload env, affinity/role map, shader cache/overlay env, Gamescope argv, `guest` profile, `power_mode`, `nika_pace` config + `memfd`/shm path | extends current `LauncherProfile` (which today has only cpus, latency flag, NUMA hint, THP, IRQ policy) |

Upgrade `LauncherProfile` schema from `1` to `2` additively; keep old fields so
existing consumers do not break.

---

## 7. `nika_pace` Vulkan Implicit Layer Blueprint

### 7.1 Scope reality check

A Vulkan implicit layer intercepts only Vulkan `vkQueuePresentKHR`. In this
workspace:
- PS1 player **does not use Vulkan** (X11 `XPutImage` / Win32 GDI).
- PS1 standalone runner has no presentation at all.
- PS2/host runner uses `src/host/vulkan/presenter.cpp` (Vulkan).

So `nika_pace` is immediately useful for PS2+/host Vulkan workloads. PS1 only
benefits after either (a) the PS1 host switches to a Vulkan presenter, or
(b) `nika_pace` also exposes a non-Vulkan pacing API used by `ps1_player_main`.
Do not claim PS1 zero-jitter via a Vulkan layer alone.

### 7.2 Hybrid precision frame limiter (power-mode aware)

- Intercept `vkQueuePresentKHR`; maintain an exact rational accumulator
  (`numerator/denominator`) like `Ps1FrameClock` for `60000/1001`, `30000/1001`,
  `50/1`, `60/1` (drift-free; no floating-point period accumulation).
- Sleep `clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, target - spin_window)`
  then spin with `pause`/`_mm_pause` until target. Scale `spin_window` per
  power mode (`battery` 0–100 µs, `balanced` ~250–500 µs, `performance`
  ~700 µs–1 ms, calibrated).
- Clamp frame debt like `Ps1FrameClock::advance_guest_after` (100 ms) and skip
  missed deadlines (`advance_past`) instead of catch-up bursts.
- VRR ceiling margin: when `--adaptive-sync` is active, cap just below refresh
  ceiling; never combine with Gamescope `--framerate-limit` (divisor-based) or
  the runtime's own limiter — detect via env/known config and stand down.
- No present-mode forcing: respect the app's chosen FIFO/MAILBOX/IMMEDIATE
  unless the profile explicitly sets it.

### 7.3 Latent async / low-latency pacing

- Frame-start pacing: query `VK_KHR_present_id2`/`wait2` surface/feature support
  (per `vulkan-extensions.md`), use `vkWaitForPresent2KHR` with the same
  fallback order already implemented in `src/host/vulkan/presenter.cpp`
  (`present_wait2` → `present_wait` → `VK_EXT_swapchain_maintenance1` fence →
  image-acquire fence).
- Queue depth: cap in-flight present count to 1–2 (swapchain `minImageCount`
  already starts at `max(2, caps.minImageCount)`). Reduces CPU-ahead bloat.
- Low-latency passthrough: detect `VK_NV_low_latency2` (`lowLatencyMode`) or
  `VK_AMD_anti_lag` (`VK_ANTI_LAG_MODE_ON_AMD`); when active, **do not also
  sleep in `vkQueuePresentKHR`** — yield to the driver/layer (the
  `low_latency_layer` present-delay path and this limiter would otherwise stack).
  When the app has not enabled low-latency, the layer may set it only for the
  `performance` profile and only if the driver exposes the extension natively
  (not via a third-party emulation layer, to avoid double-emulation).
- Async compute/transfer queues: do not delay submissions; only present is
  paced. Record queue timestamps for diagnostics.

### 7.4 Phase 2 — isolated compute-shader frame interpolation (opt-in)

Driver-agnostic final-color full-screen pass: hierarchical block-matching
pyramid + 2× intermediate synthesis. Explicit trade-offs: ~0.5–1 frame added
latency, HUD/UI ghosting, scene-cut/FMV artifacts (gate with a confidence
threshold and runtime phase hints such as `mdec_fmv`/`cd_rom_burst`), extra
power cost (off in `battery` by default). Phase 1 reserves: a layer config
channel, a `memfd` phase-hint read, and a pipeline slot; no interpolation code
in the base pacing path.

### 7.5 99.99% tail-stability boundary

| Controllable in `nika_pace`/`aot_tuner` | Residual (out of layer) |
| --- | --- |
| OS timer overshoot (spin + `TIMER_ABSTIME`) | CPU/GPU budget misses (software rasterizer, MDEC, heavy scenes) |
| CPU-ahead queue bloat (depth cap, present-wait) | Uncached runtime shaders (tier A/B should remove most) |
| Cached shader hitches (pre-warm + invalidation) | Firmware/SMI/thermal spikes, host daemon interference |
| TLB/compaction stalls (hugepages, compaction off) | Asset/disc I/O latency beyond the runtime's ring buffer |
| Double limiting (detect Gamescope/runtime/anti-lag) | Audio device/driver glitches |
| Shared-TDP throttling (single envelope budget) | Virtualization (VM/vfio) jitter |

---

## 8. Proposed Directory Layout & Image Integration

```
nika-os/
  aot_tuner/                     # renamed from aot_tune
    Cargo.toml, Cargo.lock
    src/{main,lib}.rs            # CLI; keep #![forbid(unsafe_code)]
    src/hw/                      # fingerprint schema v2, vulkan/amd/nvidia probes
    src/tactic/                  # enumerate_legal_tactics, cost model, factored plans
    src/guest/                   # guest manifest loader + ABI
    src/ffi/                     # optional, #[allow(unsafe_code)] isolated (libloading)
    profiles/
      guests/ps1.json            # concrete PS1 manifest
      guests/{psp,ps2,ps3,ps4,ps5,xbox,xbox360,xbox-one,xbox-series,pc-native,proton}.json  # reserved
      power/{battery,balanced,performance}.json
    docs/                        # CLI/ABI docs
  nika-aotd/                     # consolidate or retire into aot_tuner; do not ship both
  nika_pace/                     # separate crate: cdylib .so + implicit layer JSON + non-Vulkan API
    layer/VkLayer_NIKA_pace.json.in
  profiles/                      # Tier-3 launch bundles keyed by guest/power_mode
  shader-cache/                  # Fossilize manifests/replay wrappers, quota/eviction
  docs/driver-context/           # this pack (refs/src ignored, snapshots tracked)
  system_files/usr/libexec/nika/ # aot_tuner (+ aot_tune symlink), nika_pace.so
  system_files/usr/share/vulkan/implicit_layer.d/  # nika_pace manifest
  system_files/usr/lib/systemd/system/nika-aotd.service
build_files/build.sh             # install layer, enable unit? (currently not enabled)
Containerfile                    # add Rust build stage(s) for aot_tuner + nika_pace (C/CMake)
```

Contract shared with `D:\MyWorks\Nika`:
- Versioned `guest_manifest` (schema tag + `guest_arch` + `profile_ver`).
- Versioned lock-free `nika_pace` shared-memory header (magic, version, seqlock, rational period, phase flags, flags_ack).
- Versioned `recomp-profile.json` emitted by the recompiler; `aot_tuner` never writes into `UAB v1` (per `specs/os/COMPOSITOR_AND_MODES.md` §6.2).
- `aot_tuner` plan artifacts and `launch-profile` JSON stay machine-specific and separate from portable UAB.

---

## 9. Critical Contradiction Audit, Weak Assumptions & Better Approaches

| Issue / Contradiction | Where It Occurs | Severity | Concrete Better Approach / Fix |
| --- | --- | --- | --- |
| PS1 player has **no Vulkan**; `nika_pace` as a Vulkan implicit layer cannot pace PS1 | `src/ps1/host/ps1_host_{linux,win32}.cpp` vs §7 blueprint | High | Either switch PS1 host presentation to `src/host/vulkan/presenter.cpp` (or a shared Nika presenter), or expose a non-Vulkan pacing/timing API that `ps1_player_main` calls; treat Vulkan-layer-only PS1 claims as false until then. |
| PS1 runtime is **single-threaded** with synchronous BIOS/GPU/MDEC/CD/DMA; blueprint assumes `cd_io`, `vk_present`, `r3000a_main`, `spu_audio` threads | `ps1_boot_harness.cpp`, `host/ps1_player_main.cpp` (guest jthread + presenter + audio worker only) | High | Define the role contract from the actual 3 host threads; do not pin a nonexistent `cd_io` thread. If I/O isolation is desired, add an explicit async disc reader thread in the runtime first. |
| PS1 GPU is a **CPU rasterizer**, so "pre-baked core PS1 Vulkan pipeline cache" has nothing to pre-bake | `gpu_vram.cpp` | Medium | Defer Tier A/B shader work to PS2+/PS3+/PC; for PS1 pre-warm nothing and measure rasterizer spikes instead. |
| "Two-stage relinker produces native PE/ELF standalone" but `try_launch_native_ps1` runs a headless state-in/state-out runner | `ps1_native_launch.cpp`, `ps1_s1b_runner_main.cpp` | High | Don't route `Games_Rebuilt` through `nika_pace`/Gamescope until the standalone runner has a real window/present loop; add launch hooks to the interactive player path. |
| `aot_tune` WAL ownership only checks sysfs readback; host daemons (`power-profiles-daemon`, `tuned-ppd`, `nvidia-powerd`, desktop sliders) can overwrite knobs | `runtime.rs` `ForeignModified`, `transaction.rs` ownership model | High | Add a host-ownership probe (unit/DBus presence) and a `Contested` skip before apply; add explicit policy to yield to the active power daemon in `battery`/`balanced`, and only take ownership in `performance` game sessions with recorded consent. |
| `aot_tune` `WorkloadCpus` writes to a **pre-existing** cgroup; no image unit creates `aot-tune-workload` | `kernel.rs` `WORKLOAD`, `tests/profiles.rs`; no unit/config creates it | High | Either create the cgroup slice/cpuset in a systemd unit/tmpfiles rule, or move affinity to `AllowedCPUs=`/`cpuset` on a dedicated scope created by the launcher; document the ownership. |
| `nika-aotd` and `aot_tune` both implement plan/state/tier logic; `nika-aotd` is not built, uses mock D-Bus and fixture-only hardware | `nika-aotd/README.md`, `scx_dbus.rs`, `hardware.rs`, `Containerfile` | High | Pick one owner. Recommended: `aot_tuner` owns capability/WAL/apply; port the useful `nika-aot-core` domain ideas (roofline, tactic search, graph conflict checks) as modules, retire the second daemon binary/state dir, or explicitly mark `nika-aotd` experimental and exclude it from product scope. |
| `aot_tune` has `#![forbid(unsafe_code)]` in both `lib.rs` and `main.rs`; in-process `dlopen` (Vulkan/NVML) needs `unsafe` | `aot_tune/src/main.rs`, `lib.rs` | Medium | Keep `forbid` on the planner; put FFI in an isolated module/crate with scoped `#[allow(unsafe_code)]`, or start with subprocess adapters (`vulkaninfo`, `nvidia-smi`) and sysfs parsing. |
| Spin-wait in `nika_pace` vs `battery` power draw / laptop thermals; and `cpu_dma_latency=0` blocks C-states and can cut boost headroom | §3/§7 vs `amd-runtime.md`/`nvml.h` | High | Scale spin window and `cpu_dma_latency` per power mode; in `battery` use pure `TIMER_ABSTIME` (0 spin), and never pin `cpu_dma_latency=0`; validate FPS-per-watt against the `performance` gain. |
| Frame-cap "idle-clock slump": capping FPS lets CPU/GPU drop P-state/C-state; next spike ramps late and wrecks 1%/0.1% lows | §3/§5/§7 | High | Keep a small floor via short minimum-interval / `perf_determinism`-style clocks only in `performance`, use `schedutil` + EPP `balance_performance` in `balanced`, and calibrate ramp latency as a metric in holdout tests. Avoid static max-clock lock (thermal cost). |
| `THP=always` causes compaction stalls and RAM bloat on large hosts; targeted hugepages are safer for the 2 MiB PS1 RAM and 32 MiB PSP/PS2 RAM | `profile.rs` (`Thp` choices), `capability.rs` | Medium | Prefer global `madvise` + per-region `MADV_HUGEPAGE`; set `vm.compaction_proactiveness=0` in Tier 2; keep `always` only as an explicit calibrated option. |
| `gamescope --framerate-limit` is a **refresh divisor**, `nika_pace` is an arbitrary-period limiter; running both double-limits and rounding differs | `thirdparty/gamescope/src/main.cpp` comment vs §5/§7 | High | `aot_tuner` must choose exactly one limiter per session and record it in the plan; detect Gamescope's limit flag and disable `nika_pace` limiting (keep latency markers only). |
| `VK_NV_low_latency2` / `VK_AMD_anti_lag` + external `vkQueuePresentKHR` sleepers + `present_wait(2)` can stack delays | `thirdparty/low_latency_layer` (`delay_controller`, `swapchain_monitor`), `vulkan-extensions.md` | High | Mutual exclusion: when `lowLatencyMode`/anti-lag is active, the limiter yields sleep control; separately gate on `present_wait2` support before using frame-start wait; expose a debug trace of who slept. |
| TensorRT-style composite key `power_mode × guest × title × driver × pipelineCacheUUID × display_mode` can explode disk/rebuild work | §3.2 | Medium | Use factored plans (one baseline per `h_hw`/guest, small deltas per mode, display table at runtime); cap title overrides; invalidate only affected factor on change. |
| `VK_KHR_pipeline_binary` + Fossilize complexity for PS1/PSP tiny core shaders (PS1: none) | §5.2 | Medium | Restrict Tier A/B to PS2+/PS3+/Xbox/PC; use plain Mesa cache env for PSP/PS2 early; add pipeline-binary capture only when GPL/PSO stalls are measured. |
| `memfd`/shm ABI safety across Flatpak/container/sandbox and `bootc` upgrades | §4/§7 | Medium | Put the shm file in `$XDG_RUNTIME_DIR` (or `/run/user/<uid>`), pass an fd (not a path) where possible, version + checksum the header, reject unknown flags, and make the runtime fall back cleanly when the fd is absent (PS1 has no consumer today). |
| WAL schema evolution across `bootc upgrade` and crash recovery | `runtime.rs` (`MAX_JOURNAL_BYTES`), commit `54d89d7` | Medium | Add explicit WAL version + migration/read-only mode for old records; keep `runtime.wal` path (`/var/lib/aot-tune`) stable; test replay of the previous schema in CI. |
| `Software.distribution` cannot represent Bazzite/Fedora; `gpu_drivers` catalog-ID model not fed by real probe | `fingerprint.rs` | Medium | Bump fingerprint schema; replace/augment `gpu_drivers` with driver identity tuple; keep `h_hw` stable for CPU/memory changes vs a separate `driver_hash` for cache invalidation. |
| `aot_tune` calibration is 600 ms micro-proxy, not tail-latency; it can bias plans without proving 1% lows | `calibration/linux.rs`, README | Medium | Add an offline frame-time/power capture mode (external harness) and use the proxy only for affinity/LLC/NUMA hints; never claim p99.9 improvement from proxy calibration alone. |
| `nvidia_drm` `vblank=0` default disables DRM vblank notifications; Gamescope/VRR path needs vblank | `nvidia-drm-os-interface.c` default `false` | Medium | Tier-1 recommendation only if the target display/session requires it; verify with Gamescope `vblankmanager` and record as a trade-off. |
| `Containerfile` builds only `aot_tune` and never runs tests; CI never builds `nika-aotd` or `nika_pace` | `Containerfile`, `.github/workflows/build.yml` | Medium | Add a CI job (no root) running `cargo test --release --locked` and `cargo clippy` for both crates, plus `just check`; add a separate layer build stage for `nika_pace`. |

### Top additions/simplifications for real tail-stability per line of code

1. **Fix the PS1 pacing path first** (one host thread pacing, exact rational clock already exists, remove the second `wait_for_frame`, move the X11 blit off the critical path or add a Vulkan presenter). This is larger than any driver tactic for actual PS1 1% lows.
2. **Mutual-exclusion state machine for limiters/low-latency** (Gamescope, runtime, `nika_pace`, driver anti-lag/Reflex) with a recorded `limiter_owner` in the plan. Prevents the most common double-limit regressions.
3. **Targeted `MADV_HUGEPAGE` + `vm.compaction_proactiveness=0` instead of `THP=always`**, plus a 2 MiB-aligned RAM/.text layout in the relink.
4. **Host-daemon contention detection + `Contested` skip** before any EPP/governor/scx write; avoid fighting `power-profiles-daemon`/`tuned-ppd`.
5. **One tactic/plan owner** (`aot_tuner`) with factored plans and zero runtime polling; retire the duplicate `nika-aotd` path or demote it to research.

---

## 10. Phased Implementation Plan & Holdout Benchmark Protocol

### 10.1 Commit sequence from `54d89d7`

| PR | Scope | Verification |
| --- | --- | --- |
| 1 | Rename `aot_tune` → `aot_tuner` (dir, Cargo, imports, `CARGO_BIN_EXE`, Containerfile, unit, README); add `/usr/libexec/nika/aot_tune` symlink; keep `/var/lib/aot-tune`, `aot-tune-workload`, old env var fallback | `cd nika-os/aot_tuner && cargo test --release --locked`; `cargo clippy --release --locked --all-targets -- -D warnings`; `just check`; image build (`Containerfile` Fedora 45 stage) |
| 2 | Fingerprint schema v2 + Vulkan/driver probe + `memory_class` + capability flags, with snapshot fixtures (`vm-discover.json`, `vm-vulkan.txt`, `rtx4080-*`) | New fixture tests in `tests/discovery.rs`; assert `vm-discover.json` → `h_hw` stable or documented bump; assert llvmpipe → `uma_shared`; assert NVIDIA snapshot → `discrete_*` + driver tuple |
| 3 | Factored tactic compiler + `power_mode` matrix + `guest` axis (`ps1` concrete, others reserved schemas) | `tests/planner.rs` per-mode selection tests; `tests/profiles.rs` schema v2/v3; `cargo test --release --locked` on Windows and WSL2 Linux |
| 4 | `recomp-profile.json` ABI + PS1 manifest loader + `launch-profile` schema 2 (env/exec bundle, no writes) | Golden JSON tests; round-trip with a fixture emitted by `D:\MyWorks\Nika`; ensure no path writes |
| 5 | Tier-2 new targets behind capability probes (`scx_loader` stub first, `vm.*`, `cpuidle`, GPU) + `Contested` policy | `tests/transaction.rs` fault injection; `tests/profiles.rs` `warm_switch_latency_sample` (ignored) and WSL2 bench script (`cargo test --release --locked --target x86_64-unknown-linux-gnu --test profiles --no-run`) |
| 6 | `nika_pace` crate: implicit layer manifest + hybrid limiter + present-wait fallback + mutual-exclusion with low-latency/Gamescope | Linux CTest/integration in WSL2 or VM with llvmpipe; unit tests for rational accumulator/debt clamp; layer negotiation test (`vkNegotiateLoaderLayerInterfaceVersion`) |
| 7 | Shader cache tooling (Fossilize manifest + replay wrapper, Mesa RO/RW env) for PS2+/host path; PS1 excluded | Replay hit/miss smoke on a Vulkan device or llvmpipe; manifest SHA-256 check; no network |
| 8 | PS1 host integration: single pacing loop + `memfd` phase hints (optional) + Vulkan presenter or non-Vulkan pacing API | PS1 player telemetry (`Ps1FrameTimingStats`: p50/p95/p99, jitter, 1%/0.1% lows) before/after; `audio` underruns = 0 |
| 9 | Consolidate/retire `nika-aotd`; CI for tests/clippy/layer build; docs | `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (if kept), `just check`, `bootc container lint` |

### 10.2 Holdout benchmark protocol (ML-style)

- **Split:** tune/calibrate tactics on one set of titles/scenes; validate on
  **held-out titles/scenes** never used for weight selection. PS1 examples
  (2D-heavy vs 3D-heavy, FMV-heavy, PAL vs NTSC) as separate strata; PS2/PSP
  when runtimes exist; VM/llvmpipe and dGPU (RTX 4080) fixtures.
- **Modes:** run every stratum under `battery`, `balanced`, `performance`.
- **Loss function (tail-risk):** primary = capped frame-time variance / 1% &
  0.1% low stability, not uncapped peak FPS. Report per stratum and aggregate
  across held-out set; reject a tactic that improves mean but worsens p99.9.
- **Metrics:** `p50/p95/p99/p99.9/p99.99` frame times, 1%/0.1% lows, spikes
  >1.25× and >1.5× target period, shader hit ratio and compile-stall duration,
  audio XRUNs (`underruns`, `device_underruns`, `device_errors`), TLB/page-fault
  rates, power draw and FPS-per-watt (`battery`/`balanced` primary), and
  input-to-present latency.
- **Comparators:** Nika runtime's built-in pacing (`Ps1FrameClock` +
  `wait_for_frame`), MangoHud, Gamescope's built-in limiter
  (`--framerate-limit`), and the no-limiter baseline.
- **Acceptance:** on held-out titles, `performance` must not regress any p99.9
  low vs baseline and must improve or match input-to-present latency;
  `balanced` must meet a frame-time stability target at equal or lower power;
  `battery` must reduce watts with no >1.5× spike increase. Any regression on a
  held-out stratum blocks the tactic from the default table.
- **Existing commands to keep green:**
  - `cd nika-os/aot_tuner && cargo test --release --locked` (Windows + WSL2 Linux)
  - `cargo test --release --locked --test profiles warm_switch_latency_sample -- --ignored --nocapture`
  - `sh tools/bench-wsl-tmpfs.sh <ELF>` after `cargo test --release --locked --target x86_64-unknown-linux-gnu --test profiles --no-run`
  - `cd nika-os/nika-aotd && cargo test --workspace` + `cargo clippy --workspace --all-targets -- -D warnings` (only if kept)
  - `just check` and image build (`Containerfile`)
