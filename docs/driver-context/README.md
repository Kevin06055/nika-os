# NikaOS Driver & Runtime Reference Pack

Grounded, read-only reference pack for NikaOS hardware/driver discovery, tactic
planning, and `nika_pace` pacing design. Every struct, enum, sysfs path, module
parameter, environment variable, and snapshot value below was copied from a
file inspected in this workspace. Anything not verified locally is marked
`UNVERIFIED (missing ref: <source>)`.

## Files in this directory

| File | Purpose |
| --- | --- |
| `README.md` | This index, source provenance, standing usage rule, UNVERIFIED list. |
| `vulkan-extensions.md` | Present-id/wait (v1/v2), GPL, pipeline-binary, NV low-latency2, AMD anti-lag, identity/memory flags, implicit-layer contract. |
| `amd-runtime.md` | `amdgpu` power/thermal sysfs, `PP_FEATURE_MASK`, module params, Mesa/RADV env vars, disk-cache identity and RO/RW overlay. |
| `nvidia-runtime.md` | NVML API subset, `nvidia_drm` module params, runtime existence paths, RTX 4080 Laptop GPU and VirtualBox VM baselines. |
| `BASELINE-AUDIT.md` | Cross-repo architecture audit, `aot_tune`/`nika-aotd` gap analysis, rename impact, generation fusion, contradictions, phased plan. |
| `snapshots/` | Captured machine snapshots (tracked). |
| `refs/` | Raw reference copies (ignored by Git, see `nika-os/.gitignore`). |
| `src/` | Reserved for extracted source slices (ignored by Git). |

## Local sources inspected (commit-pinned)

| Source | Commit / version | What was used |
| --- | --- | --- |
| `D:\MyWorks\Nika\nika-os` | `54d89d7` (baseline) | `aot_tune/`, `nika-aotd/`, `system_files/`, `build_files/build.sh`, `Containerfile`, `.github/workflows/build.yml` |
| `docs/driver-context/refs/vulkan_core.h` | Vulkan header `1.4.372` (`VK_HEADER_VERSION 372`) | Structs/enums/commands |
| `docs/driver-context/refs/vk_layer.h` | Khronos, current copy | Layer interface version negotiation, `VkNegotiateLayerInterface` |
| `docs/driver-context/refs/LoaderLayerInterface.md` | Vulkan-Loader doc | Implicit layer discovery paths, manifest fields, enable/disable filters |
| `docs/driver-context/refs/amdgpu-thermal.rst` | Linux `amdgpu` docs | Sysfs power/thermal controls list |
| `docs/driver-context/refs/amd_shared.h` | `thirdparty/linux-amdgpu` `f69035c` | `enum PP_FEATURE_MASK` |
| `docs/driver-context/refs/amdgpu_drv.c` | `thirdparty/linux-amdgpu` `f69035c` | Module parameters (`MODULE_PARM_DESC`) |
| `docs/driver-context/refs/radv.html`, `refs/mesa-envvars.html` | Mesa "latest" docs snapshot | `MESA_SHADER_CACHE_*`, `MESA_DISK_CACHE_*`, `RADV_PERFTEST` |
| `docs/driver-context/refs/nvml.h` | NVML headers (driver `621.47`, CUDA `13.5` per snapshot) | Functions, enums, throttle reasons |
| `docs/driver-context/snapshots/{rtx4080-nvidia.txt,rtx4080-vulkan.txt,vm-discover.json,vm-vulkan.txt}` | 2026-12-29 captures | Baselines |
| `thirdparty/mesa` | `3fd4d5d` | `radv_physical_device.c`, `disk_cache.c`, `disk_cache_os.c`, `fossilize_db.c` |
| `thirdparty/gamescope` | `7b1e43e` | `src/main.cpp`, `src/steamcompmgr.cpp`, `layer/VkLayer_FROG_gamescope_wsi.cpp` |
| `thirdparty/Fossilize` | `556da9f` | `README.md`, `cli/fossilize_replay.cpp`, `cli/fossilize_feature_filter.cpp` |
| `thirdparty/low_latency_layer` | `3138b14` | `low_latency_layer.json.in`, `README.md`, `src/strategies/**`, `src/delay_controller.*` |
| `thirdparty/Vulkan-Loader` | `b56f13f` | Layer negotiation/dispatch context |
| `thirdparty/open-gpu-kernel-modules` | `f691356` | `kernel-open/nvidia-drm/nvidia-drm-linux.c`, `nvidia-drm-os-interface.c` |
| `thirdparty/linux-amdgpu` | `f69035c` | `drivers/gpu/drm/amd/pm/amdgpu_pm.c` |
| `D:\MyWorks\Nika\src\ps1`, `src/host`, `src/ps2`, `src/psp`, `src/ps3` | parent repo `main` (working tree) | PS1 transfer/call/present/audio paths, Vulkan presenter, PS2 session, specs |
| `D:\MyWorks\Nika\specs\ps1`, `specs\ps2`, `specs\psp`, `specs\ps3`, `specs\os`, `specs\tuner\AOT_TUNE_SPEC.md` | parent repo | Behavioral contracts |

## Standing rule for future coding tasks

1. Only configure knobs documented here or exposed at runtime by the driver/OS.
   Do not invent sysfs paths, env vars, or extension names from memory.
2. Anything marked `UNVERIFIED` must be verified against the live kernel/systemd
   before it is written into production code; until then it is a discovery
   probe or a disabled default.
3. Raw `refs/` and `thirdparty/` files are reference-only. Nika-owned code must
   not embed or redistribute upstream driver code.
4. The PS1/PSP/PS2/PS3 runtimes in `D:\MyWorks\Nika` are the source of truth
   for guest timing. `nika-os` must never hardcode game-specific behavior.

## UNVERIFIED items carried from this pass

| Item | Status | Where it matters |
| --- | --- | --- |
| `nvidia-powerd` daemon behavior, D-Bus API, and conflict surface | `UNVERIFIED (missing ref: no nvidia-powerd source in thirdparty or nika-os)` | `nvidia-runtime.md`, `BASELINE-AUDIT.md` §2/§9 |
| `power-profiles-daemon` / `tuned-ppd` D-Bus contract and who writes EPP/governor | `UNVERIFIED (missing ref: daemon sources not in workspace)` | §2/§9 ownership conflict |
| `__GL_SHADER_DISK_CACHE_SIZE`, `__GL_SHADER_DISK_CACHE_PATH`, `__GL_SHADER_DISK_CACHE_SKIP_CLEANUP` | `UNVERIFIED (missing ref: no NVIDIA shader-cache documentation or driver source in workspace)` | §5 shader audit; discovery must probe, not assume |
| `org.scx.Loader` live D-Bus method names/arguments | `UNVERIFIED (missing ref: scx_loader source absent; only nika-aotd guarded stub + scx_loader config.toml locally)` | §1/§6 scx switching |
| `split_lock_mitigate` kernel parameter | `UNVERIFIED (missing ref: not present in local refs)` | §6 Tier 1 |
| Intel `i915`/`xe` + ANV tuning knobs | `UNVERIFIED (missing ref: no Intel kernel/ANV reference in workspace)` | §2 future slot |
| `bootc upgrade` hook semantics | `UNVERIFIED (missing ref: bootc docs not in workspace)` | §8 image integration |
