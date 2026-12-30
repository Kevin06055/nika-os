# AMD `amdgpu` Kernel Interface, Mesa/RADV Env & Disk-Cache Behaviour

Grounded in `docs/driver-context/refs/amdgpu-thermal.rst`,
`refs/amd_shared.h`, `refs/amdgpu_drv.c`, `refs/mesa-envvars.html`,
`refs/radv.html`, `thirdparty/linux-amdgpu` (`f69035c`), and `thirdparty/mesa`
(`3fd4d5d`).

## 1. `amdgpu` sysfs power / thermal controls

Documented entries (`refs/amdgpu-thermal.rst`):

| Path (under the device's sysfs node) | Purpose |
| --- | --- |
| `power_dpm_state` | Legacy DPM state (deprecated `performance`/`battery`/`balanced`) |
| `power_dpm_force_performance_level` | Forced DPM level; writable only with elevated privilege |
| `pp_table` | PowerPlay table |
| `pp_od_clk_voltage` | Overdrive clock/voltage interface |
| `pp_dpm_sclk`, `pp_dpm_mclk`, `pp_dpm_socclk`, `pp_dpm_fclk`, `pp_dpm_dcefclk`, `pp_dpm_pcie` | Per-domain clock/state tables |
| `pp_power_profile_mode` | Power profile selector; write a numeric profile (or `CUSTOM` first) |
| `pm_policy` | Power-management policy |
| `gpu_busy_percent`, `mem_busy_percent` | Utilisation |
| `gpu_metrics` | Packed metrics blob |
| `fan_curve`, `acoustic_limit_rpm_threshold`, `acoustic_target_rpm_threshold`, `fan_target_temperature`, `fan_minimum_pwm`, `fan_zero_rpm_enable`, `fan_zero_rpm_stop_temperature` | Fan/acoustic controls |
| debugfs `dri/N/amdgpu_gfxoff`, `amdgpu_gfxoff_status` (`0` off, `1` transition out, `2` not in GFXOFF, `3` transition in), `amdgpu_gfxoff_count`, `amdgpu_gfxoff_residency` | GFXOFF power gating |

`power_dpm_force_performance_level` accepted strings (`amdgpu_pm.c`,
`amdgpu_get_*` / `amdgpu_set_*`): `auto`, `low`, `high`, `manual`,
`profile_standard`, `profile_min_sclk`, `profile_min_mclk`, `profile_peak`,
`perf_determinism` (plus `profile_exit` mapped internally).

`pp_power_profile_mode` rule (`amdgpu_pm.c` doc comment): switching a predefined
profile requires first selecting `manual` via `power_dpm_force_performance_level`,
then writing the profile number; `PP_SMC_POWER_PROFILE_CUSTOM` is the custom path.

`refs/amdgpu-thermal.rst` also points to `hwmon` (`kernel-doc:: drivers/gpu/drm/amd/pm/amdgpu_pm.c :doc: hwmon`);
specific `temp1_input` / `power1_average` names are exposed by the hwmon core,
not enumerated in the local rst — probe the hwmon directory rather than hardcode
the filename.

## 2. `enum PP_FEATURE_MASK` (`amd_shared.h`)

| Name | Value |
| --- | --- |
| `PP_SCLK_DPM_MASK` | `0x1` |
| `PP_MCLK_DPM_MASK` | `0x2` |
| `PP_PCIE_DPM_MASK` | `0x4` |
| `PP_SCLK_DEEP_SLEEP_MASK` | `0x8` |
| `PP_POWER_CONTAINMENT_MASK` | `0x10` |
| `PP_UVD_HANDSHAKE_MASK` | `0x20` |
| `PP_SMC_VOLTAGE_CONTROL_MASK` | `0x40` |
| `PP_VBI_TIME_SUPPORT_MASK` | `0x80` |
| `PP_ULV_MASK` | `0x100` |
| `PP_CLOCK_STRETCH_MASK` | `0x400` |
| `PP_OD_FUZZY_FAN_CONTROL_MASK` | `0x800` |
| `PP_SOCCLK_DPM_MASK` | `0x1000` |
| `PP_DCEFCLK_DPM_MASK` | `0x2000` |
| `PP_OVERDRIVE_MASK` | `0x4000` |
| `PP_GFXOFF_MASK` | `0x8000` |
| `PP_ACG_MASK` | `0x10000` |
| `PP_AVFS_MASK` | `0x40000` |
| `PP_GFX_DCS_MASK` | `0x80000` |

Note: the header has commentary-only gaps at `0x200` and `0x20000`; they are not
declared in this snapshot. `ppfeaturemask` is a boot/module-time parameter and
is read-only from sysfs at runtime; treat it as a Tier-1 recommendation only.

## 3. Relevant `amdgpu` module parameters (`amdgpu_drv.c`)

| Parameter | Documented meaning |
| --- | --- |
| `ppfeaturemask` | "all power features enabled (default)" |
| `rebar` | Resizable BAR (`-1` auto, `0` disable, `1` enable) |
| `aspm` | ASPM support (`1` enable, `0` disable, `-1` auto) |
| `runpm` | PCIe runtime PM (`2` force with BAMACO, `1` with BACO, `0` disable, `-1` auto, `-2` auto with displays) |
| `sched_policy` | Scheduler policy selection |
| `hws_max_conc_proc` | Max concurrent processes on hardware scheduler |
| `pcie_gen2` | PCIe Gen2 mode (`-1` auto, `0` disable, `1` enable) |
| `dpm` | DPM support (`1` enable, `0` disable, `-1` auto) |
| `moverate` | Max buffer migration rate MB/s (`-1` auto) |
| `vm_size`, `vm_fragment_size`, `vm_block_size` | GPU virtual-memory sizing |
| `no_system_mem_limit` | Disable system memory limit |
| `num_kcq` | Number of kernel compute queues |
| `mes_log_enable`, `use_xgmi_p2p`, `cwsr_enable` | Scheduler/compute controls |

`ppa` / `pp_od_clk_voltage` writes and `ppfeaturemask` changes are privileged and
must go through the Tier-2 WAL executor or Tier-1 kargs recommendation.

## 4. Mesa / RADV environment variables

Verified present in `refs/mesa-envvars.html` (Mesa "latest" docs) and in
`thirdparty/mesa/src/util/disk_cache.c` / `fossilize_db.c`:

| Variable | Behaviour |
| --- | --- |
| `MESA_SHADER_CACHE_DIR` | Directory for the multi-file cache at `$MESA_SHADER_CACHE_DIR/mesa_shader_cache`; single-file cache at `.../mesa_shader_cache_sf`; Mesa-DB at `.../mesa_shader_cache_db`. Unset → `$XDG_CACHE_HOME/mesa_shader_cache`. |
| `MESA_SHADER_CACHE_MAX_SIZE` | Max on-disk cache size (`K`/`M`/`G`; bare number = GB). Default `1GB` if unset (`disk_cache.c`). **Not supported** with `MESA_DISK_CACHE_SINGLE_FILE`. |
| `MESA_DISK_CACHE_SINGLE_FILE` | `1` → Fossilize single-file DB (`mesa_shader_cache_sf`). Loads RO DBs via `MESA_DISK_CACHE_READ_ONLY_FOZ_DBS` (max 8). |
| `MESA_DISK_CACHE_MULTI_FILE` | `1` (default) → multi-file cache (`mesa_shader_cache`). |
| `MESA_DISK_CACHE_DATABASE` | `1` → Mesa-DB single file (`mesa_shader_cache_db`); supports `MESA_SHADER_CACHE_MAX_SIZE`. |
| `MESA_DISK_CACHE_READ_ONLY_FOZ_DBS` | Comma-separated RO fossilize DB names (relative to cache dir, without suffix) when `MESA_DISK_CACHE_SINGLE_FILE=1`; max 8 shared with dynamic list. |
| `MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ` | `1` → if single-file is NOT selected, checks an RO fossilize cache first, then falls back to the RW cache (`disk_cache.c`). |
| `RADV_PERFTEST` | Comma-separated flags (`cswave32`, `dccmsaa`, `dmashaders`, `gewave32`, `localbos`, `lowlatencydec`, `lowlatencyenc`, `nggc`, `nircache`, `nogttspill`, `nosam`, `pswave32`, ...). Version-dependent; never hardcode without a Mesa version gate. |
| `RADV_DEBUG` | Comma-separated debug flags (`nofastclears`, `nodcc`, `shaders`, `nocachecompat`, `nocache`, `shaderstats`, `nohiz`, `allbos`, `spirv`, `syncshaders`, `preoptir`, `info`, `startup`, `checkir`, `nobinning`, `nongg`, `metashaders`, `llvm`, `hang`, `img`, ...) — diagnostic only, do not enable in profiles. |

### Disk-cache identity (`thirdparty/mesa`)

- RADV builds a per-device cache UUID (`radv_device_get_cache_uuid`), converts it
  to hex, and calls `disk_cache_create("RADV", hex_uuid, 0)`
  (`src/amd/vulkan/radv_physical_device.c`). The comment states the GPU id is
  already embedded in the UUID.
- `disk_cache_create` selects cache type from the env vars above, applies the
  default 1 GB cap, and only creates the RO-FOZ overlay when
  `MESA_DISK_CACHE_COMBINE_RW_WITH_RO_FOZ=1` and single-file is not selected.
- Therefore a prebuilt `.foz` RO cache is only accepted when its tuple matches
  the active RADV cache UUID and packed header (device/driver identity). A local
  probe must compute this tuple from the driver, not from the `.foz` filename.

## 5. Practical tuning guidance from the evidence

| Power mode | AMD GPU stance |
| --- | --- |
| `battery` | Keep `power_dpm_force_performance_level` at default/`auto` or `low`; do not force `profile_peak`; keep GFXOFF enabled; leave `runpm` at platform default. |
| `balanced` | Default driver heuristics (`auto`) plus `pp_power_profile_mode` left at platform default; only switch if calibration shows a stable tail-latency gain. |
| `performance` | Allow a higher forced level (`high` / `profile_peak`) only when on AC and thermally validated; reserve `perf_determinism` for calibration runs, not steady state. |

Everything above must be capability-probed at runtime: sysfs presence, current
value, advertised choices (`power_dpm_force_performance_level` echo), and
`ppfeaturemask` bit state before a plan writes anything.
