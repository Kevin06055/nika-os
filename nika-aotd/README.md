# nika-aotd — AOT-Tune v1

Self-contained Rust + C workspace implementing the v1 AOT-Tune architecture for
`nika-os`. It builds and tests on Windows or WSL2/Linux without root, BPF, a C
toolchain, or an NVIDIA GPU. The C benchmark kernels are optional: when the
default `c-kernels` feature is enabled and a C compiler is available, `build.rs`
compiles them via `cc`; otherwise the crate falls back to the deterministic
`MockBackend`.

## Layout

- `crates/nika-aot-core`: host-agnostic domain logic with unit tests
  - `hardware.rs` — typed hardware profile and pure `/sys`/`/proc` fixture parsers
  - `roofline.rs` — cache-aware Roofline model and bottleneck classification
  - `graph.rs` — dependency DAG, resource interaction graph, knob conflict graph
  - `batch.rs` — greedy weighted set-cover benchmark batcher
  - `planner.rs` — meta-graph + Dijkstra solver mapping profiles to `scx_loader`
  - `tactic_search.rs` — successive-halving tactic search over shape buckets
  - `tiers.rs` — Tier0–Tier3 change-risk model (`Tier3` is declarative only)
  - `executor.rs` — transactional apply/validate/rollback state machine
- `crates/nika-aot-bench`: optional C11 streaming/FMA kernels plus the
  `BenchmarkBackend` trait and safe Rust wrapper
- `crates/nika-aotd`: CLI/daemon binary, `ScxControl` D-Bus contract + mock,
  and persisted state under `/var/lib/nika-aotd/`

## Build and test

```bash
cd nika-aotd
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

Run the CLI locally (safe dry-run by default; no host changes):

```bash
cargo run -p nika-aotd -- --plan
cargo run -p nika-aotd -- --probe
cargo run -p nika-aotd -- --status
cargo run -p nika-aotd -- --dry-run
```

On Linux the binary defaults to dry-run behavior if `org.scx.Loader` is
unreachable and never panics or crash-loops when D-Bus / `scx_loader` is absent.

## How v1 connects to `nika-os`

- `system_files/usr/lib/systemd/system/nika-aotd.service` already expects
  `/usr/libexec/nika/nika-aotd` with `NoNewPrivileges=true`,
  `ProtectHome=read-only`, `PrivateTmp=true`, and ordering after
  `multi-user.target scx_loader.service`.
- `system_files/usr/share/scx_loader/config.toml` defines the scheduler/mode
  presets consumed by `scx_loader`; the planner maps `Performance`, `Balanced`,
  and `Battery` to `scx_lavd`, `scx_bpfland`, `scx_rusty`, or `KernelDefault`
  and emits the numeric `org.scx.Loader` mode (`0..=4`).
- State lives in `/var/lib/nika-aotd/`. The unit will need
  `StateDirectory=nika-aotd` once the compiled binary is added to the image.

## Parked for v2

- Multi-stage `Containerfile` build that compiles `nika-aotd` and installs it
  to `/usr/libexec/nika/nika-aotd` (keep `build.yml` fast/green for now).
- `StateDirectory=nika-aotd` in `nika-aotd.service`.
- Real `/sys` and `/proc` hardware probing (v1 only parses synthetic fixtures).
- Hardware A/B benchmarking wired to the C kernels and real `scx_loader` calls
  through a live `zbus` backend (v1 ships a guarded Linux stub + mock).
- Unified `bootc-installer` auto-detect UI / Titanoboa live ISO integration.
