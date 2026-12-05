# CEF 156 delivery and safety plan

**Status:** 2026-12-04: in progress. Implements the maintainer's current
delivery checks for a registry-only, single-wgpu-major Weld release and clean
CEF 156 runtime qualification.

## Scope and ownership

This repo owns Weld manifests, Windows callback/import path, sandbox defaults,
CEF callback containment, docs, local native qualification, and its demo
entrypoints. CI runs on the private Windows, macOS and Linux fleet; GitHub
Actions stays off. Source commits can land before all release checks pass.
Publishing the crate is a separate operation.

## Done-conditions

- Every explicit open-ended Cargo requirement has a finite upper bound; every
  dependency resolves from crates.io, with no git dependency in the package
  graph. Preserve compatible registry APIs and existing capability behavior.
- The supported/default build graph uses one wgpu major (30); manifests and
  examples do not silently pull another major.
- A new user can follow the root README to build, launch, and see a rendered
  page from the demo.
- Windows CEF paint keeps CEF-owned callback resources callback-scoped, reuses
  host-owned allocations, and uses a shared GPU fence with correct producer and
  consumer ordering. Keep the D3D11 source-copy wait inside the paint callback.
  After warm-up, require zero destination texture allocations, destination
  handle reopens, and host-thread waits on the reusable path.
- macOS and Linux have a tearing regression test with a positive-control page,
  frame sequence, and a checkable tear verdict.
- Sandboxing is the default in supported demo/runtime setup. Unsandboxed mode
  requires an explicit opt-in. Windows bootstrap and macOS helper entrypoints
  preserve CEF's platform-specific sandbox setup.
- Every CEF callback boundary prevents Rust unwinding from escaping into CEF;
  failure behavior is safe for that callback's return contract.
- Welding documentation explains why CEF's own importer does not satisfy the
  reusable, nonblocking frame handoff requirements.
- Local Windows unit and native qualification runs use clean CEF 156 assets.
  Linux T-PC and Apple Silicon iMac-M4-mesh qualification use the final source
  after coordinated exclusive headed time. Report the Intel Mac login blocker
  as a remaining gap rather than substituting another host.

## Phases

### P1. Registry graph and platform contracts

Done when all manifest sources and explicit open-ended requirements are
inventoried, registry versions/features are inspected, wgpu major unification
is verified, and the Windows callback/fence/lease ordering is specified from
live APIs and CEF 156 source.

### P2. Runtime and reusable frame path

Done when the manifest graph is registry-only and bounded, sandbox defaults
and host bootstrap paths are consistent, callback panics are contained, and
the Windows path reuses imported destinations without a host-thread wait,
or identifies the remaining operation without counting the callback wait as a failure.

### P3. Tear detection and newcomer path

Done when macOS and Linux contain deterministic tearing tests with positive
controls, the CEF importer rationale is documented, and README instructions
reach a visible page from a clean build.

### P4. Qualification and evidence

Done when Windows tests and clean CEF 156 native run pass; T-PC and M4 receipts
are recorded against the final source after exclusive headed-time
coordination; CI ownership is handed to the coordinator with exact commands
and manifest checks; remaining host gaps are explicit.

## Findings

- 2026-12-04: `welding/Cargo.toml` pins `grafting` to git `main`; workspace CEF
  is `>=154.5.0` without an upper bound. Crates.io currently offers
  `grafting 0.6.2` with `wgpu-30` and `cef 156.7.0+156.0.31`.
- 2026-12-04: CEF 156 `osr_texture_import` allocates an owned texture per frame
  and `device.poll(PollType::Wait)`s for the copy before CEF can reuse source
  storage. This is unsuitable for the requested hot path.
- 2026-12-04: CEF accelerated paint info states that its Windows shared texture
  has no keyed mutex and is returned to CEF's pool at callback return. Its
  handle may differ per frame; retaining the CEF resource is invalid.
- 2026-12-04: `grafting 0.6.2::SharedDx12Surface` provides reusable host-owned
  storage, a shared fence, nonblocking readiness observation, and explicit
  lease release, but `copy_from` accepts a wgpu texture source. The CEF D3D11
  source path needs an ordered bridge into that storage.
- 2026-12-04: Windows demo already exports `RunWinMain` for CEF bootstrap.
  Linux and macOS demo entrypoints currently choose `UnsandboxedTrustedContent`
  when `WELD_SANDBOX` is unset. Defaulting the demos to sandboxed must preserve
  Windows bootstrap, Linux CEF sandbox selection, and macOS helper sandbox
  initialization.

## Progress

- 2026-12-05: the candidate uses registry Graft 0.6.2 and
  `cef >=154.5.0, <157.0.0`. The private fleet gate builds the supported
  rows with the runtime enabled. All demo platforms default to the sandbox.
- 0.15.1 is the unpublished candidate. Consumers can query the configured
  transfer policy and the actual transfer of a delivered texture separately.
  Windows' 4,096-pixel check returned `CpuPaint` both when requested and
  after an injected GPU failure. The Windows bootstrap client has its own
  Cargo target name: parallel builds used to race the direct executable for
  the same MSVC symbol file.
- Windows CEF 156, with the staged DLL hash matched to Cargo's output: three
  leased slots applied backpressure and recovered after resize. GPU and forced
  CPU fallback each returned 4,096/4,096 expected pixels; strict GPU reported
  the injected error. The source-copy wait is required. Per-publication handles and wrappers
  remain; cached destination import and a wait-free host path must be verified separately.
- Apple M4 on the source-matched CEF 156 bundle: 90/90 correct 1280×800
  frames twice (61 and 27 color changes), and 90/90 correct frames through the
  forced GPU-to-CPU fallback. Strict GPU refused that failure.
- On AMD Linux, both strict paths preserved the whole page. Coercing an
  unspecified modifier to linear failed the negative control. The new
  driver-copy path passed 90/90 alternating frames. The source-only wgpu 31
  build against Graft 0.6.3 passed the Linux library's 71 tests and 90/90
  GPU frames at 1366×701; its CPU-only check passed all 957,566 page pixels
  outside the marker. The 31 row is not a registry release.

- 2026-12-04: added this scoped plan after reviewing workspace and repo policy,
  live manifests, CEF 156 importer source, and the current Windows copy path.
