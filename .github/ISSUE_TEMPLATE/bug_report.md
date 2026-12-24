---
name: Bug report
about: Report a bug, hardware quirk, or compatibility issue on your ASUS laptop
title: "[Bug]: "
labels: bug
---

## Hardware & Environment

- **Laptop model:** (e.g. ROG Zephyrus G14 GA403WR, G16 GU605, Strix G16)
- **CPU / iGPU:** (e.g. AMD Ryzen AI 9 HX 370, Intel Core Ultra 9 185H)
- **dGPU:** (e.g. NVIDIA RTX 5070 Ti Mobile)
- **Distro & Kernel:** (`uname -a`)
- **`asusd` / `asusctl` version:** (`asusctl --version`)
- **Compositor / Desktop:** (e.g. Hyprland, Sway, KDE Plasma, GNOME)
- **`ghelper` version:** (`ghelper --version`)

## Description

A clear description of what happened and what you expected.

## Steps to Reproduce

1. ...
2. ...

## Diagnostics

Please attach the output of:

```bash
ghelper status --json
```

If reporting a GPU switching issue, also include any error output from `ghelper gpu eco` / `ghelper gpu standard` or `journalctl -u ghelper-boot.service -n 50`.
