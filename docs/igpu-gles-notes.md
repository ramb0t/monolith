# Radeon 610M iGPU OpenGL ES Renderer — PoC Notes

Working proof-of-concept binary: [`src/bin/gl_poc.rs`](../src/bin/gl_poc.rs)

## Measured Comparison (Ryzen 9 9950X3D + Radeon 610M + RTX 3060)

Tested on `HDMI-A-3` (`480×1920@60Hz`, `rotation = 180°`, `brightness = 90%`), pinned to CCD1 (`taskset -c 15,31`):

| Metric | CPU `monolith` (dirty-band) | iGPU `gl_poc` (GLES2 shaders) |
|---|---:|---:|
| **Framerate** | 30→60 FPS (bars only) | **Locked 60.0 FPS full-screen** (1798 frames / 30 s) |
| **CPU (1 core, CCD1)** | ~0.25–1.3% | **~0.58%** (~0.018% of 32 threads) |
| **Memory (RSS)** | **37.3 MB** | **131.1 MB** (+94 MB for Mesa RadeonSI/ACO) |
| **iGPU Utilization** | 0% | **0%** (`<1%` busy on 2-CU RDNA2) |
| **SoC PPT Draw** | ~51–66 W | **54–75 W** (within idle noise floor) |
| **RTX 3060 Impact** | Zero | **Zero** |

## Key Technical Takeaways

- **Zero extra C headers or crates**: `libgbm.so.1`, `libEGL.so.1`, and `libGLESv2.so.2` load cleanly via `libloading` against `/dev/dri/by-path/pci-0000:11:00.0-card` (`EGL 1.5`, `radeonsi`, `raphael_mendocino`, `ACO`).
- **Config matching**: Matching `EGL_NATIVE_VISUAL_ID == GBM_FORMAT_XRGB8888` (`0x34325258`) avoids buffer format mismatches on `amdgpu` scanout.
- **Zero-cost transforms**: 180° portrait inversion and software brightness scaling happen inside the shader with zero extra memory bandwidth.
- **Why it works well here**: With 64 GB RAM, the ~95 MB Mesa RSS overhead is negligible (~0.15% of RAM), while offloading full-screen shaders to the otherwise idle Radeon 610M unlocks effects that would peg a CPU core in software — at **0.58% of one CCD1 core**.

## Ideas for Future Hybrid `monolith` GPU Mode

- **Pass 1 (Full-screen GPU shader at 60 FPS)**: Subtle domain-warped obsidian/teal aurora backdrop that gently responds to CPU/GPU load, frosted glassmorphism cards with glowing rims, analytical SDF optical bloom on gauges/bars/sparklines, and glowing 4×8 CCD0/CCD1 core matrix.
- **Pass 2 (Crisp UI / Text overlay)**: Keep `fontdue` glyph atlas or dirty-band RGBA texture uploaded only when text changes (1–4 Hz), alpha-blended cleanly on top in the same GL pass.
- **Keep existing safeguards**: CCD1 affinity (`CPUAffinity=15 31`), `Nice=15`, `CPUSchedulingPolicy=batch`, KWin GPU isolation (`KWIN_DRM_DEVICES`), and D-Bus `ScreenSaver` DPMS-off lock blanking (which stops `eglSwapBuffers` when locked → 0% GPU/CPU drain).

## Running the PoC Anytime

```bash
cargo build --release --bin gl_poc
systemctl --user stop monolith
taskset -c 15,31 ./target/release/gl_poc 0   # 0 = run until Ctrl-C, or pass seconds
systemctl --user start monolith
```
