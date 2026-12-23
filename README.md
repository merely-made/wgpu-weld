# wgpu-weld

Experimental Chromium Embedded Framework (CEF) adapter for `wgpu` hosts. The
[`welding`](welding/) library drives CEF's accelerated off-screen rendering and
imports painted output into host-owned `wgpu` textures (with CPU fallback),
sitting beside [`wgpu-scry`](https://github.com/merely-made/wgpu-scry) (system
webviews), [`wgpu-graft`](https://github.com/merely-made/wgpu-graft) (Servo and
the shared `grafting` native texture importer), and
[`wgpu-cue`](https://github.com/merely-made/wgpu-cue) (common host controls).

First, a note on goals from the initial release:

1. I was surprised `wgpu` contexts lacked a straightforward webview texture
   import path, so I tried three angles: Servo (`wgpu-graft`), system webviews
   (`wgpu-scry`), and CEF (`wgpu-weld`). Ironically, Weld reached its first
   release ahead of the rest of the stack.
2. I want to learn Rust, AI-assisted workflows, and web internals on concrete
   engineering problems.
3. In my experimental browser [Turnstone](https://github.com/merely-made/turnstone),
   I want to switch per page or origin between Genet's native document/scripted
   lanes, Servo, system webviews, and Chromium.
4. Keeping one unified `wgpu` version and device up and down the stack makes
   sharing GPU textures practical.

## Status

`welding` 0.15.1 is published on crates.io (`cef >=154.5.0, <157.0.0`, tested
against CEF 156; `grafting` 0.7; `wgpu` 30 by default with `wgpu-29` and
`wgpu-28` features). Per-platform details live in
[`welding/README.md`](welding/README.md) and active plans in
[`design_docs/DOC_README.md`](design_docs/DOC_README.md).

- **Frame transfer:** Windows copies to a shared D3D texture imported into DX12
  via Graft; macOS copies IOSurface output to a Metal texture imported via
  Graft; Linux copies CEF DMA-BUFs through the GPU driver into Vulkan via Graft
  (avoiding non-linear modifier artifacts on AMD/RADV) or falls back to CPU
  pixels. Select `FrameTransfer::{PreferGpu, GpuOnly, CpuOnly}`.
- **Browser surface:** supports input, HiDPI (`scale_factor` /
  `set_scale_factor`), cursor shapes, IME composition (`replacement_range`
  enforced non-null for CEF's C ABI), popup surfaces (`acquire_popup`), async
  cookies and script evaluation, `window.ipc.postMessage`, downloads, touch,
  drag-drop, renderer crash recovery (`ContentProcessTerminated` +
  `request_repaint()`), and direct Chrome DevTools Protocol queues
  (`send_devtools_message` / `poll_devtools_message`). CEF's crash-prone native
  DevTools window is refused on all platforms.
- Without `cef-runtime`, `welding` compiles with zero CEF binary distribution
  for host type-checking.

## Build and run demos

Requires Rust plus a C/C++ toolchain, CMake, and Ninja (on Debian/Ubuntu, add
`pkg-config libgbm-dev libegl-dev libgles-dev`). The first `cef-runtime` build
downloads the matching CEF distribution unless `CEF_PATH` points to one.
Sandboxing is on by default (`WELD_SANDBOX=unsandboxed` opts out for trusted
content; `WELD_URL` and `WELD_FRAME_TRANSFER` configure the demo).

```powershell
# Windows (sandboxed run uses the bootstrap bundle)
cargo run -p demo-weld-win --bin bundle-demo-weld-win -- target\bundle\demo-weld-win
.\target\bundle\demo-weld-win\demo-weld-win.exe
```

```sh
# Linux
cargo run -p demo-weld-linux

# macOS (.app bundle with CEF helper binary)
cargo run -p demo-weld-mac --bin bundle-demo-weld-mac
open target/bundle/demo-weld-mac.app
```

## Embedding constraints

1. **Subprocesses:** call `CefRuntime::execute_process_from(..., sandbox)` at
   the top of `main()` on Linux (macOS helpers enter `try_run_subprocess`;
   sandboxed Windows hosts enter through CEF's bootstrap DLL).
2. **Sandbox parity:** pass the same `CefSandboxMode` to process startup and
   `CefRuntimeConfig::new`.
3. **Callback lifetime:** CEF reuses paint buffers once the callback returns;
   `welding` snapshots frames before returning under the chosen `FrameTransfer`.
4. **wgpu row:** match the host's `wgpu` major (`welding = "0.15.1"` for wgpu
   30, or `default-features = false, features = ["wgpu-29", "cef-runtime"]`).

Run local gates with `python3 scripts/ci.py` and `prek run --all-files`.

## License

MPL-2.0 ([`LICENSE`](LICENSE)).

---

*This readme is periodically refreshed with an automated workflow. I edit as needed but take it with a grain of salt!*
