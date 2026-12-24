# Changelog

All notable changes to `ghelper-rs` will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-24

### Added
- Single-binary Rust CLI (`ghelper`) and interactive `ratatui` TUI (`ghelper tui`, including `--persistent` Hyprland scratchpad mode) for ASUS ROG laptops on Linux.
- Live **Eco ↔ Standard** NVIDIA dGPU switching without logout or reboot, plus **Optimized** (auto AC/USB-C PD vs battery) and **Ultimate** (hardware MUX) modes.
- Zero-D3cold-wakeup telemetry via direct `/sys` and `/proc` reads and synchronous `zbus::blocking` D-Bus integration with `asusd` and `power-profiles-daemon`.
- Support for AMD (`k10temp`, `amdgpu`, `cpufreq/boost`) and Intel (`coretemp`, `i915`/`xe`, `intel_pstate/no_turbo`) ASUS ROG laptops, dynamic DMI model detection, and arbitrary panel refresh rates (`30–500 Hz`).
- Pure-Rust `/proc/<pid>/{fd,maps}` GPU process scanner protecting major Wayland compositors, X11, and display managers from forced termination.
- `ghelper run <cmd...>` GPU offload wrapper supporting `prime-run` with automatic fallback to standard NVIDIA PRIME offload environment variables.
- Packaging for source installs (`packaging/install.sh`, `packaging/uninstall.sh`), Arch Linux (`packaging/PKGBUILD`), udev AC/USB-C PD & NVIDIA seat rules, systemd boot/resume hooks, UWSM GPU isolation, and an Omarchy bar plugin.
- Hermetic integration test suite (`tests/integration_sysfs.rs`) and GitHub Actions CI.
- Licensed under the Zero-Clause BSD (`0BSD`) license.
