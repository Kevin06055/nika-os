# NVIDIA Runtime, NVML API & Machine Baselines

Grounded in `docs/driver-context/refs/nvml.h`,
`docs/driver-context/snapshots/rtx4080-nvidia.txt`,
`refs/snapshots/rtx4080-vulkan.txt`, `refs/snapshots/vm-discover.json`,
`refs/snapshots/vm-vulkan.txt`, and
`thirdparty/open-gpu-kernel-modules` (`f691356`).

## 1. Kernel / userspace boundary

- Open kernel modules (`thirdparty/open-gpu-kernel-modules/kernel-open/`) provide
  the `nvidia` core and `nvidia-drm` KMS driver (GEM, dma-buf, modeset). The
  userspace Vulkan/OpenGL UMD and the NVML library are closed binaries.
- `nvidia_drm` module parameters (`kernel-open/nvidia-drm/nvidia-drm-linux.c`),
  all registered read-only (`0444`) via `module_param_named`:

| Parameter | Default (`nvidia-drm-os-interface.c`) | Documented meaning |
| --- | --- | --- |
| `modeset` | `true` | Enable atomic kernel modesetting (1 = enable default, 0 = disable) |
| `fbdev` | `true` | Create a framebuffer device (1 = enable default, 0 = disable) |
| `vblank` | `false` | Enable drm vblank notification support (1 = enable, 0 = disable default) |
| `color_pipeline` | `true` | Enable DRM color pipeline support (1 = enable default, 0 = disable) |

- Runtime-existence paths:
  - `/sys/module/nvidia_drm/parameters/{modeset,fbdev,vblank,color_pipeline}` — follows directly from the `module_param_named` registrations above.
  - `/proc/driver/nvidia/suspend` is referenced in `nvidia-drm-drv.c` comments.
    `/proc/driver/nvidia/version` was **not** found in the pinned `kernel-open`
    source (the procfs provider lives outside `kernel-open` in this snapshot):
    `UNVERIFIED (missing ref: /proc/driver/nvidia/version not present in kernel-open)`.
- `nvidia-powerd` daemon, its D-Bus/control surface, and how it interacts with
  NVML power limits: `UNVERIFIED (missing ref: nvidia-powerd source not in workspace)`.
  Discovery must detect the service unit and probe via NVML, never assume it is
  absent or present.

## 2. NVML API subset (`refs/nvml.h`, driver `621.47` / CUDA `13.5` per snapshot)

Load dynamically (`dlopen("libnvidia-ml.so.1")`) with `dlsym`; do not link it at
build time (keeps offline/CI builds and VM runs free of NVIDIA dependencies).

| Symbol | Signature / value |
| --- | --- |
| `nvmlInit_v2` | `nvmlReturn_t nvmlInit_v2(void)` |
| `nvmlShutdown` | `nvmlReturn_t nvmlShutdown(void)` |
| `nvmlSystemGetDriverVersion` | `nvmlReturn_t nvmlSystemGetDriverVersion(char *version, unsigned int length)` |
| `nvmlDeviceGetHandleByIndex_v2` | `nvmlReturn_t nvmlDeviceGetHandleByIndex_v2(unsigned int index, nvmlDevice_t *device)` |
| `nvmlDeviceGetPciInfo_v3` | `nvmlReturn_t nvmlDeviceGetPciInfo_v3(nvmlDevice_t, nvmlPciInfo_t*)` |
| `nvmlDeviceGetUUID` | `nvmlReturn_t nvmlDeviceGetUUID(nvmlDevice_t, char*, unsigned int)` |
| `nvmlDeviceGetCudaComputeCapability` | `nvmlReturn_t nvmlDeviceGetCudaComputeCapability(nvmlDevice_t, int *major, int *minor)` |
| `nvmlDeviceGetMemoryInfo` | `nvmlReturn_t nvmlDeviceGetMemoryInfo(nvmlDevice_t, nvmlMemory_t*)` |
| `nvmlDeviceGetMemoryInfo_v2` | `nvmlReturn_t nvmlDeviceGetMemoryInfo_v2(nvmlDevice_t, nvmlMemory_v2_t*)` |
| `nvmlDeviceGetPersistenceMode` | `nvmlReturn_t nvmlDeviceGetPersistenceMode(nvmlDevice_t, nvmlEnableState_t *mode)` |
| `nvmlDeviceSetPersistenceMode` | `nvmlReturn_t nvmlDeviceSetPersistenceMode(nvmlDevice_t, nvmlEnableState_t mode)` |
| `nvmlDeviceGetPerformanceState` | `nvmlReturn_t nvmlDeviceGetPerformanceState(nvmlDevice_t, nvmlPstates_t *pState)` |
| `nvmlDeviceGetClockInfo` | `nvmlReturn_t nvmlDeviceGetClockInfo(nvmlDevice_t, nvmlClockType_t type, unsigned int *clock)` |
| `nvmlDeviceGetMaxClockInfo` | `nvmlReturn_t nvmlDeviceGetMaxClockInfo(nvmlDevice_t, nvmlClockType_t, unsigned int*)` |
| `nvmlDeviceGetPowerUsage` | `nvmlReturn_t nvmlDeviceGetPowerUsage(nvmlDevice_t, unsigned int *power)` (mW) |
| `nvmlDeviceGetPowerManagementLimit` | `nvmlDeviceGetPowerManagementLimit(nvmlDevice_t, unsigned int *limit)` (mW) |
| `nvmlDeviceGetPowerManagementDefaultLimit` | `nvmlDeviceGetPowerManagementDefaultLimit(nvmlDevice_t, unsigned int *defaultLimit)` |
| `nvmlDeviceGetPowerManagementLimitConstraints` | `(nvmlDevice_t, unsigned int *minLimit, unsigned int *maxLimit)` |
| `nvmlDeviceGetEnforcedPowerLimit` | `nvmlDeviceGetEnforcedPowerLimit(nvmlDevice_t, unsigned int *limit)` |
| `nvmlDeviceSetPowerManagementLimit` | `nvmlDeviceSetPowerManagementLimit(nvmlDevice_t, unsigned int limit)` |
| `nvmlDeviceSetPowerManagementLimit_v2` | `nvmlDeviceSetPowerManagementLimit_v2(nvmlDevice_t, nvmlPowerValue_v2_t *powerValue)` (replaces v1) |
| `nvmlDeviceGetTemperatureV` | `nvmlDeviceGetTemperatureV(nvmlDevice_t, nvmlTemperature_t*)` (preferred; `nvmlDeviceGetTemperature` is `DEPRECATED(13.0)`) |
| `nvmlDeviceGetCurrentClocksThrottleReasons` | `DEPRECATED(13.0)` in header; still present, `(nvmlDevice_t, unsigned long long*)` |
| `nvmlDeviceGetGpcClkVfOffset` | `(nvmlDevice_t, int *offset)` |
| `nvmlDeviceSetGpuLockedClocks` | `(nvmlDevice_t, unsigned int minGpuClockMHz, unsigned int maxGpuClockMHz)` |
| `nvmlDeviceResetGpuLockedClocks` | `(nvmlDevice_t)` |
| `nvmlDeviceSetMemoryLockedClocks` | `(nvmlDevice_t, unsigned int minMemClockMHz, unsigned int maxMemClockMHz)` |
| `nvmlDeviceResetMemoryLockedClocks` | `(nvmlDevice_t)` |

Enums/constants:

| Symbol | Values |
| --- | --- |
| `nvmlEnableState_t` | `NVML_FEATURE_DISABLED = 0`, `NVML_FEATURE_ENABLED = 1` |
| `nvmlPstates_t` | `NVML_PSTATE_0..15`, `NVML_PSTATE_UNKNOWN = 32` (0 = max performance, 15 = min) |
| `nvmlClockType_t` | `NVML_CLOCK_GRAPHICS = 0`, `NVML_CLOCK_SM = 1`, `NVML_CLOCK_MEM = 2`, ... |
| Throttle/event reasons | `...GpuIdle`, `...ApplicationsClocksSetting (0x2)`, `...SwPowerCap (0x4)`, `...HwSlowdown (0x8)`, `...SyncBoost (0x10)`, `...SwThermalSlowdown (0x20)`, `...HwThermalSlowdown (0x40)`, `...HwPowerBrakeSlowdown (0x80)`, `...DisplayClockSetting (0x100)`, `...BoardLimit (0x200)`, `...Reliability (0x400)` |

Note: several control functions (power limit, locked clocks, persistence mode)
are root/privileged and may be blocked inside containers; the caller must handle
`NVML_ERROR_NO_PERMISSION` / `NVML_ERROR_NOT_SUPPORTED` as normal capability
outcomes, not fatal errors.

## 3. RTX 4080 Laptop GPU snapshot baseline (`rtx4080-*.txt`, 2026-12-29)

| Field | Value |
| --- | --- |
| Driver / CUDA | `621.47` / `13.5` (KMD `621.47`, CUDA UMD `13.5`) |
| PCI BDF | `00000000:01:00.0` |
| Performance state | `P0` |
| Active clamp | `SW Power Cap: Active` (counter `59615 us`); all HW thermal/brake reasons inactive |
| Power draw | Instantaneous `31.33 W`, average `0.00 W` |
| Power limit | Current `140.19 W`, Default `125.00 W`, Min `5.00 W`, Max `175.00 W` |
| Clocks | Graphics/SM `1995 MHz`, Memory `9001 MHz`, Video `1830 MHz` |
| Max clocks | Graphics/SM `3105 MHz`, Memory `9001 MHz`, Video `2415 MHz` |
| Vulkan instance | `1.4.357` |
| Vulkan device (GPU1) | `NVIDIA GeForce RTX 4080 Laptop GPU`, vendorID `0x10de`, deviceID `0x27e0`, `PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`, `apiVersion 1.4.357`, `driverVersion 621.47.0.0`, `driverID DRIVER_ID_NVIDIA_PROPRIETARY`, conformance `1.4.3.3` |
| Second GPU (GPU0/2) | `Intel(R) RaptorLake-S Mobile Graphics Controller`, vendorID `0x8086`, deviceID `0xa788`, `INTEGRATED_GPU`, driver `101.7088` (`DRIVER_ID_INTEL_PROPRIETARY_WINDOWS`) |
| Relevant layers | `VK_LAYER_NV_optimus`, `VK_LAYER_NV_present`, `VK_LAYER_VALVE_steam_fossilize`, `VK_LAYER_VALVE_steam_overlay` |

Interpretation: the laptop is a hybrid (Intel iGPU + NVIDIA dGPU), the dGPU is
already power-capped below its max limit (`140.19 W` current cap vs `175 W` max),
and its maximum clock is far above the active clock (`3105` vs `1995 MHz`). Any
NVIDIA power/clock tactic must therefore read the live setpoint and constraint
range, not hardcode values, and must account for hybrid PRIME offload.

## 4. VirtualBox VM fallback baseline (`vm-discover.json`, `vm-vulkan.txt`)

| Field | Value |
| --- | --- |
| Kernel | `[7, 3, 9]` |
| CPU | Intel, family 6, model 183, stepping 1, microcode `4294967295` (unknown) |
| Topology | 4 cores, 1 sibling each, 4 LLC domains (`llc_kib 36864` each), 1 NUMA node `[0,1,2,3]` |
| Memory | `7905 MiB`, no GPU devices in fingerprint, no storage modules |
| Capabilities | `cpu_topology supported`; `cpu_freq_governor unsupported (absent)`; `transparent_huge_pages supported_limited (current=madvise, advertised=always/madvise/never)` |
| `h_hw` | `fa819c5d3e1c76b8147e794464be526fbecfda0941f649256e68b2221a35b224` |
| `full_hash` | `52fa74b6d3d6f737277fe42d5653cfebee0b4626d0a5de64bd3d0971fadb0d46` |
| Vulkan instance | `1.4.363` |
| Vulkan device (GPU0) | `llvmpipe (LLVM 23.1.8, 256 bits)`, `PHYSICAL_DEVICE_TYPE_CPU`, vendorID `0x10005`, deviceID `0x0000`, `apiVersion 1.4.363`, `driverVersion 26.3.3`, `driverID DRIVER_ID_MESA_LLVMPIPE`, `deviceUUID`/`driverUUID` present |
| Loader warnings | NVIDIA ICD `/usr/lib64/libGLX_nvidia.so.0` lacks `vkCreateInstance`; `DISPLAY` unset so surface info skipped; display-properties/plane extensions missing |
| Relevant layers | Gamescope WSI, Korthos low_latency, MangoHud, `MESA_device_select`, `NV_optimus`, `NV_present`, OBS, VkBasalt |

Interpretation: headless VM discovery must succeed with no GPU sysfs, no governor,
`madvise` THP, software Vulkan, and missing surface info. This is the regression
fixture for the "safe VM/headless fallback" requirement. The llvmpipe device has
`DEVICE_LOCAL|HOST_VISIBLE|HOST_COHERENT` in one unified pool and must classify
as `uma_shared` (software), never `discrete_*`.
