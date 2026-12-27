# Producer gates plan: Weld's remaining gates and capability tail

**Status (2026-12-16):** in progress. P1, P6 and P13 are done. P2 targets CEF
156 and lacks only the Intel iMac's rerun. P7 stays open: CEF 156 never calls
the auth handler. P9's page-to-host sender landed; its sync-seam item is open.
P11's custom URL schemes and popup policy landed and pass
their headed cases on Windows, Linux (AMD, XWayland) and macOS (M4);
cookie-change events closed, since CEF has no API for them, and `parent_window`
and the composited popup mode remain. `welding` 0.15.1 was published 2026-12-06.
P5's renderer-death item landed; its popup item imports on RADV with the pixel
readback still open.

**History:** 2026-11-01: cut from `2026-08-10_producer_parity_plan.md` and
`2026-05-14_cef_accelerated_osr_plan.md`, both archived whole in
`archive_docs/2026-11-01/`. Landed there: the OSR plan's four phases (Windows,
macOS, Linux import on Intel/Mesa and, since `0b0dc5f`, AMD/RADV on wgpu 30);
parity phases W1-W10 (honest probe, popup widget surfaces, HiDPI, cursor and
IME, cookies, the renderer-side `CefApp`, downloads, permissions and context
menus, find, zoom, print to PDF, touch, drag, PNG snapshot, per-producer
profiles, CDP, the ordered `poll_web_event` stream and owned native frames);
the Windows sandbox bootstrap (`61c3c05`); `background_color`; `welding` 0.15.0
published 2026-10-17 on CEF 154 (`154.5.0+154.0.34`), with the Windows CEF 154
qualification (locked check, 60 library tests, sandboxed DX12 pixel smoke); the
Linux headed-preflight repair committed (`5327970`, 2026-10-05). The GitHub
workflows were removed 2026-10-28 (`a32955a`), so every run link in the archived
plans is historical and gates live in local scripts and dated receipts. Open:
CEF 156 hardware parity (P2), RADV native preflight acceptance (P3), Wayland-native (P4, D1),
Linux import and renderer-death coverage (P5), auth (P7), input (P8), the page-to-host bridge and sync seam (P9), printing (P10),
the unimplemented host surfaces (P11) and hygiene (P12).

**For:** closing the distance between what `welding` implements and what has a
local, dated, per-platform receipt, so the public claim stays no wider than the
receipts, and finishing the capability tail the parity matrix still marks
partial or missing.

Not here:
- Turnstone consumer qualification of CEF 154 and Weld (coordinated consumer
  repin and host gates): owned in Turnstone,
  `turnstone/design_docs/2026-11-02_browser_surface_implementation_plan.md` and
  `turnstone/design_docs/2026-11-02_user_agent_taxonomy_plan.md`;
- published versions, package order, the Graft 0.7 / Scry 0.8 / Weld 0.15.1
  train (which also resolves `welding`'s `grafting` requirement, see Findings)
  and the registry-only four-host proof:
  `wgpu-graft/design_docs/2026-11-01_triplet_release_plan.md` (P2, P3);
- Scry's S2 (its matrix's unverified cells: win/mac IME observability, touch
  coverage, wk6 native input) and S4 (WebView2 CDP exposure): tracked in
  `wgpu-scry/docs/parity-matrix.md`, owned by wgpu-scry;
- Graft's G2 (explicit grafting feature selection; the adapter is now
  `grafting-servo`): owned by wgpu-graft;
- the neutral browser-surface contract and Mere's `welding-0-15` adapter:
  `mere/design_docs/inker_docs/research/2026-09-03_web_surface_contract_assessment.md`.

Receipts from this plan's runs go to
`archive_docs/receipts/2026-11-01_producer_gates_plan_receipts.md`, never into
this plan (DOC_POLICY section 8). Evidence that matters is a test in the
repository or a line in Findings.

**Keyword.** `producer_gates`: most of what remains is a gate (a receipt on a
named host, a local script that replaces a deleted workflow, or a probe flipped
together with its pin test), and each capability item below closes on the same
kind of evidence. `producer_parity` would describe the finished matrix, not the
remainder.

## Constraints

Carried from the archived plans and `DOC_README.md`:

- State the platform, path and measurement before calling a capability
  verified. A negative is evidence only with a positive control in the same run
  (a `LoadEnd` event, a known-good page, a frame count): three archived
  false negatives came from a demo's own instrument.
- `CefSurfaceCapabilities::probe` may not overstate. Every `Supported` is pinned
  by `probe_only_claims_what_is_wired` (`surface.rs:373`); a feature that lands
  flips its status and that test in one change.
- CEF's paint handles are callback-scoped, and CEF repaints the storage behind
  them. Weld copies the pixels before the callback returns (D3D11 shared
  texture on Windows, host Metal texture on macOS, owned DMA-BUF on Linux, or
  a CPU buffer, per D2) and exposes only those copies. A `CFRetain` or `dup(2)`
  of CEF's handle is not enough. After handoff to Graft the host does not close
  the handle or fd.
- Any CEF C API parameter that the C++ API takes by reference must be non-null;
  null buys a silent no-op. UI-thread-only getters (`zoom_level`,
  `ExecuteDevToolsMethod`'s id) read wrong off the UI thread, so verify from the
  page.
- CEF's native DevTools window stays refused on all three producers; the CDP
  path is the supported inspector basis.
- Keep browser policy in the host. Weld owns CEF adaptation and
  wgpu-importable frames, not an application's navigation or storage policy.
- A bounded queue may reject admission but must not silently discard an
  accepted result; identity survives asynchronous producer boundaries.
- Headed Linux preflights verify the runner-owned active Wayland session; never
  retain a logind session number as a hardware identity.
- A public API change after publication receives a new crate version.
- Hardware gates are local scripts with dated receipts. No agent runs more than
  three tasks at a time (Mark, 2026-10-06); the machines are shared.

## Phases

### P1. Local gate mechanism after CI removal

**Done 2026-12-16.** `a32955a` deleted five workflows. Their gates now live here:

| removed gate | where it runs now |
| --- | --- |
| rustfmt | `scripts/ci.py` |
| manifest policy (one `rust-version`) | `scripts/ci.py`, read from the manifests |
| wgpu 28/29/30 library matrix, three systems | `scripts/ci.py` on each fleet host, with clippy and tests on every row |
| MSRV library compile, with `cef-runtime` | `scripts/ci.py`, `cargo +<rust-version> check` on every row |
| three CEF demo builds | `scripts/ci.py`, with clippy |
| headed pixel fixture and parity battery | `scripts/parity-battery.sh`, run by hand on a logged-in host |
| per-host skip lists | `scripts/parity-skips.tsv`, with a reason per case |

Two things changed on purpose. Clippy denies every warning except the
missing-documentation and function-length lints, which the workspace still
reports as debt. The MSRV check does not deny warnings: an older compiler's
lints made the old lane fail without saying anything about support.

### P2. CEF 156 hardware parity on four hosts

Retargeted from CEF 154 on 2026-12-16, because `main` resolves CEF 156
(`cef` `156.7.0+156.0.31`).

Done when, on Windows (RTX 4060), the Fedora ThinkPad (AMD Renoir / RADV), the
M4 iMac and the Intel iMac: a fresh build of the committed source runs the
sandboxed pixel fixture to its pixel verdict, and the parity battery reaches
PASS or a listed SKIP on every case with no FAIL, with the popup behaviour
recorded per macOS generation. Receipts name the CEF build each host measured.
P3 still owns the Linux session preflight.

| host, CEF 156.0.31 | battery | date |
| --- | --- | --- |
| Windows 11, RTX 4060 | 24 pass | 2026-12-16 |
| macOS 26, M4 iMac | 24 pass, `<select>` popup included | 2026-12-16 |
| Fedora, AMD Renoir / RADV (XWayland) | 29 pass, print and page-message cases included | 2026-12-16 |
| macOS 15.8, Intel iMac | 14 pass, `popup` skipped, 3 fail | 2026-11-25, before `97bef6b` |

Open: the Intel iMac. Its three failures outlived the launcher at exit, and
`97bef6b` has since made the demo wait for the browser to close before shutting
CEF down. It needs a rerun from a logged-in `markik` desktop.

### P3. RADV native session-preflight acceptance as a local-script gate

The 2026-10-05 repair (`5327970`) replaced a stale logind session-ID assertion
with discovery of the runner's active Wayland session
(`scripts/assert-active-wayland-session.sh`), and `scripts/test-active-wayland-session.sh`
covers rotated-ID admission and inactive, X11, other-user, no-session,
query-failure and missing-property refusals. Eight mocked cases passed under Git
Bash on Windows. On 2026-12-16 the same cases passed on the ThinkPad, the
preflight accepted its live Wayland session, and the battery's `import` pixel
case passed straight after. The refusal control there (inactive or X11 session)
has not run.

Done when, on the ThinkPad in an active native Wayland session, the mocked test
passes natively, the preflight passes against the real session, and a CEF pixel
receipt passes immediately after it from a local script (not a workflow); and
the same preflight refuses when run from an inactive or X11 session on that
host (the positive control).

### P4. Wayland-native on Linux (D1)

`demo-weld-linux` runs through XWayland. Its module header
(`demo-weld-linux/src/main.rs:19`) says Wayland is not supported by the CEF
Linux DMABUF path, while `README.md:27`, `README.md:77` and `welding/README.md:79`
describe a RADV native-Wayland CI fixture. Per D1 the removed `radv-wayland`
jobs' parity passes are historical and the item is open.

Done when a local script launches `demo-weld-linux` natively on an active
Wayland session on RADV (preflight from P3 immediately before), and the receipt
names the windowing backend winit actually used and the ozone platform CEF's
Chromium used, with a positive control (the same script forced onto X11 reports
the other backend); the pixel fixture (`WELD_PIXEL_FIXTURE=1`,
`WELD_EXIT_AFTER_FRAMES`) reads back the expected pixels; Khronos validation
emits no VUID. Only then is the demo header corrected, and the three README
passages are made true to the receipts either way.

### P5. Linux import and renderer-death coverage

- **Linux popup re-measure (import seen 2026-12-16, pixels open).** The
  battery's `popup` case imported a 320x202 `<select>` popup at 0,80 on RADV,
  CEF 156, wgpu 30. Done when the popup's pixels are read back too.
- **`OnRenderProcessTerminated` on Linux.** Landed 2026-12-16. The zygote was
  not the cause: its `GetTerminationStatus` line is shutdown noise. After
  `chrome://crash` the renderer sat with `CoreDumping: 1` while the kernel
  walked V8's 1.4 TiB reservation into systemd-coredump, and Chromium hears of
  the death only once that ends. Sandboxed, it was still dumping after 82 s;
  unsandboxed, where V8 can mark the largest regions `MADV_DONTDUMP`, the
  callback came after 11 s. `welding/src/linux_cef/core_dumps.rs` sets
  `RLIMIT_CORE` to 1 in CEF children (or empties `coredump_filter` when the hard
  limit is 0). On the ThinkPad (RADV, CEF 156) the callback then arrived and
  frames resumed within the same second, sandboxed and unsandboxed and with a
  hard limit of 0. Controls: no recovery gave the event and no new frame;
  `WELD_CEF_CORE_DUMPS=1` brought the silence back. The battery's `crash` case
  runs on RADV and now requires a frame after the recovery. Logs are on the
  ThinkPad in `Code/testing/wgpu-weld/linux-crash/`.
- **NVIDIA proprietary on Linux.** CEF issue 3687 reported DMABUF plus Vulkan
  not viable. Done when a receipt exists on an NVIDIA proprietary Linux host, or
  the claim is recorded as dropped because no host is available (Q8).
- **Disjoint multi-plane DMA-BUF and non-RGBA formats.** Graft returns
  `VulkanDisjointDmabufNotSupported`; Weld accepts only shared-buffer
  BGRA8/RGBA8. Done when a real CEF frame in such a layout is observed and
  handled (import or typed refusal with a test), or a run records that CEF 154
  never produces one on the verified GPUs.

### P6. wgpu-28 on hardware

**Done 2026-12-16 (D6).** The row stays. It compiles, passes clippy and runs the
library tests on every fleet host through `scripts/ci.py`. No headed import has
run on it, and `welding/README.md`'s row table says so. `wgpu-29` retains live
DX12 and Metal receipts only.

### P7. Auth challenges (W7b)

`GetAuthCredentials` is registered on all three producers with the whole answer
path (`answer_auth`, `cancel_auth`) behind it, and CEF has never been seen to
call it: a probe counted zero invocations against a top-level 401 that Chromium
failed with `ERR_INVALID_AUTH_CREDENTIALS`, with and without the Alloy runtime
style, on CEF 147.

Re-measured 2026-12-16 on CEF 156, Windows: no call for a top-level 401, a 401
on a fetch, a 401 on an iframe, or a proxy 407 (Findings). The probe stays
`Partial` and its reason names CEF 156.

Done when an `answer_auth` round trip reaches the page (page-reported status) on
all three producers and the probe flips to `Supported` with its pin test, by
whatever CEF route can deliver the challenge, or the plan records that none can.
`testing/auth_probe_server.py` serves the challenges.

### P8. Input: pen and macOS parity

- **Pen.** `ContactDevice::Pen` reaches CEF as `PointerType::PEN` through
  `send_touch_input` (`drag.rs:76`), but no receipt exists and
  `welding/README.md:197` still says pen is unmodelled. Done when a scripted pen
  contact reaches the page with `pointerType` reported as `pen` on all three
  platforms (page-reported, with a touch control in the same run), and the README
  and matrix row agree.
- **macOS input parity.** CEF consumes `NSEvent`s winit would otherwise see
  (`demo-weld-mac/README.md:51`), so forwarding is thinner than on Windows and
  Linux. Done when real (non-synthetic) pointer, wheel and key events reach the
  DOM through the host path on the Intel and M4 iMacs with page-reported
  receipts, or the structural limit is characterised event by event and the
  README line made specific.

### P9. Page-to-host bridge and the explicit sync seam

- **Renderer-side `weld.message` sender (done 2026-12-16, see Progress).** The browser-side handlers
  (`windows_cef/cef_backed.rs:475`, `linux_cef/cef_backed.rs:310`,
  `macos_cef/cef_backed.rs:285`) turn a `weld.message` process message into
  `CefSurfaceEvent::WebMessage`, but the only renderer-to-browser sender in
  `welding/src` is the script-result reply (`app.rs:176`), so the page-to-host
  direction has no sender. Done when a page can post a message that arrives as
  an ordered `WebMessage` event on all three platforms (a V8 binding in the
  renderer `CefApp`, page-reported send, host-reported receipt), or the plan
  records that the direction is deliberately CDP-only and the matrix row says so.
- **Explicit sync seam (G3, matrix row 97).** Decide between adopting Graft's
  synchronizer path for CEF frames and documenting why the callback-time copy
  (Windows) and retained-IOSurface aliasing (macOS) make implicit sync correct.
  Done when the decision is recorded in Findings with a measurement (an animating
  page imported for a bounded run with per-frame pixel readback and no torn or
  stale frame, on DX12 and Metal), or an adopted path has receipts.

### P10. Printing

- **macOS printer output.** Only Windows has a physical-output receipt (Brother
  queue, job `Complete`, PrintService event 307). Since 2026-12-16 the probe
  reports `Partial` on macOS, with its pin test. Done when a macOS print job
  reaches a printer or a print-to-file queue with a receipt and the probe flips
  back to `Supported`.
- **Linux print. Done 2026-12-16** (Q2: build). `welding` implements
  `CefPrintHandler` (`welding/src/linux_cef/print.rs`); the host supplies the
  dialog and the spooler through `PrintRequested`, `PrintJobReady` and
  `PrintEnded`. The probe reports `Partial` on Linux, with its pin test.

### P11. Unimplemented host surfaces

Each lands with its probe field and pin test.

- **Cookie-change events (closed 2026-12-16, no CEF API).** Probe `Unsupported` (`surface.rs:287`); the matrix
  records only N. Done when CEF 154 is checked for any change hook and the
  result recorded, then either a script-written cookie yields exactly one event
  carrying the cookie on all three, or the probe's reason names the missing CEF
  API.
- **Custom URL schemes (landed 2026-12-16).** No scheme handler factory exists in `welding/src` and
  the probe has no field for it. Done when a host registers a scheme through the
  shared `CefApp` (both processes) and a page fetch of it returns the host's
  body in the DOM on all three, with the host reply respecting the callback-thread
  constraint that shaped cookies and downloads; or the plan records the design
  conflict.
- **Popup-browser policy (landed 2026-12-16, D5).** `on_before_popup` cancels creation on every
  producer (`windows_cef/cef_backed.rs:271`, `linux_cef/cef_backed.rs:387`,
  `macos_cef/cef_backed.rs:363`) and reports `NewWindowRequested`. Done when Q3
  is decided and the policy is a `CefSurfaceConfig` field with the current
  behaviour as default.
- **Request filter (landed 2026-12-24).** A host with filter lists had no way
  to stop a request. `CefSurfaceConfig::request_filter` puts each one to the
  host before it leaves, through CEF's resource request handler: the client's
  for a view and its popups, the request context's for requests without a
  browser. Left: web sockets, for which CEF calls neither handler.
- **Composited single-texture popup mode (deferred).** The separate-surface
  `acquire_popup` is the zero-copy API; compositing needs a third Weld-owned
  texture and two copies per frame. Done when a consuming host asks for it (Q4)
  and the copies are measured, or it is dropped.
- **`parent_window` plumbing.** Weld never sets `parent_window`; plumbing a real
  `HWND` through was shown to arrive (non-`None`) and changed nothing for IME,
  but CEF documents windowless browsers without one may lose dialog and
  context-menu parenting and monitor info. Done when a parent handle is
  configurable on all three producers with a test that it arrives non-`None`,
  and one dialog-parenting behaviour is shown to differ with it, or the item is
  dropped as unneeded.

### P12. Hygiene

- **`Option<&T>` argument audit.** Only DevTools was fixed afterwards (`106da02`,
  `42df5de`). Done when every `Option<&T>` or `None` argument Weld passes to a
  CEF host or browser call (for example `linux_cef/mod.rs:564`, `:899` and their
  twins) is classified against CEF's `ctocpp` wrapper as by-reference-required
  or nullable, required ones are fixed, and the list is in Findings.
- **Vocabulary drift.** Done 2026-12-16 (D8): the table in Findings holds a
  decision per item. Alignment is by convention, not a shared crate. The
  deprecated aliases go in the release after 0.16.
- **Module size.** The 600-line ceiling no longer holds (`surface.rs` is over
  1,700 lines); `line-ceiling.toml` lists the exceptions. Done when Q6 is
  decided; the fact is recorded, not acted on.
- **Stale claims.** Done 2026-12-16: the `welding/Cargo.toml` interop comment and
  the README passages about deleted CI jobs no longer say either thing.
- **Receipts location.** Done 2026-12-12 (D3): the CEF 154 Windows and rustfmt
  receipts moved to `Code/testing/wgpu-weld/receipts/`.

### P13. Interrupted downloads (D4)

Done when Windows, macOS and Linux share one handler, interruption alone
produces the final byte count and a failure with CEF's reason, cancellation
remains distinct, and later updates or controls cannot revive a retired
transfer. The host owns the directory, page and presentation.

## Open questions

- **Q1. Where does the MSRV lane live?** Settled 2026-12-16 by P1: in
  `scripts/ci.py`, so the fleet runs it on every commit to `main`.
- **Q2. Linux print.** Decided 2026-12-16: build an embedder
  `CefPrintHandler` with host-supplied printer UI and spooler. See P10.
- **Q3. Popup-browser policy shape.** Settled by D5. Deny and report (current), allow with a
  host-supplied second producer, or a callback-decided policy; the callback
  thread constraint rules out a synchronous host reply on Linux and macOS.
- **Q4. Composited popup mode.** Build now, on a consumer's request, or drop.
- **Q5. Vocabulary alignment.** Settled by D8: aligned, in `welding` 0.16.
- **Q6. Re-split oversized modules?** On 2026-12-16 six library files exceed 1000
  lines: `surface.rs` 1,741, `windows_cef/mod.rs` 1,579, `macos_cef/mod.rs`
  1,484, `macos_cef/cef_backed.rs` 1,357, `linux_cef/mod.rs` 1,248 and
  `windows_cef/cef_backed.rs` 1,190. Re-split, or
  accept the size.
- **Q7. Receipts under `docs/receipts/`.** Decided 2026-12-12 by D3.
- **Q8. Is an NVIDIA proprietary Linux host available** to measure P5, or does
  the claim drop?

## Decisions

- **D8, names follow Scry's (2026-12-16), settles Q5:** Mark accepted the rename
  table in Findings. Weld takes Scry's names with deprecated aliases for one
  release, and keeps `LoadStart`, `LoadEnd` and `LoadError` because they carry
  status and error codes. Scry takes two of Weld's names, `AddressChanged` and
  `bytes_received`, in its next breaking release.

  Links: area public API · plans producer_gates · summary Weld takes Scry's public names, with aliases for one release; Scry takes AddressChanged and bytes_received.

- **D7, page messages name their page and are opt-in (2026-12-16), settles
  P9's bridge:** `WebMessage` carries the page's URL. Mark: "if it complies with
  standards, then sure". It does: the HTML standard tells a receiver to check the
  sender's origin, which a URL gives a host, and WebView2 and wry both report
  the document's URI. `CefSurfaceConfig::page_messages` is off by default
  (Mark: "ok").

  Links: area messaging · plans producer_gates · summary Page messages carry the sending page's URL and are off unless the host turns them on.

- **D6, the wgpu 28 row stays (2026-12-16), settles P6:** Mark: "Keep. No reason
  to lose compatibility." It is compiled, linted and tested on the fleet;
  hardware import on it stays unmeasured and is described that way.

  Links: area compatibility · plans producer_gates · summary Keep the wgpu 28 row; say it is tested but not run on hardware.

- **D5, the host chooses what a popup does (2026-12-16), settles Q3:**
  `CefSurfaceConfig::popup_policy` offers every shape Q3 listed rather than one:
  report (the default, unchanged), block, open in place, or open as another
  producer that shares the profile and keeps `window.opener`; fixed, or decided
  per request. The per-request form is a synchronous function called inside
  `OnBeforePopup`. Q3 ruled out waiting for a reply through the event queue,
  which a direct call does not need. This follows Mark's go-ahead for P11 and
  his standing preference for settings over hardcoded defaults.

  Links: area popups · plans producer_gates · summary popup_policy offers report, block, in place and surface; report stays the default.

- **D4, interrupted downloads (2026-12-12), refines W7:** Mark, Turnstone
  D12: "Use Turnstone’s configured Downloads folder for both; show actual
  engine transfer outcomes and keep the source page open." D16: "Fix Windows,
  macOS and Linux together. Report final bytes and the interruption reason,
  then retire the transfer."

  Links: area downloads · plans producer_gates · summary Classify interruptions independently of completion on all CEF producers.

- **D3, receipts leave the public tree (2026-12-12), settles Q7:** the
  `docs/receipts/` folders move to `Code/testing/wgpu-weld/receipts/`, indexed
  with hashes in `archive_docs/receipts/moved_receipts.json`. Public READMEs
  link to the last commit that holds them.

- **D2, host-selected frame transfer (2026-12-05), refines P4:** prefer a
  GPU copy by default and permit a CPU copy if it fails. Hosts may also
  require GPU or CPU exclusively, for views and popups. On Linux, an
  unspecified DMA-BUF layout must go through the driver, not be replaced
  with a guessed modifier. A GPU copy must complete while CEF still owns the
  input. If neither allowed route works, return the transfer error.

- **D1, Wayland-native stays open until a local-script pixel receipt passes
  (2026-11-01), settles P4's status:** Mark: "Open, needs a local receipt". The
  removed `radv-wayland` CI jobs' parity passes are historical; the
  `demo-weld-linux` header saying Wayland is unsupported is fixed only when that
  receipt exists.

  Links: area linux · plans producer_gates · summary Wayland-native is open until a local-script pixel receipt passes; the demo header changes only then.

## Findings

- 2026-12-16: cef-rs drops a V8 handler's exception text if the handler
  assigns to the `CefString` it is given; `try_set` writes through CEF's
  pointer (`page_messages.rs`).
- 2026-12-16: on Windows the recovery navigation after a renderer crash
  sometimes never starts. A build without the page-message code missed 1 of 6;
  a build with it missed 0 of 6, after missing 2 of 4 in earlier runs while
  other builds were running. The battery's `crash` case passes anyway,
  because it checks that recovery was attempted, not that the page loaded.
- 2026-12-16: CEF 156 never called `GetAuthCredentials` on Windows, the M4 or
  AMD Linux. A top-level 401 and a proxy 407 failed with
  `ERR_INVALID_AUTH_CREDENTIALS`. A 401 on a fetch left the promise pending,
  and one on an iframe never finished loading. On Windows the top-level and
  fetch cases were repeated with `handle_auth_challenges` off and did the same,
  so the documented decline does not reach those requests either. The probe
  server logged each request arriving without credentials, and other CEF events
  arrived normally in the same runs.
- 2026-12-16: on AMD Linux a page that fails on a proxy 407 can crash CEF 156 at
  shutdown: 7 of 9 runs ended in SIGSEGV inside `CefShutdown`, destroying a
  Chromium `StatusIconWidget`. None of 16 control runs did (default page, a
  `data:` page behind the same proxy, an unreachable proxy, a `data:` page with
  no proxy). Cause not found; it looks like UI Chromium made for the challenge.
- 2026-12-16: `welding/Cargo.toml` requires `grafting` 0.6.2 and a fresh
  resolve takes 0.6.5. This replaces the 0.6.0 entry below.
- 2026-12-16: CEF has no cookie-change hook. `cef_cookie_manager_t` in CEF 156
  visits, sets, deletes and flushes, and nothing else. The probe's reason says so.
- 2026-12-16: scheme names and rules must match in every CEF process. Weld
  carries them on a command-line switch added to each child process, and the
  Linux zygote and the macOS helper both receive it.
- 2026-12-16: CEF asks a resource handler for bytes on a worker sequence, not
  the UI thread, so a host handler may block or answer later. CEF skips to the
  start of a requested range but keeps the handler's status, so Weld turns a
  whole `200` into the `206` or `416` itself.
- 2026-12-16: on Linux a disk-backed profile opened in time for its browser only
  because handler setup ran between the two. Creating the handlers later made
  every such browser fail on T-PC. Weld now waits for CEF's ready callback.
- 2026-12-16: the battery's `devtools` case could not pass on Windows, whose demo
  logs "imported reusable frame" where the case looked for "imported frame".
- 2026-12-16: the public names of `welding` 0.15.1 and `scrying` 0.8.1 compared
  for P12. Rule: Scry's name wins unless it misleads or the meanings differ.

  | Weld 0.15 | Decision |
  |---|---|
  | `navigate_to_url`, `navigate_to_string` | `load_url`, `load_html`. Scry's `navigate_to_*` block until completion; Weld's never did |
  | `poll_web_event`, `surface_mode`, `open_devtools` | `poll_web_surface_event`, `mode`, `open_devtools_window` |
  | `MouseEvent`, `KeyEvent` | `MouseInput`, `KeyboardInput`; Weld's fields keep their shape |
  | `FocusDirection::{Forward, Backward}` | `FocusReason::{Programmatic, Next, Previous}`; CEF's `set_focus` takes neither |
  | `PermissionKind::{CameraStream, MicStream}` | `Camera`, `Microphone` |
  | `EventModifiers`: `ctrl`, `*_mouse_button` | `control`, `*_button` |
  | `Cookie`: `secure`, `http_only`, `expires` | `is_secure`, `is_http_only`, `expires_at` |
  | `AuthChallenged.origin_url` | `url`; `scheme` stays, since Scry's `auth_method` carries platform constants |
  | `windows_key_code` | leave: Weld takes Windows codes everywhere, Scry's `virtual_key_code` is native on macOS and Linux |
  | `KeyEventKind` variants | leave: CEF needs `Char` events |
  | `Cef*` type prefixes, `WeldError`, `BrowserFeatureStatus` | leave: a host may use both crates, and the payloads differ |
  | `CursorShape`, `SameSite`, `WebRequestId`, `DragEventKind` | already match |
  | P11's `UrlSchemeResponse`, `NewWindowRequested` | already match; Weld adds `status` and `user_gesture` |
  | P11's `UrlSchemeHandler`, popup policy types | leave: Weld's handler answers a whole request, perhaps later, where Scry's `UrlSchemeHandlerFn` maps a URL to a response; Scry has no popup policy |
  | `LoadStart`, `LoadEnd`, `LoadError` | leave (D8): they carry status and error codes that Scry's `Completed` drops |
  | `TouchInput`, `ContactDevice`, `send_touch_input` | `PointerInput`, `PointerDevice`, `send_pointer_input`; `TouchPhase` stays |
  | Scry's `SourceChanged`, `bytes_written` | Scry moves to Weld's `AddressChanged`, `bytes_received` |
  | P9's `WebMessage { message, url }` | open, with Mark: Scry's `WebMessage(String)` does not name the sending page |

  Methods, types and unit variants keep deprecated aliases for one release.
  Renamed fields cannot.
- 2026-12-16: `navigate_to_string` passed its content to CEF's `load_url` on all
  three producers, so inline HTML was treated as an address. `load_html` sends a
  `data:` URL instead.
- 2026-12-12: Each platform's `cef_backed.rs` checked `is_interrupted`
  only under `is_complete`. CEF exposes these as separate states. An
  interrupted-only item could stay active after its last update.
- 2026-12-05: full-frame readback on two AMD GPUs overturned the earlier
  center sample. Advertising wgpu DMA-BUF support says nothing about the
  layout of an individual frame. A driver-mediated copy preserved it; raw
  imports without layout information must be refused.
- 2026-11-01 (superseded): the implicit-modifier DMA-BUF block appeared closed on wgpu 30.
  `native_frame/vulkan_dmabuf.rs:134` imports `DRM_FORMAT_MOD_INVALID` as
  `DRM_FORMAT_MOD_LINEAR` when the host device has the DMA-BUF feature; wgpu 28
  and 29 keep the typed refusal (`0b0dc5f`).
- 2026-11-01: `CefWindowsSandboxContext` is in `runtime.rs:158` (`61c3c05`);
  `CefRuntime::execute_process_from` takes `(path, sandbox)` (`runtime.rs:248`).
  The ordered `poll_web_event` (`surface.rs:1106`) replaced `poll_navigation_event`
  and `poll_web_message`.
- 2026-11-01: the probe's open or partial rows: cookie-change events
  `Unsupported` (`surface.rs:287`), auth `Partial` (`:316`), popups `Partial`
  (`:324`), Linux printer `Unsupported` (`:341`); every other CEF-backed field is
  `Supported`. macOS print is `Supported` on wiring alone (`:339`).
- 2026-11-01: `weld.message` has browser-side handlers on all three producers
  and no renderer-side sender in `welding/src`; the renderer `CefApp`
  (`app.rs`) handles `weld.eval` only. No README mentions a page-to-host path.
- 2026-11-01: `ContactDevice::Pen` is converted to `PointerType::PEN`
  (`drag.rs:76`); `welding/README.md:197` still says pointer and pen are
  unmodelled.
- 2026-11-01: `welding/Cargo.toml:55` declares `grafting = { version = "0.6.0",
  default-features = false }`, a caret requirement; `Cargo.lock` holds 0.6.0.
  `grafting` 0.6.1 is a recorded breaking release (its default `surfman`
  feature moved Surfman 0.13 to 0.14), which Weld does not pull because it
  builds Grafting with default features off. The Graft 0.7 / Scry 0.8 / Weld
  0.15.1 train covers the requirement.
- 2026-11-01: `WELD_TIMEOUT_SECS` is read by all three demos
  (`demo-weld-win/src/main.rs:957`, `demo-weld-linux/src/main.rs:976`,
  `demo-weld-mac/src/main.rs:835`); `README.md:198-200` states the Windows copy
  and macOS zero-copy lifetimes correctly; `background_color_maps_to_cef_argb`
  is at `surface.rs:484`.
- 2026-11-01: the line counts behind Q6: `surface.rs` 1653, `windows_cef/mod.rs`
  1232, `macos_cef/mod.rs` 1182, `linux_cef/mod.rs` 1115, the three
  `cef_backed.rs` 1056, 1023, 1012, `native_frame/mod.rs` 771.
- 2026-11-01: history was rewritten; commit hashes in the archived plans may not
  be ancestors of `main`. Not ancestors: `4784d07`, `2989de9`, `c65a44e`,
  `770b6bb`, `02fb1cc`, `1269462`; the `welding-v0.13.0` tag peels to `2e59849`,
  cited there as `e865777`. Ancestors: `0b0dc5f`, `61c3c05`, `5327970`,
  `a32955a`, `106da02`, `42df5de`. `welding-v0.15.0` peels to `5e7ce9f`.
- 2026-11-01: the archived plans' CEF 147/148/151 hardware tables are
  historical; only Windows has CEF 154 runtime receipts.
- 2026-11-25: main's lockfile moved to CEF 156 (`cef` `156.7.0+156.0.31`) under
  a `>=154.5.0` requirement; `welding` needed no source change. On the Intel
  Mac (macOS 15.8.3, Metal) the pixel fixture passed and the parity battery
  gave 14 PASS, 1 SKIP (`popup`) and 3 FAIL (`zoom`, `touch`, `visibility`).
  Each failing case had logged its own receipt and then outlived the
  launcher's window at exit; `touch` printed Chromium's "Teardown watchdog
  expired". All three passed when rerun alone. Whether CEF 154 exits the same
  way on this host was not measured, so this is not established as a 156
  regression. Windows, Linux and Apple Silicon were not built or run on 156,
  so P2's hosts are now a release further behind main.
- 2026-12-16: on CEF 156 (T-PC, Fedora), starting a `CefPrintHandler` job
  killed the browser process with SIGTRAP in
  `PrintBackendServiceManager::GetRemoteIdForQueryWithUiClientId`, under
  `PrintJobWorkerOop`. The same run with
  `disable-features=EnableOopPrintDrivers` printed. `welding` now adds that to
  the host's own list on Linux. Retest when CEF moves.

## Progress

- 2026-12-16: P9's sender landed in `welding/src/page_messages.rs`.
  `CefSurfaceConfig::page_messages` (off by default) gives main frames
  `window.ipc.postMessage`, and `WebMessage` carries the page URL as the browser
  process knows it. The `message` and `message-off` battery cases pass on
  Windows, the M4 iMac and T-PC; `message-new` (a replacement renderer) passes
  on all three too, on Linux since P5's crash fix. The Intel iMac passed
  `scripts/ci.py` only: another user holds its console, so the demo cannot run.
  Popup surfaces inherit the setting (`message-pop`).
- 2026-12-16: P1 and P6 closed. `scripts/ci.py` passed in full on Windows, AMD
  Linux, the M4 and the Intel iMac. P2's battery ran on three of four hosts,
  with P11's six new cases.
  P7 re-measured on CEF 156. The macOS print probe now reports `Partial`.
- 2026-11-01: cut from the producer parity plan and the CEF accelerated OSR
  plan after a closure audit; both archived whole in `archive_docs/2026-11-01/`
  with corrections marked "Archive note". Draft awaiting the maintainer's review;
  nothing committed.
- 2026-12-16: P10's Linux half landed. On T-PC with CEF 156, jobs went from
  the demo through `lp` and a private, unprivileged `cupsd` to a socket
  printer, and the received PDFs were read back: three Letter sheets with the
  print stylesheet applied; A4 landscape, sheets 2 and 3 only; the selection
  alone; and a page's own `window.print()`. Cancel, opt-in left off, a failed
  spooler, and closing the browser with the dialog or the job unanswered all
  exited cleanly and left no temporary file. Print to PDF still passes. No
  physical printer was attached. The parity battery gained a Linux `print`
  case. macOS print is unchanged.
- 2026-12-12: P13 landed in `welding/src/downloads/cef_handler.rs` and
  `welding/src/downloads.rs`. All three producers use one callback. Queue
  tests cover interrupted-only, cancelled and successful final updates, plus
  repeated offers, late updates and controls after retirement.
- 2026-12-16: P11's schemes and popup policy landed in `welding/src/url_scheme.rs`
  and `welding/src/popup_browser.rs`, shared by all three producers. The probe
  gained `url_schemes` and `popups` became `Supported`, both pinned. The battery
  gained `scheme` and five `pop-*` cases, driven by `demo-shared/host_surfaces.rs`.
  Left in P11: `parent_window`, and the composited popup mode, which waits for
  a host to ask (Q4).
- 2026-12-24: P11's request filter landed in `welding/src/request_filter.rs`,
  shared by all three producers. `cargo test -p welding --features cef-runtime
  --test cef_request_filter -- --ignored` runs it against a small site of its
  own; it passed on Linux (T-PC) and Windows (O-PC), both without a window.
  macOS compiles and has not run it. The probe gained `request_filter`,
  `Partial` for the missing web sockets, pinned.
