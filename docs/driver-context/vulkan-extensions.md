# Vulkan Runtime Extensions, Capabilities & Implicit Layer Contract

All definitions below are copied from `docs/driver-context/refs/vulkan_core.h`
(Vulkan header `1.4.372`), `refs/vk_layer.h`, `refs/LoaderLayerInterface.md`,
`thirdparty/low_latency_layer` (`3138b14`), and `thirdparty/gamescope` (`7b1e43e`).

## 1. Present-id / present-wait (v1 and v2)

### v1

| Symbol | Definition |
| --- | --- |
| `VK_KHR_present_id` | `VkPresentIdKHR { sType, pNext, swapchainCount, pPresentIds }`; `VkPhysicalDevicePresentIdFeaturesKHR { sType, pNext, VkBool32 presentId }`; `VK_STRUCTURE_TYPE_PRESENT_ID_KHR = 1000294000`, `..._FEATURES_KHR = 1000294001` |
| `VK_KHR_present_wait` | `VkPhysicalDevicePresentWaitFeaturesKHR { sType, pNext, VkBool32 presentWait }`; `VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PRESENT_WAIT_FEATURES_KHR = 1000248000`; `VkResult vkWaitForPresentKHR(VkDevice, VkSwapchainKHR, uint64_t presentId, uint64_t timeout)` |

### v2 (frame-start pacing target; surface-queryable)

| Symbol | Definition |
| --- | --- |
| `VK_KHR_present_id2` | `VkSurfaceCapabilitiesPresentId2KHR { sType, pNext, VkBool32 presentId2Supported }` (`VK_STRUCTURE_TYPE_SURFACE_CAPABILITIES_PRESENT_ID_2_KHR = 1000479000`); `VkPresentId2KHR { sType, pNext, swapchainCount, pPresentIds }` (`1000479001`); `VkPhysicalDevicePresentId2FeaturesKHR { sType, pNext, VkBool32 presentId2 }` (`1000479002`) |
| `VK_KHR_present_wait2` | `VkSurfaceCapabilitiesPresentWait2KHR { sType, pNext, VkBool32 presentWait2Supported }` (`..._PRESENT_WAIT_2_KHR = 1000480000`); `VkPhysicalDevicePresentWait2FeaturesKHR { sType, pNext, VkBool32 presentWait2 }` (`1000480001`); `VkPresentWait2InfoKHR { sType, pNext, uint64_t presentId, uint64_t timeout }` (`1000480002`); `VkResult vkWaitForPresent2KHR(VkDevice, VkSwapchainKHR, const VkPresentWait2InfoKHR*)` |

Fallback chain to implement: `present_id2/wait2` → `present_id/wait` → `VK_EXT_swapchain_maintenance1` present fence (`VkSwapchainPresentFenceInfoKHR { sType, pNext, swapchainCount, pFences }`) → swapchain image-acquire fence.

Note: `src/host/vulkan/presenter.cpp` in `D:\MyWorks\Nika` already queries
`vkWaitForPresent2KHR` under `#ifdef VK_KHR_present_wait2`, falls back to
`vkWaitForPresentKHR`, and chains `VkSwapchainPresentFenceInfoKHR` under
`VK_KHR_swapchain_maintenance1`. NikaOS pacing must reuse that fallback order
rather than assume v2.

### Swapchain present-mode selection (`VK_EXT_swapchain_maintenance1`)

- `VkSwapchainPresentModesCreateInfoKHR { sType, pNext, presentModeCount, pPresentModes }`
- `VkSwapchainPresentModeInfoKHR { sType, pNext, swapchainCount, pPresentModes }`
- Present modes observed in `presenter.cpp`: `VK_PRESENT_MODE_FIFO_KHR`, `VK_PRESENT_MODE_MAILBOX_KHR`, `VK_PRESENT_MODE_IMMEDIATE_KHR`.

## 2. `VK_EXT_graphics_pipeline_library` (GPL)

| Symbol | Value / fields |
| --- | --- |
| `VK_GRAPHICS_PIPELINE_LIBRARY_VERTEX_INPUT_INTERFACE_BIT_EXT` | `0x00000001` |
| `VK_GRAPHICS_PIPELINE_LIBRARY_PRE_RASTERIZATION_SHADERS_BIT_EXT` | `0x00000002` |
| `VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_SHADER_BIT_EXT` | `0x00000004` |
| `VK_GRAPHICS_PIPELINE_LIBRARY_FRAGMENT_OUTPUT_INTERFACE_BIT_EXT` | `0x00000008` |
| `VkPhysicalDeviceGraphicsPipelineLibraryFeaturesEXT` | `VkBool32 graphicsPipelineLibrary` (`1000320000`) |
| `VkPhysicalDeviceGraphicsPipelineLibraryPropertiesEXT` | `graphicsPipelineLibraryFastLinking`, `graphicsPipelineLibraryIndependentInterpolationDecoration` (`1000320001`) |
| `VkGraphicsPipelineLibraryCreateInfoEXT` | `VkGraphicsPipelineLibraryFlagsEXT flags` (`1000320002`) |

Use: detect + gate GPL fast linking; precompile shader stages independently of
render state to cut first-frame compile stalls on PS2+/PS3+/PC workloads.

## 3. `VK_KHR_pipeline_binary`

| Symbol | Definition |
| --- | --- |
| `VK_PIPELINE_CREATE_2_CAPTURE_DATA_BIT_KHR` | `0x80000000ULL` |
| `VK_MAX_PIPELINE_BINARY_KEY_SIZE_KHR` | `32U` |
| `VkPhysicalDevicePipelineBinaryFeaturesKHR` | `VkBool32 pipelineBinaries` (`1000483000`) |
| `VkPhysicalDevicePipelineBinaryPropertiesKHR` | `pipelineBinaryInternalCache`, `pipelineBinaryInternalCacheControl`, `pipelineBinaryPrefersInternalCache`, `pipelineBinaryPrecompiledInternalCache`, `pipelineBinaryCompressedData` (`1000483004`) |
| `VkDevicePipelineBinaryInternalCacheControlKHR` | `VkBool32 disableInternalCache` |
| `VkPipelineBinaryKeyKHR` | `keySize`, `uint8_t key[32]` (`1000483003`) |
| `VkPipelineBinaryCreateInfoKHR` | `pKeysAndDataInfo`, `pipeline`, `pPipelineCreateInfo` (`1000483001`) |
| `VkPipelineBinaryInfoKHR` | `binaryCount`, `const VkPipelineBinaryKHR* pPipelineBinaries` (`1000483002`) |
| `VkPipelineBinaryDataInfoKHR` | `pipelineBinary` (`1000483006`) |
| `VkPipelineBinaryHandlesInfoKHR` | `pipelineBinaryCount`, `VkPipelineBinaryKHR* pPipelineBinaries` (`1000483009`) |
| Commands | `vkCreatePipelineBinariesKHR`, `vkGetPipelineKeyKHR`, `vkGetPipelineBinaryDataKHR`, `vkDestroyPipelineBinaryKHR`, `vkReleaseCapturedPipelineDataKHR` |

These blobs are driver/device specific and must be keyed by the identity below.

## 4. Low-latency device extensions

### `VK_NV_low_latency2` (spec version `3`)

| Symbol | Definition |
| --- | --- |
| `VkLatencyMarkerNV` | `SIMULATION_START/END`, `RENDERSUBMIT_START/END`, `PRESENT_START/END`, `INPUT_SAMPLE`, `TRIGGER_FLASH`, `OUT_OF_BAND_*` |
| `VkLatencySleepModeInfoNV` | `lowLatencyMode`, `lowLatencyBoost`, `minimumIntervalUs` |
| `VkLatencySleepInfoNV` | `VkSemaphore signalSemaphore`, `uint64_t value` |
| `VkSetLatencyMarkerInfoNV` | `presentID`, `marker` |
| `VkLatencySubmissionPresentIdNV` | `presentID` |
| `VkSwapchainLatencyCreateInfoNV` | `latencyModeEnable` |
| `VkLatencySurfaceCapabilitiesNV` | `presentModeCount`, `pPresentModes` |
| Commands | `vkSetLatencySleepModeNV`, `vkLatencySleepNV`, `vkSetLatencyMarkerNV`, `vkGetLatencyTimingsNV`, `vkQueueNotifyOutOfBandNV` |

### `VK_AMD_anti_lag` (spec version `1`)

| Symbol | Definition |
| --- | --- |
| `VkAntiLagModeAMD` | `DRIVER_CONTROL_AMD = 0`, `ON_AMD = 1`, `OFF_AMD = 2` |
| `VkAntiLagStageAMD` | `INPUT_AMD = 0`, `PRESENT_AMD = 1` |
| `VkPhysicalDeviceAntiLagFeaturesAMD` | `VkBool32 antiLag` |
| `VkAntiLagPresentationInfoAMD` | `stage`, `uint64_t frameIndex` |
| `VkAntiLagDataAMD` | `mode`, `uint32_t maxFPS`, `pPresentationInfo` |
| Command | `vkAntiLagUpdateAMD(VkDevice, const VkAntiLagDataAMD*)` |

### Verified real usage pattern (`thirdparty/low_latency_layer`)

- Manifest name `VK_LAYER_KORTHOS_low_latency`, type `GLOBAL`; enabled only with
  `LOW_LATENCY_LAYER=1`, disabled with `DISABLE_LOW_LATENCY_LAYER=1`.
- `LOW_LATENCY_LAYER_REFLEX=1` exposes `VK_NV_low_latency2`; otherwise the layer
  exposes `VK_AMD_anti_lag`. It can emulate either extension on non-native GPUs.
- `LowLatency2QueueStrategy::notify_present` reads `VkPresentIdKHR` from
  `VkPresentInfoKHR::pNext`; submissions carry `VkLatencySubmissionPresentIdNV`.
  The device strategy tracks submission spans per present id and drives a swapchain
  monitor that computes a present delay before sleeping
  (`src/strategies/low_latency2/*`, `src/delay_controller.*`).
- `AntiLagDeviceStrategy::notify_update` reads `VkAntiLagDataAMD`; `PRESENT` stage
  clears the tracked frame index, `INPUT` stage sets it (`anti_lag/device_strategy.cc`).
- `Boost` is treated identically to `On` (`README.md`).

Implication: an external layer that also sleeps inside `vkQueuePresentKHR`
double-limits when low-latency mode is active. `nika_pace` must detect active
`VkLatencySleepModeInfoNV.lowLatencyMode` / anti-lag mode and either yield
pacing to the driver or disable its own sleep phase.

## 5. Device/driver identity and memory classification

`VkPhysicalDeviceProperties` fields used for cache identity and class:
`apiVersion`, `driverVersion`, `vendorID`, `deviceID`, `deviceType`,
`deviceName[VK_MAX_PHYSICAL_DEVICE_NAME_SIZE]`, `pipelineCacheUUID[VK_UUID_SIZE]` (`VK_UUID_SIZE = 16`).

`VkPhysicalDeviceDriverProperties` (`VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_DRIVER_PROPERTIES = 1000196000`):
`driverID` (`VkDriverId`), `driverName`, `driverInfo`, `conformanceVersion`.
`VkPhysicalDeviceIDProperties`: `deviceUUID[16]`, `driverUUID[16]`.

Queue families: `VkQueueFamilyProperties { VkQueueFlags queueFlags, uint32_t queueCount, uint32_t timestampValidBits, VkExtent3D minImageTransferGranularity }`
(flags checked for graphics/compute/transfer).

Memory flags for UMA vs discrete/ReBAR classification:

| Flag | Value |
| --- | --- |
| `VK_MEMORY_HEAP_DEVICE_LOCAL_BIT` | `0x00000001` |
| `VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT` | `0x00000001` |
| `VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT` | `0x00000002` |
| `VK_MEMORY_PROPERTY_HOST_COHERENT_BIT` | `0x00000004` |
| `VK_MEMORY_PROPERTY_HOST_CACHED_BIT` | `0x00000008` |
| `VK_MEMORY_PROPERTY_DEVICE_COHERENT_BIT_AMD` | `0x00000040` |

Classification rule (to be computed from heap flags + `deviceType`):
- `uma_shared`: `DEVICE_LOCAL | HOST_VISIBLE | HOST_COHERENT` in the same heap
  (integrated APU / llvmpipe with unified memory), single physical pool.
- `discrete_rebar`: discrete device whose device-local heap also reports
  `HOST_VISIBLE` (full BAR / ReBAR).
- `discrete_split`: discrete device with only a small host-visible heap.

## 6. Implicit layer JSON manifest and dispatch contract

### Manifest fields (version `1.0.0`)

Verified from `thirdparty/low_latency_layer/low_latency_layer.json.in` and
`thirdparty/gamescope/layer/VkLayer_FROG_gamescope_wsi.json.in`:

```json
{
  "file_format_version": "1.0.0",
  "layer": {
    "name": "VK_LAYER_<vendor>_<name>",
    "type": "GLOBAL",
    "library_path": "/usr/lib64/lib<Layer>.so",
    "api_version": "1.3.0",
    "implementation_version": "3",
    "description": "...",
    "functions": {
      "vkGetInstanceProcAddr": "<Layer>_GetInstanceProcAddr",
      "vkGetDeviceProcAddr": "<Layer>_GetDeviceProcAddr"
    },
    "enable_environment":  { "ENABLE_VAR": "1" },
    "disable_environment": { "DISABLE_VAR": "1" }
  }
}
```

- `enable_environment` is optional; `disable_environment` takes precedence.
- Gamescope manifest: `enable_environment: { "ENABLE_GAMESCOPE_WSI": "1" }`,
  `disable_environment: { "DISABLE_GAMESCOPE_WSI": "1" }`.
- Loader also accepts runtime filters `VK_LOADER_LAYERS_ENABLE` /
  `VK_LOADER_LAYERS_DISABLE` (including `~implicit~` to disable all implicit layers)
  (`refs/LoaderLayerInterface.md`).

### Loader search paths (Linux, implicit)

From `refs/LoaderLayerInterface.md`: `$XDG_CONFIG_HOME/vulkan/implicit_layer.d`,
`/etc/xdg/vulkan/implicit_layer.d`, `/usr/local/etc/vulkan/implicit_layer.d`,
`/etc/vulkan/implicit_layer.d`, `$XDG_DATA_HOME/vulkan/implicit_layer.d`,
`/usr/local/share/vulkan/implicit_layer.d`, `/usr/share/vulkan/implicit_layer.d`.
`VK_LAYER_PATH` / `VK_IMPLICIT_LAYER_PATH` override/augment the loader paths.

### Interface negotiation and dispatch

From `refs/vk_layer.h`:
- `CURRENT_LOADER_LAYER_INTERFACE_VERSION 2`, `MIN_SUPPORTED_LOADER_LAYER_INTERFACE_VERSION 1`.
- `VkNegotiateLayerInterface { sType, pNext, loaderLayerInterfaceVersion, pfnGetInstanceProcAddr, pfnGetDeviceProcAddr, pfnGetPhysicalDeviceProcAddr }`.
- Export `vkNegotiateLoaderLayerInterfaceVersion` which must return `VK_SUCCESS`,
  set the interface version to `min(requested, CURRENT)`, and populate the three
  proc addresses.
- Optionally export `vkGetPhysicalDeviceProcAddr` for physical-device extensions.

Observed live layer sets (snapshots):
- RTX 4080 host: `VK_LAYER_NV_optimus`, `VK_LAYER_NV_present`,
  `VK_LAYER_VALVE_steam_fossilize`, `VK_LAYER_VALVE_steam_overlay`.
- VM (llvmpipe): `VK_LAYER_FROG_gamescope_wsi_x86_64`, `VK_LAYER_KORTHOS_low_latency`,
  `VK_LAYER_MANGOHUD_overlay_x86_64`, `VK_LAYER_MESA_device_select`,
  `VK_LAYER_NV_optimus`, `VK_LAYER_OBS_vkcapture_64`, `VK_LAYER_VKBASALT_post_processing`.

Implication for `nika_pace`: it will co-exist with Gamescope WSI, low_latency_layer,
MangoHud and `NV_present`. Ordering is implicit-layer scan order; pacing must be
idempotent and feature-detect the other layers via device extension state rather
than assuming it is the only present interceptor.
