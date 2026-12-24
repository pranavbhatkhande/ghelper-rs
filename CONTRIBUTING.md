# Contributing to ghelper-rs

Contributions, hardware reports, bug fixes, and forks are welcome! `ghelper-rs` is licensed under **0BSD**, so you are completely free to use, modify, redistribute, or contribute back.

## Development Setup

Requirements:
- Rust 1.85+ (Edition 2024)
- Standard Linux toolchain (`cargo`, `rustfmt`, `clippy`)

Run all checks locally (hermetic — tests use a mocked `SysRoot` in `tempfile::TempDir` and never touch live hardware):

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

## Non-Negotiable Safety Invariants

Because `ghelper-rs` performs privileged PCIe and firmware operations, every pull request must preserve these invariants:

1. **Strict Eco teardown order (`src/gpu.rs`):**
   - Refuse Eco mode if `gpu_mux_mode == 0` (Ultimate MUX).
   - Hold an exclusive `flock` on `/run/ghelper.lock` for the entire transition.
   - Stop `nvidia-powerd.service` and `nvidia-persistenced.service` **before** scanning `/proc` for active dGPU users.
   - Never signal protected display servers, Wayland compositors, or display managers (`PROTECTED` in `src/proc_gpu.rs`).
   - Verify `/proc/modules` has zero `nvidia*` modules loaded **before** writing to PCI `remove` or `dgpu_disable`.
2. **Zero D3cold wakeups (`src/status.rs`, `src/sysfs.rs`):**
   - Never invoke `lspci`. Detect PCI devices exclusively from `/sys/bus/pci/devices/*/{vendor,class}`.
   - Only invoke `nvidia-smi` when `power/runtime_status == "active"`.
3. **Privilege boundaries (`src/cli.rs`, `src/config.rs`, `src/sysfs.rs`):**
   - When `geteuid() == 0`, always ignore `GHELPER_CONFIG` and `GHELPER_SYSFS_ROOT`, pin config to `/etc/ghelper/config.toml`, and never pass untrusted strings to a shell.
   - Keep `/etc/sudoers.d/ghelper` scoped strictly to `ghelper root *` — never grant `ghelper *`.
4. **Hermetic tests (`tests/integration_sysfs.rs`):**
   - Every hardware/sysfs/proc feature must be testable against a mock `SysRoot` without requiring root or an ASUS laptop.

## Submitting a Pull Request

1. Fork the repository and create a topic branch.
2. Add or update hermetic tests in `tests/integration_sysfs.rs` for any behavioral change.
3. Ensure `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --locked` pass.
4. Open a pull request describing your change and, if tested on real hardware, note your laptop model, kernel version, and `asusd` version.
