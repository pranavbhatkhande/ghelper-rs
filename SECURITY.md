# Security Policy

## Privilege Model

`ghelper-rs` separates unprivileged commands from privileged hardware actions:

- Most controls (platform profiles, PPT limits, battery charge limit, panel overdrive, boot sound, fan curves) talk directly to `asusd` and `power-profiles-daemon` over system D-Bus without `sudo`.
- Hardware power/PCI/CPU-boost transitions run through the hidden `ghelper root <subcommand>` entrypoint, scoped in `/etc/sudoers.d/ghelper` to only `/usr/local/bin/ghelper root *` (or `/usr/bin/ghelper root *` for distro packages).
- Inside `ghelper root`:
  - Arguments are parsed against a closed `clap` enum (`RootCmd`) with strict validation.
  - `GHELPER_CONFIG` and `GHELPER_SYSFS_ROOT` environment overrides are ignored whenever `geteuid() == 0`.
  - Configuration writes are pinned to `/etc/ghelper/config.toml` via atomic temp-file + `fsync` + `rename`.
  - External commands are invoked via absolute `/usr/bin/*` paths without invoking a shell.
  - Concurrent GPU/power transitions are serialized via an exclusive `flock` on `/run/ghelper.lock`.

## Reporting a Vulnerability

If you discover a privilege escalation issue, command injection, unsafe sudoers interaction, or hardware-safety flaw, please report it responsibly by opening a private security advisory on GitHub (Security → Advisories → Report a vulnerability) or emailing `pranavbhatkhande@gmail.com`.

Please include:
- A description of the issue and affected component
- Steps to reproduce or a proof of concept
- Any suggested fix or mitigation
