# wgpu-weld

Ship Chromium inside a `wgpu` app. The [`welding`](welding/) crate runs the
Chromium Embedded Framework (CEF) off screen and delivers each painted page as
a texture on the host's own `wgpu` device. GPU sharing is used where the
platform allows it and CPU pixels otherwise. Input, navigation, cookies,
script results, downloads, popups, touch, drag and drop, PDF printing and the
Chrome DevTools Protocol go back through the same producer. Use it when every
user should get the same Chromium regardless of platform.

| Platform | GPU frames | CPU frames | Sandbox |
| --- | --- | --- | --- |
| Windows | D3D11 copy into a DX12 shared texture | Yes | Via CEF's bootstrap bundle |
| macOS | IOSurface into Metal | Yes | Chromium sandbox; `.app` bundle with helper |
| Linux | DMA-BUF into Vulkan, copied by the driver first | Yes | Chromium sandbox |

`welding` 0.15 accepts CEF 154 through 156 and supports `wgpu` 28, 29 and 30
(default). Without the `cef-runtime` feature it builds with no CEF download.

```toml
[dependencies]
welding = { version = "0.15", features = ["cef-runtime"] }
```

```rust,ignore
use welding::{
    CefRuntime, CefRuntimeConfig, CefSandboxMode, CefSurfaceConfig, CefSurfaceProducer,
    HostWgpuContext, PlatformCefConfig, PlatformCefProducer,
};

fn main() {
    let sandbox = CefSandboxMode::default();
    // CEF re-runs this binary for its helper processes; let those exit here.
    if let Some(code) = CefRuntime::execute_process_from(cef_path.as_ref(), sandbox).unwrap() {
        std::process::exit(code);
    }
    let runtime = CefRuntime::initialize(CefRuntimeConfig::new(&cef_path, sandbox)).unwrap();

    // Linux and macOS shown; on Windows `new` also takes &host_ctx.
    let surface = CefSurfaceConfig { initial_url: "https://example.com".into(), ..Default::default() };
    let mut producer = PlatformCefProducer::new(&runtime, PlatformCefConfig { surface }).unwrap();

    // Each tick:
    runtime.do_message_loop_work();
    if let Some(frame) = producer.acquire_frame(&host_ctx).unwrap() {
        // frame.texture lives on your wgpu device.
    }
}
```

Set the source transfer with `new_with_transfer` (`PreferGpu`, `GpuOnly`,
`CpuOnly`); strict modes report failure instead of switching. To see a page
first, run a demo: [See a page](#see-a-page).

## Known limits

- The app must ship the matching CEF runtime, and the binary must hand CEF's
  helper processes back to CEF at the top of `main`.
- Sandboxed Windows runs need CEF's bootstrap bundle; the plain executable only
  supports the unsandboxed mode, which is for trusted content.
- CEF's native DevTools window is refused on every platform because it crashes
  off-screen browsers; use the DevTools Protocol API instead.
- On Linux, CEF buffers are not assumed linear: the driver copies each frame
  before import, and direct Vulkan import needs `wgpu` 30 and a device from
  `build_dmabuf_capable_device`. A renderer crash is not reported to the host,
  and printing is unavailable (CEF expects the app to supply printer UI).
- Hardware checks run on a private fleet (Windows/NVIDIA, Fedora on Intel and
  AMD, Intel and Apple Silicon Macs); there is no public CI.

Release-by-release receipts and the parity record are under
[Status and history](#status-and-history).

## See a page

From the repository root, use Rust with a native C/C++ toolchain, CMake and
Ninja on your PATH. The first build downloads the matching CEF runtime.
Sandboxing is the default. Windows uses the bootstrap bundle. On Linux,
run as a normal user in a graphical session with Chromium sandbox support.

For Linux CEF builds, install a C compiler, pkg-config, and development
headers for GBM, EGL and GLES. For example, on Ubuntu these are
`build-essential pkg-config libgbm-dev libegl-dev libgles-dev`.

```powershell
cargo run -p demo-weld-win --bin bundle-demo-weld-win -- target\bundle\demo-weld-win
.\target\bundle\demo-weld-win\demo-weld-win.exe
```

```sh
cargo run -p demo-weld-linux
```

macOS requires the bundled `.app` and helper executable:

```sh
cargo run -p demo-weld-mac --bin bundle-demo-weld-mac
open target/bundle/demo-weld-mac.app
```

The demo opens `https://example.com` by default; set `WELD_URL` to another
page. On all three platforms, set `WELD_FRAME_TRANSFER` to `gpu-only`,
`cpu-only`, or `prefer-gpu` (the default). A strict mode reports failure
instead of silently switching. `WELD_SANDBOX=unsandboxed` is an explicit
opt-out for trusted content.
The Windows direct executable only supports that opt-out; use the bundle for
sandboxed Windows runs.

First, a note:

With the first release of this CEF webview embedder, I would like to quickly
identify my goals.

1) I was shocked this didn't exist, and that wgpu contexts didn't have an easy
webview embedding/import solution. An attempt beats zero attempts, so I thought 
I'd try it from a few angles: embedding servo (the first path), embedding 
system webviews (the second path), and finally, embedding CEF. Ironically,
weld's seen the first release of the stack.

2) I wanna git gud with Rust, AI, and web technologies. This seemed a worthy project.

3) I have a prototype browser in my stack called turnstone. I would like users
to be able to switch between servo, chromium, the system webview, and the nascent 
native genet web engine, which will offer static->scripted->fullweb render tiers.
The real advantage is being able to choose the right engine for your platform!

4) A big thing I'm pursuing is a unified wgpu device: same version, 
same device, to make sharing textures easy. Controlling the embedding lib
allows me to ensure that happens.

Platform claims below are limited to named receipts. The private fleet gate is
invoked with `python3 scripts/ci.py` on Windows, macOS, and Linux; headed GPU
qualification remains tied to the host and device named in each receipt.

## Status and history

Weld Chromium Embedded Framework (CEF) rendered output into wgpu-importable
GPU textures via CEF's accelerated off-screen rendering. The
[`welding`](welding/) library bundles Chromium through CEF and routes its
paint output into host-owned wgpu textures, so an app can render live web
content inside its own pipeline. It is the CEF sibling of
[`wgpu-scry`](https://github.com/merely-made/wgpu-scry) (system webviews)
and [`wgpu-graft`](https://github.com/merely-made/wgpu-graft) (Servo, plus
the shared `grafting` interop core).

## Status (2026-12-06)

`welding` 0.15.1 is published on crates.io (MPL-2.0). It refuses CEF's unsafe
native DevTools window on every platform while preserving the supported CDP
path. Per-platform detail, and the difference between "verified on that
hardware" and "implemented but not yet run there", is in
[`welding/README.md`](welding/README.md).

0.15.1 accepts `cef >=154.5.0, <157.0.0`. With CEF
`156.7.0+156.0.31`, the sandboxed Windows demo rendered its test page and
matched all 4,096 sampled pixels. The library tests also ran on an Intel Mac
(macOS 15.8). These are distinct from the full-frame tearing checks.

On Linux, a CEF 156 buffer with an unspecified layout is **not** necessarily
linear. A center-only sample passed on AMD while the full 1280×800 image
had 30,724 black pixels, 30,722 outside the expected marker. A callback-time
GPU copy through the driver
preserved the full page and passed a 90-frame alternating-color test on the
same machine. 0.15.1 implements that copy and a CPU fallback;
both strict modes passed the full-page check on AMD. Removing EGL forced the
default onto CPU pixels, while GPU-only reported an error as requested.
These results are for 0.15.1, not 0.15.0.

0.15.0 was
qualified on CEF 154 (`154.5.0+154.0.34`, Chromium `154.0.8037.98`) on Windows,
with receipts in `docs/receipts/cef154_windows_20261007/`; older CEF 151
hardware receipts below retain their original scope. The native
DevTools-window refusal and sandbox policy remain unchanged.

All three native wrappers delegate to registry `grafting` 0.6.2. Welding
keeps CEF's callback
lifetime, copy/retain, modifier fallback, and synchronization policy; Graft
owns D3D12, Metal, and Vulkan resource registration with wgpu through owned,
value-consuming frame APIs. After a resource is handed to Graft, hosts do not
manually close its handle or file descriptor. Platform demo builds are part of
the private fleet gate rather than optional examples.

0.12.0 is the first release where accelerated GPU import works on every
desktop platform reachable for testing. Linux had only ever worked on
Intel/Mesa; AMD/RADV was refused until wgpu 30 supplied the extension that
case needs. NVIDIA/DX12 and AMD/RADV were exercised in separate, explicit
native hardware runs; the private `scripts/ci.py` gate builds the platform demo
and tests the library, but does not launch headed GPU or parity batteries.

0.12.0 shipped against CEF 147. Releases from 0.12.1 use CEF 151; the 0.13.0
lock resolves `cef` 151.8.0+151.3.24. That line also drops the last split in
the dependency graph: CEF's optional importer brought an unused `wgpu 29`
implementation into the graph. Weld now uses the CEF callback bindings without
enabling that importer, and the workspace's default graph remains on wgpu 30.
The library compiles unchanged on all three platforms. The historical
verification tables name the CEF build each battery actually measured.

A parity battery was run on all three platforms on 2026-08-12 (Windows 11,
macOS 15.7 on an Intel iMac, macOS 26.5 on an Apple Silicon M4 iMac, Fedora
on an AMD ThinkPad). Input, cursor, HiDPI, navigation, console, cookies,
script results and command-line switches were verified on every one. These
results are historical hardware evidence, not checks run by `scripts/ci.py`.
The CEF 151 DevTools-window regression, RADV crash-notification gap, and Intel
native-menu popup difference remain host-specific historical caveats.

The last three untested rows were then taken the same evening, and two of them
turned out not to work. `set_visible` is verified on Windows and macOS, with
painting stopping exactly while hidden. CEF 151's native DevTools window
crashes accelerated windowless browsers on Windows and Linux; macOS remains
refused after its CEF 148 crash. All producers now refuse that unsafe call and
expose the supported CDP path instead. IME composition was delivering nothing
at all; it is fixed and verified on all three platforms. `welding/README.md`
carries the evidence for each.

The IME bug is worth knowing about if you call CEF's C API from anywhere:
`replacement_range` must be a real pointer. CEF's own C++ wrapper takes it by
reference and therefore always passes one, so non-null is the C API's contract,
and libcef's generated entry point verifies it and returns early on NULL --
silently, in a release build. Passing null does not fail, it just drops the
call before any CEF code runs.

- All three platform import lanes have historical hardware verification:
  Windows (D3D11
  copy, D3D12 shared handle via Graft, into wgpu), Linux (DMABUF via Graft's
  Vulkan external-memory import, Fedora 44 on Intel/Mesa and on AMD
  Renoir/RADV), macOS (IOSurface to Metal texture, then Graft, on both Intel
  and Apple Silicon).
  Direct Vulkan import needs an explicit DRM layout and a host device
  created with `build_dmabuf_capable_device`. Row 30 can register the
  foreign image state; rows 28 and 29 compile but refuse this runtime path.
  Even on row 30, do not treat CEF's unspecified layout as linear. See the
  CEF 156 full-page result above.
- The capability probe reports honestly as of the 2026-08-10 truth pass: a
  unit test pins every "Supported" claim to a real handler.
- Popup widget surfaces (`<select>` dropdowns and similar) render via a
  separate `acquire_popup` surface: verified on Windows and on macOS 26
  (Apple Silicon). On macOS 15.7 (Intel) Chromium used a native menu and no
  popup was ever delivered, so the behaviour differs by macOS generation. On
  Linux the dropdown opens and reports its geometry. The documented RADV parity
  procedure requires the `imported popup` receipt; this is a separate headed
  hardware run, not part of the private build gate.
- HiDPI is honoured (`scale_factor` plus a live `set_scale_factor`): sizes and
  coordinates stay physical, and CEF is told how many make one CSS pixel.
  Verified on all three by forcing a 2x scale on a 1x panel and having the page
  report its own `devicePixelRatio` and `innerWidth`, and on real 2x hardware
  (M4 iMac, no override): `dpr=2, innerWidth=640` in a 1280-wide window.
- Cursor shape, IME composition, and visibility are reported to the host.
  Cursor changes are verified on all three platforms, by clicking a known
  element and reading back the shape CEF asked for.
- Cookies and script results are asynchronous. The caller supplies a
  `WebRequestId`, and completions join navigation and page messages in one
  ordered `poll_web_event` stream. An accepted request settles exactly once;
  a synchronous error means it was not accepted.
- A dead renderer is survivable: `ContentProcessTerminated` now carries CEF's
  termination status, and `request_repaint()` is the nudge that gets the
  replacement renderer painting again (navigating alone leaves the host on its
  pre-crash frame). Verified on Windows and macOS by crashing on purpose and
  counting frames imported afterwards, 0 without the recovery and non-zero
  with. On Linux the crash never reaches the host at all; see the footnote in
  `welding/README.md`.
- The Chrome DevTools Protocol is exposed directly
  (`send_devtools_message` / `poll_devtools_message`), opt-in because CDP is
  chatty, with a bounded queue that counts what it drops rather than growing
  behind a host that stopped reading.
- Chromium command-line switches are reachable through
  `CefRuntimeConfig::command_line_switches`, for the many behaviours with no
  CEF API.
- Three runnable demos (`demo-weld-win`, `demo-weld-linux`,
  `demo-weld-mac`); the macOS demo ships a CEF helper binary, an `.app`
  bundler, and unattended pixel-readback validation. All three take the same
  environment knobs and can script a click, a wheel scroll and a keypress, so
  the input path is provable without a human at the keyboard. The private fleet
  gate runs `python3 scripts/ci.py` on Windows, macOS, and Linux. It verifies
  dependency sources and wgpu-major rows, runs welding tests, and builds the
  matching demo; headed parity and GPU receipts are separate runs.
- Without the `cef-runtime` feature the library compiles with no CEF
  distribution; producer constructors return a pending-wiring error, and the
  capability probe reports the CEF-backed browser features as unsupported.

Plan (open work in `design_docs/2026-11-01_producer_gates_plan.md`; the
2026-08-10 parity plan is archived under `design_docs/archive_docs/2026-11-01/`):
W1 through W6 have
landed. W7 is done bar one row: downloads, permission requests, and context
menus are verified on all three platforms; `GetAuthCredentials` is wired and
answerable but CEF has never been observed to call it. W8's code is complete:
host/page drag-drop, direct touch, correlated PNG snapshots, and one CEF
`RequestContext` per producer are verified on all three. System printing reaches CEF's native
dialog on Windows, is wired on macOS, and explicitly reports unavailable on
Linux, where CEF requires an embedder-owned printer UI and spooler. W9, the
Chrome DevTools Protocol, is done and verified on all three: its unwrapped JSON wire format lets
an existing CDP client drive an off-screen browser.

## Use

For wgpu hosts that ship Chromium with their app, four constraints
govern every consumer (details in [`welding/README.md`](welding/README.md)):

1. CEF re-executes the host binary for its subprocesses on Linux: call
   `CefRuntime::execute_process_from(..., sandbox)` first thing in `main()`
   and exit if it returns an exit code.
2. Sandboxing is the default policy. Pass the same `CefSandboxMode::default()`
   value to the process entry point and `CefRuntimeConfig::new`. `CefSandboxMode::Sandboxed` uses
   Chromium's sandbox on Linux and macOS; the macOS helper must enter through
  `CefRuntime::try_run_subprocess`. Windows sandboxing enters a client DLL
   through CEF's bootstrap executable and borrows its
   `CefWindowsSandboxContext`; the ordinary executable path rejects that mode.
   The fallback `UnsandboxedTrustedContent` mode is for trusted content.
3. CEF may repaint its source as soon as the paint callback returns.
   `welding` snapshots it before returning: a shared D3D texture on Windows,
   a host Metal texture on macOS, or a driver-copied DMA-BUF on Linux.
   Choose `FrameTransfer::GpuOnly` to require GPU transfer, `CpuOnly` to
   require CPU pixels, or the default `PreferGpu` to allow CPU fallback.
4. Ship the matching CEF runtime with the app. The demo bundlers use the
   distribution downloaded by Cargo unless you provide your own `CEF_PATH`.

The library defaults to wgpu 30 and also carries `wgpu-29` and `wgpu-28`.
Select 29 or 28 with default features disabled; combine `cef-runtime` with
the same feature list when building the real Chromium integration. The
default row changed from 29 to 30 in 0.11.0, so a consumer taking default
features moves major with it.

```toml
[dependencies]
welding = "0.15.1"

# or pin an older row:
# welding = { version = "0.15.1", default-features = false, features = ["wgpu-29"] }
```

```sh
cargo check -p welding                          # no CEF needed
cargo check -p welding --features cef-runtime   # real integration

# Sandboxed Windows bundle and Linux demo
cargo run -p demo-weld-win --bin bundle-demo-weld-win -- target/bundle/demo-weld-win
target/bundle/demo-weld-win/demo-weld-win.exe
cargo run -p demo-weld-linux

# macOS needs the .app bundle
cargo run -p demo-weld-mac --bin bundle-demo-weld-mac
open target/bundle/demo-weld-mac.app
```

## License

MPL-2.0 ([LICENSE](LICENSE)).

## Local checks

Enable the commit checks with `prek install --allow-missing-config`; run
`prek run --all-files` alongside the existing local gates. Check definitions
live in `.pre-commit-config.yaml`, with source-size exclusions and exceptions
in `line-ceiling.toml`. Shared house style and rollout: `mere/design_docs/mere_docs/implementation_strategy/2026-10-30_house_style_plan.md`.
