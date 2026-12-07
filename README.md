# Veil Engine

> A real-time GPU filter engine for the Windows desktop. Captures the screen, runs HLSL compute shaders on it, and composites the result back through a transparent overlay window.

Veil Engine is built around a general-purpose filter pipeline. Screen protection is one filter shipped with it, not the whole product.

This is an independent implementation. It does not use any code released by the original authors.

## Status

Early-stage and experimental. Verified on Windows 11 only.

## Features

- **Real-time GPU pipeline.** Desktop capture, HLSL compute shaders, and overlay compositing run every frame on the GPU.
- **Pluggable filter architecture.** Filters are declared as bit flags in a TOML file and hot-reload every second.
- **Service mode.** An optional Windows service keeps the overlay alive across reboots and binds it to a Job Object so it never outlives the service.
- **Capture-safe.** The overlay window sets `WDA_EXCLUDEFROMCAPTURE`, so screen recorders and screen shares do not pick it up.
- **Shader precompilation.** Shaders can be compiled to DXBC ahead of time with `--precompile` for distribution.

## Built-in Filters

| Filter | Effect |
|---|---|
| Brightness | Multiply the captured frame by a level between 0.05 and 1.0. |
| Blur | Separable Gaussian blur with a configurable sigma. |
| Checkerboard | Alternating checkerboard cells with configurable grid size. |
| Pixel | Ordered dithering with a configurable block size. |

Filters combine. Any subset can be enabled at the same time.

## Build

Requires Rust 1.85 or newer, Windows 10 or newer, and a GPU with D3D11 support.

```powershell
cargo build --release
```

This produces two binaries:

- `target/release/eyeshield_native.exe` — the overlay process.
- `target/release/eyeshield_service.exe` — the Windows service wrapper.

## Run

Start the overlay directly:

```powershell
.\target\release\eyeshield_native.exe
```

Or install the service for auto-start and supervision:

```powershell
powershell -Verb RunAs -File install-service.ps1
```

The install script lives in the deployment directory and requires elevated (Administrator) privileges.

## Configuration

Runtime configuration lives at `%LOCALAPPDATA%\EyeShield\config.toml`. The overlay polls the file every second and hot-reloads on change without a restart.

```toml
[brightness]
enabled = true
level = 0.66

[blur]
enabled = false
sigma = 8

[checkerboard]
enabled = false
grid = 1

[pixel]
enabled = false
size = 2
```

## Hotkeys

- `Ctrl+Alt+F` — toggle all filters on or off.
- `Ctrl+Alt+B` — cycle brightness presets.
- `Ctrl+Alt+Q` — exit the overlay.

## Logging

The overlay writes to `%LOCALAPPDATA%\EyeShield\overlay.log`. The log rotates at 2 MB.

## Anti-Shoulder-Surfing Filter

Veil Engine ships a screen-protection filter based on the Eye-Shield algorithm. The idea is to add a carefully crafted pattern to the screen so that a viewer sitting close sees a normal image, while a viewer farther away sees a blurred version.

The implementation captures each frame, blurs it into a target, and composites the two through a checkerboard mask. Cells in one phase show the original pixel; cells in the other phase show a value derived from both the original and the blurred target. At close range the eye resolves individual cells and reads the original image. At longer range the cells average together and the viewer sees only the blurred target.

This filter is off by default. Enable the `checkerboard` and `blur` filters in the config file to turn it on.

## License

This project is licensed under Apache-2.0. See `LICENSE`.

## References

The anti-shoulder-surfing filter is based on the following publication. The algorithm described there may fall within the claims of US Patent 12,792,787 B2, assigned to the University of Michigan. This repository makes no determination of patent validity and provides no legal advice. Before redistributing or using this filter commercially, perform your own freedom-to-operate analysis or contact the University of Michigan Office of Technology Transfer.

```bibtex
@inproceedings{tang2023eyeshield,
  title     = {Eye-Shield: Real-Time Protection of Mobile Device Screen Information from Shoulder Surfing},
  author    = {Tang, Brian and Shin, Kang G.},
  booktitle = {32nd USENIX Security Symposium (USENIX Security 23)},
  year      = {2023},
  url       = {https://www.usenix.org/conference/usenixsecurity23/presentation/tang}
}
```
