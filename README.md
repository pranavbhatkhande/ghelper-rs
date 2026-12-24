# ghelper-rs

Linux G-Helper CLI and privileged GPU/power controller for ASUS ROG laptops, written in Rust.

Targets the ASUS ROG Zephyrus G14 (`GA403WR`) on Omarchy, and auto-detects NVIDIA PCI addresses and ASUS sysfs attributes on other ROG machines.

## Build

```bash
cargo build --release
```

The binary is `target/release/ghelper`.

## Usage

```text
ghelper [status [--json]]
ghelper gpu <status|optimized [--force]|eco [--force]|standard|ultimate [--reboot]|apps|kill|apply>
ghelper run <cmd...>
ghelper profile [get|silent|quiet|balanced|turbo|performance|next]
ghelper boost [status|on|off]
ghelper ppt [status|spl <W>|sppt <W>|fppt <W>|nv-temp <C>]
ghelper battery [status|limit <20-100>|oneshot [pct]]
ghelper refresh [status|60|120]
ghelper overdrive [status|on|off]
ghelper kbd [status|off|low|med|high|next|prev|effect <static|breathe|rainbow|pulse|comet>]
ghelper slash [status|list|on|off|brightness <0-255>|mode <name>]
ghelper boot-sound [status|on|off]
ghelper fan [status|default|preset <silent|balanced|performance|auto>]
ghelper auto [status|refresh <on|off>|overdrive <on|off>|boost <on|off>]
```

Privileged transitions go through `ghelper root <action>` (hidden from `--help`).

## Install

Packaging lives in `packaging/`. Review the files, then run `packaging/install.sh` as root only after an audit. Do not install automatically.

`ghelper status` reads PCI runtime state first and calls `nvidia-smi` only when the dGPU is active, so a D3cold-suspended GPU stays asleep.

## Config

Default path: `/etc/ghelper/config.toml`.

```toml
gpu_mode = "optimized"

[battery]

[ac]
```

Only `gpu_mode` is set by default. Per-power-state fields (`refresh_hz`, `overdrive`, `boost`, `profile`, `fan_preset`, `slash_mode`) stay unset unless configured.
