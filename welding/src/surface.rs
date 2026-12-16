// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

use std::{collections::VecDeque, sync::Mutex};

use dpi::PhysicalSize;

use crate::{
    auth::AuthId,
    downloads::DownloadId,
    error::WeldError,
    native_frame::{HostWgpuContext, ImportedTexture},
    permissions::{PermissionId, PermissionKind},
    print::{PrintId, PrintLayout},
};

/// Opaque identity for one Chromium PNG snapshot request.
///
/// A request ID is minted by [`CefSurfaceProducer::request_snapshot_png`] and
/// returned unchanged by [`CefSurfaceProducer::poll_snapshot_png`]. Keep it
/// with host-side capture context rather than inferring provenance from the
/// order Chromium happened to finish captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SnapshotRequestId(i32);

#[cfg(feature = "cef-runtime")]
impl SnapshotRequestId {
    pub(crate) const fn from_cef_message_id(id: i32) -> Self {
        Self(id)
    }

    pub(crate) const fn cef_message_id(self) -> i32 {
        self.0
    }
}

impl std::fmt::Display for SnapshotRequestId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

/// A completed PNG snapshot, paired with the request that caused it.
#[derive(Debug)]
pub struct SnapshotPngCompletion {
    /// The request identity returned when Chromium accepted the capture.
    pub id: SnapshotRequestId,
    /// Validated PNG bytes, or Chromium's capture/encoding error.
    pub result: Result<Vec<u8>, WeldError>,
}

/// Caller-minted identity for one asynchronous web operation.
///
/// Welding never allocates or interprets this value. A host can use one ID
/// space across surfaces and recover its own request context when the matching
/// completion arrives through [`CefSurfaceProducer::poll_web_surface_event`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WebRequestId(u64);

impl WebRequestId {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::fmt::Display for WebRequestId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Browser callbacks in the order welding observed them.
///
/// Script and cookie requests that return `Ok(())` settle exactly once in
/// this stream. A synchronous `Err` means the request was not accepted and no
/// completion will follow.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum CefSurfaceEvent {
    Navigation(NavigationEvent),
    /// The page called `window.ipc.postMessage(message)`. Only surfaces with
    /// [`CefSurfaceConfig::page_messages`] set receive these.
    WebMessage {
        message: String,
        /// The main frame's URL as the browser process knows it. Any page the
        /// surface loads can post, so check this before acting on a message.
        /// Parse it and compare the origin: a prefix test also accepts
        /// `https://example.com.evil.test`. A page sandboxed by its own
        /// `Content-Security-Policy` still reports its ordinary URL.
        url: String,
    },
    /// The producer hit a terminal failure and cannot deliver further frames.
    /// The host should stop presenting the surface and recreate it.
    ProducerFailed {
        message: String,
    },
    ScriptCompleted {
        id: WebRequestId,
        /// `Ok` carries JSON; `Err` carries the exception message.
        result: Result<String, String>,
    },
    CookiesCompleted {
        id: WebRequestId,
        result: Result<Vec<Cookie>, String>,
    },
}

/// Shared callback queue used by every platform producer.
#[derive(Debug, Default)]
pub(crate) struct WebEventQueue(Mutex<VecDeque<CefSurfaceEvent>>);

impl WebEventQueue {
    pub(crate) fn push(&self, event: CefSurfaceEvent) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push_back(event);
    }

    pub(crate) fn poll(&self) -> Option<CefSurfaceEvent> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }
}

#[cfg(test)]
mod web_event_tests {
    use super::*;

    #[test]
    fn mixed_callbacks_keep_observation_order() {
        let events = WebEventQueue::default();
        let id = WebRequestId::new(u64::MAX);
        events.push(CefSurfaceEvent::WebMessage {
            message: "first".into(),
            url: "https://example.com/".into(),
        });
        events.push(CefSurfaceEvent::ScriptCompleted {
            id,
            result: Ok("4".into()),
        });
        events.push(CefSurfaceEvent::Navigation(NavigationEvent::TitleChanged {
            title: "last".into(),
        }));

        assert!(matches!(
            events.poll(),
            Some(CefSurfaceEvent::WebMessage { message, url })
                if message == "first" && url == "https://example.com/"
        ));
        assert!(matches!(
            events.poll(),
            Some(CefSurfaceEvent::ScriptCompleted { id: seen, result: Ok(value) })
                if seen == id && value == "4"
        ));
        assert!(matches!(
            events.poll(),
            Some(CefSurfaceEvent::Navigation(NavigationEvent::TitleChanged { title }))
                if title == "last"
        ));
        assert!(events.poll().is_none());
    }

    #[test]
    fn request_ids_preserve_the_full_u64_space() {
        let id = WebRequestId::new(u64::MAX);
        assert_eq!(id.get(), u64::MAX);
        assert_eq!(id.to_string(), u64::MAX.to_string());
    }
}

/// How CEF can participate in a host compositor on the current platform.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CefSurfaceMode {
    /// CEF can produce GPU-importable frames via `OnAcceleratedPaint`.
    /// Platform adapters copy or retain callback-scoped resources as needed
    /// before exposing host-owned textures to wgpu.
    AcceleratedPaint,
    /// Owned CPU pixels from software paint or a producer-side copy.
    /// Available regardless of GPU support; requires a texture upload per frame.
    #[cfg(any(feature = "cpu-paint-fallback", feature = "cef-runtime"))]
    CpuPaint,
    /// No viable surface path (missing CEF GPU support or unsupported OS).
    Unsupported,
}

/// Capability probe result for the current platform + CEF configuration.
#[derive(Debug)]
pub struct CefSurfaceCapabilities {
    pub preferred_mode: CefSurfaceMode,
    pub accelerated_paint_available: bool,
    pub cpu_paint_available: bool,
    pub cookies: BrowserFeatureStatus,
    pub cookie_change_events: BrowserFeatureStatus,
    pub script_execution: BrowserFeatureStatus,
    pub script_result: BrowserFeatureStatus,
    pub devtools: BrowserFeatureStatus,
    pub downloads: BrowserFeatureStatus,
    pub auth_challenges: BrowserFeatureStatus,
    pub permission_requests: BrowserFeatureStatus,
    pub devtools_protocol: BrowserFeatureStatus,
    /// Popup widgets (`<select>` lists) and popup browsers (`window.open`).
    pub popups: BrowserFeatureStatus,
    /// Host-served custom URL schemes and virtual hosts.
    pub url_schemes: BrowserFeatureStatus,
    pub context_menus: BrowserFeatureStatus,
    pub console_messages: BrowserFeatureStatus,
    /// System printing (`CefBrowserHost::Print`): a native dialog on Windows
    /// and macOS, a host-owned dialog and spooler on Linux.
    pub printer: BrowserFeatureStatus,
    /// Host-to-page and page-to-host drag/drop forwarding.
    pub drag_drop: BrowserFeatureStatus,
    /// Direct multi-touch input (`CefBrowserHost::SendTouchEvent`).
    pub touch: BrowserFeatureStatus,
    /// One-shot PNG capture via Chromium's `Page.captureScreenshot` method.
    pub png_snapshot: BrowserFeatureStatus,
    /// A distinct CEF request context for every producer.
    pub profile_isolation: BrowserFeatureStatus,
}

pub(crate) const CEF_OSR_DEVTOOLS_REASON: &str = "DevTools windows are disabled for windowless CEF: CEF 151 crashes Windows/Linux; macOS remains refused after its CEF 148 crash";

impl CefSurfaceCapabilities {
    /// Probe capabilities for the current platform.
    ///
    /// `accelerated_paint_available` reflects whether CEF was built with GPU
    /// support and `windowless_rendering_enabled` is set. This can only be
    /// definitively confirmed after creating a browser and observing whether
    /// `OnAcceleratedPaint` fires; this probe returns the best static estimate.
    pub fn probe() -> Self {
        // Without cef-runtime, welding exposes public types but no CEF-backed
        // runtime or producer can run. Keep the probe as conservative as the
        // constructors instead of reporting platform capabilities for code
        // that is not compiled in.
        let runtime_feature_enabled = cfg!(feature = "cef-runtime");
        let supported_platform = cfg!(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos"
        ));
        let accelerated_paint_available = runtime_feature_enabled && supported_platform;
        let cpu_paint_available = runtime_feature_enabled
            && supported_platform
            && cfg!(any(feature = "cpu-paint-fallback", feature = "cef-runtime"));
        let preferred_mode = if accelerated_paint_available {
            CefSurfaceMode::AcceleratedPaint
        } else {
            #[cfg(any(feature = "cpu-paint-fallback", feature = "cef-runtime"))]
            {
                if cpu_paint_available {
                    CefSurfaceMode::CpuPaint
                } else {
                    CefSurfaceMode::Unsupported
                }
            }
            #[cfg(not(any(feature = "cpu-paint-fallback", feature = "cef-runtime")))]
            {
                CefSurfaceMode::Unsupported
            }
        };

        if !runtime_feature_enabled || !supported_platform {
            let unavailable = BrowserFeatureStatus::Unsupported(if !runtime_feature_enabled {
                "requires the cef-runtime feature"
            } else {
                "unsupported target platform"
            });
            return Self {
                preferred_mode,
                accelerated_paint_available,
                cpu_paint_available,
                cookies: unavailable,
                cookie_change_events: unavailable,
                script_execution: unavailable,
                script_result: unavailable,
                devtools: unavailable,
                downloads: unavailable,
                auth_challenges: unavailable,
                permission_requests: unavailable,
                devtools_protocol: unavailable,
                popups: unavailable,
                url_schemes: unavailable,
                context_menus: unavailable,
                console_messages: unavailable,
                printer: unavailable,
                drag_drop: unavailable,
                touch: unavailable,
                png_snapshot: unavailable,
                profile_isolation: unavailable,
            };
        }

        // Windows, Linux and macOS have each been verified end to end against
        // a real CEF build (see the accelerated-OSR plan's phase table). The
        // remaining honesty gap is the one the doc comment describes: whether
        // *this* CEF distribution was built with GPU support can only be
        // confirmed once `OnAcceleratedPaint` actually fires.
        Self {
            preferred_mode,
            accelerated_paint_available,
            cpu_paint_available,
            cookies: BrowserFeatureStatus::Supported,
            cookie_change_events: BrowserFeatureStatus::Unsupported(
                "CEF has no cookie-change notification: cef_cookie_manager_t only visits, sets, \
                 deletes and flushes",
            ),
            script_execution: BrowserFeatureStatus::Supported,
            script_result: BrowserFeatureStatus::Supported,
            // CEF's native DevTools window is unsafe for accelerated
            // windowless browsers. The CDP path below is separate, supported,
            // and is the safe basis for a host-owned inspector.
            devtools: BrowserFeatureStatus::Unsupported(CEF_OSR_DEVTOOLS_REASON),
            // A CefDownloadHandler is registered on every producer. Whether a
            // download can actually land is a per-producer question --
            // `download_dir` decides that -- so this reports the wiring, and
            // `cancel_download` says so plainly when the directory is unset.
            downloads: BrowserFeatureStatus::Supported,
            // The handler is registered and the answer path is implemented,
            // but CEF has never been seen to call it. On CEF 156 a top-level
            // 401 and a proxy 407 failed inside Chromium with
            // ERR_INVALID_AUTH_CREDENTIALS, and a 401 on a fetch or an iframe
            // left that request waiting, all without reaching the host.
            // testing/auth_probe_server.py serves each of those challenges.
            //
            // Both CEF permission callbacks are registered and answerable;
            // a page's own geolocation success callback has been seen to fire
            // after grant_permission on Windows.
            permission_requests: BrowserFeatureStatus::Supported,
            // CDP passes through in both directions, opt-in via
            // CefSurfaceConfig::devtools_protocol. Browser.getVersion returns a
            // real protocol result and Page.enable subscribes.
            devtools_protocol: BrowserFeatureStatus::Supported,
            auth_challenges: BrowserFeatureStatus::Partial(
                "GetAuthCredentials is wired and answerable, but CEF 156 was not observed to \
                 call it for server or proxy auth",
            ),
            // Two unrelated things share this name. Widget surfaces (select
            // dropdowns, autocomplete) are rendered: see `acquire_popup`.
            // Popup *browsers* (window.open) follow
            // `CefSurfaceConfig::popup_policy`, up to a surface of their own.
            popups: BrowserFeatureStatus::Supported,
            // Declared on the runtime, forwarded to every subprocess, and
            // served per surface through `url_scheme_routes`.
            url_schemes: BrowserFeatureStatus::Supported,
            // A CefContextMenuHandler is registered on every producer: CEF's
            // own menu is suppressed (it has nowhere to draw itself under
            // windowless rendering) and the host is handed the hit-test
            // details to draw its own.
            context_menus: BrowserFeatureStatus::Supported,
            console_messages: BrowserFeatureStatus::Supported,
            // Windows and macOS have a Chromium-owned native print dialog.
            // Only Windows has been seen to deliver a job to a printer.
            // Linux CEF has none. welding implements CefPrintHandler there and
            // produces the print-ready PDF, but the dialog and the spooler are
            // the host's, so a host that ignores the events prints nothing.
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            printer: BrowserFeatureStatus::Supported,
            #[cfg(target_os = "macos")]
            printer: BrowserFeatureStatus::Partial(
                "the native print dialog is wired; no macOS print job has been verified",
            ),
            #[cfg(target_os = "linux")]
            printer: BrowserFeatureStatus::Partial(
                "no native dialog or spooler: set CefSurfaceConfig::handle_print_requests, \
                 answer PrintRequested, and spool the PDF from PrintJobReady",
            ),
            // The destination path maps DragEnter/Over/Leave/Drop directly to
            // CEF. A page-originated drag is handed to the host as an event so
            // its windowing toolkit can run the native system drag loop.
            drag_drop: BrowserFeatureStatus::Supported,
            touch: BrowserFeatureStatus::Supported,
            // Screenshot capture is asynchronous, like PDF printing: the
            // browser answers through a DevTools observer after the next
            // compositor frame rather than on the caller's stack.
            png_snapshot: BrowserFeatureStatus::Supported,
            profile_isolation: BrowserFeatureStatus::Supported,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrowserFeatureStatus {
    Supported,
    Unsupported(&'static str),
    Partial(&'static str),
}

#[cfg(test)]
mod capability_tests {
    use super::*;

    /// A capability report that overstates is worse than a missing feature,
    /// so every `Supported` here is pinned to a handler that exists. When a
    /// feature lands, flip the status *and* this test in the same change.
    #[test]
    fn probe_only_claims_what_is_wired() {
        let caps = CefSurfaceCapabilities::probe();

        if !cfg!(feature = "cef-runtime") {
            let all_browser_features = [
                caps.cookies,
                caps.cookie_change_events,
                caps.script_execution,
                caps.script_result,
                caps.devtools,
                caps.downloads,
                caps.auth_challenges,
                caps.permission_requests,
                caps.devtools_protocol,
                caps.popups,
                caps.url_schemes,
                caps.context_menus,
                caps.console_messages,
                caps.printer,
                caps.drag_drop,
                caps.touch,
                caps.png_snapshot,
                caps.profile_isolation,
            ];
            assert_eq!(caps.preferred_mode, CefSurfaceMode::Unsupported);
            assert!(!caps.accelerated_paint_available);
            assert!(!caps.cpu_paint_available);
            assert!(all_browser_features.iter().all(|status| {
                matches!(
                    status,
                    BrowserFeatureStatus::Unsupported("requires the cef-runtime feature")
                )
            }));
            return;
        }

        if !cfg!(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos"
        )) {
            assert_eq!(caps.preferred_mode, CefSurfaceMode::Unsupported);
            assert!(!caps.accelerated_paint_available);
            assert!(!caps.cpu_paint_available);
            assert!(matches!(
                caps.cookies,
                BrowserFeatureStatus::Unsupported("unsupported target platform")
            ));
            return;
        }

        // Script execution, console messages (the display handler's
        // on_console_message), and accelerated paint are wired on all three
        // verified platforms. The native DevTools window is deliberately
        // refused because it crashes accelerated windowless browsers.
        assert_eq!(caps.script_execution, BrowserFeatureStatus::Supported);
        assert!(matches!(
            caps.devtools,
            BrowserFeatureStatus::Unsupported(CEF_OSR_DEVTOOLS_REASON)
        ));
        assert_eq!(caps.console_messages, BrowserFeatureStatus::Supported);
        // Cookies went from a trait default that errored to real producer
        // implementations over CEF's global cookie manager.
        assert_eq!(caps.cookies, BrowserFeatureStatus::Supported);
        // Script results went from impossible to wired when welding gained a
        // CefApp with a render-process handler: evaluation happens in the
        // renderer, so nothing in the browser process could ever answer it.
        assert_eq!(caps.script_result, BrowserFeatureStatus::Supported);
        // A CefDownloadHandler is registered on every producer as of W7a, with
        // the destination decided by `CefSurfaceConfig::download_dir`.
        assert_eq!(caps.downloads, BrowserFeatureStatus::Supported);
        assert!(caps.accelerated_paint_available);
        assert_eq!(caps.preferred_mode, CefSurfaceMode::AcceleratedPaint);

        // Not wired. These carry a reason string rather than a bare status so
        // a host can report *why* to its own user.
        assert_eq!(caps.context_menus, BrowserFeatureStatus::Supported);
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        assert_eq!(caps.printer, BrowserFeatureStatus::Supported);
        #[cfg(target_os = "macos")]
        assert!(matches!(caps.printer, BrowserFeatureStatus::Partial(_)));
        #[cfg(target_os = "linux")]
        assert!(matches!(caps.printer, BrowserFeatureStatus::Partial(_)));
        assert_eq!(caps.drag_drop, BrowserFeatureStatus::Supported);
        assert_eq!(caps.touch, BrowserFeatureStatus::Supported);
        assert_eq!(caps.png_snapshot, BrowserFeatureStatus::Supported);
        assert_eq!(caps.profile_isolation, BrowserFeatureStatus::Supported);

        let status = caps.cookie_change_events;
        assert!(
            matches!(status, BrowserFeatureStatus::Unsupported(reason) if !reason.is_empty()),
            "expected an explained Unsupported, got {status:?}"
        );

        assert_eq!(caps.permission_requests, BrowserFeatureStatus::Supported);
        assert_eq!(caps.devtools_protocol, BrowserFeatureStatus::Supported);

        // Auth is the other split case: implemented and registered, never
        // seen to fire.
        assert!(matches!(
            caps.auth_challenges,
            BrowserFeatureStatus::Partial(_)
        ));

        // Widgets through `acquire_popup`, browsers through `popup_policy`.
        assert_eq!(caps.popups, BrowserFeatureStatus::Supported);
        assert_eq!(caps.url_schemes, BrowserFeatureStatus::Supported);
    }

    /// CEF's `cef_color_t` is ARGB, and windowless transparency is enabled by
    /// alpha 0 — there is no partial option. Pin the mapping: `Some` is fully
    /// opaque, `None` is all-zero, and the default is opaque white (an unset
    /// background used to silently render every CSS-background-less page
    /// transparent).
    #[test]
    fn background_color_maps_to_cef_argb() {
        let mut config = CefSurfaceConfig::default();
        assert_eq!(config.background_color, Some([255, 255, 255]));
        assert_eq!(config.cef_background_color(), 0xFFFF_FFFF);

        config.background_color = Some([0x12, 0x34, 0x56]);
        assert_eq!(config.cef_background_color(), 0xFF12_3456);

        config.background_color = None;
        assert_eq!(config.cef_background_color(), 0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub is_secure: bool,
    pub is_http_only: bool,
    pub same_site: Option<SameSite>,
    pub expires_at: Option<f64>,
    pub partitioned: bool,
}

// ── Popup widget surfaces ────────────────────────────────────────────────────

/// Where CEF wants the popup widget drawn, relative to the view's top-left.
///
/// In **physical** pixels, like everything else a host hands to or takes from
/// this API. CEF reports popup geometry in DIP; welding scales it up so the
/// rect can be used directly as a viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PopupRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A popup widget surface: `<select>` dropdowns, autocomplete lists, date
/// pickers.
///
/// Under windowless rendering CEF paints these as a **separate** OSR element
/// rather than compositing them into the view, so a host that only ever draws
/// [`CefSurfaceProducer::acquire_frame`] shows a page whose dropdowns silently
/// do nothing. Draw this over the view at [`PopupRect`] while
/// [`CefSurfaceProducer::popup_rect`] keeps returning `Some`.
///
/// Note this is unrelated to [`NavigationEvent::NewWindowRequested`], which is
/// a request for a whole new *browser* (`window.open`, `target="_blank"`).
pub struct PopupSurface {
    pub texture: ImportedTexture,
    pub rect: PopupRect,
}

// ── Cursor and IME ───────────────────────────────────────────────────────────

/// A cursor shape the page is asking the host to show.
///
/// Vocabulary shared with `scrying`'s `WebSurfaceProducer`, deliberately: a
/// host that abstracts over both lanes should not need two mappings. Note the
/// crossed names against CEF's own: `Pointer` here is the CSS `pointer`, the
/// link hand, which CEF calls `HAND`; CEF's `POINTER` is the plain arrow and
/// maps to `Default`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CursorShape {
    Default,
    Pointer,
    Text,
    Wait,
    Crosshair,
    Move,
    NotAllowed,
    Help,
    Progress,
    ResizeNs,
    ResizeEw,
    ResizeNeSw,
    ResizeNwSe,
    ResizeAll,
    Grab,
    Grabbing,
    ZoomIn,
    ZoomOut,
    /// Anything the shared vocabulary has no name for. `"none"` means CEF
    /// asked for a hidden cursor, which the vocabulary cannot express.
    Custom(String),
}

/// Where the text currently being composed sits, so a host can place its IME
/// candidate window under it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeComposition {
    /// Union of the per-character bounds CEF reported, in **physical** pixels.
    pub bounds: PopupRect,
    /// Selected range within the composition, in characters.
    pub selection_start: u32,
    pub selection_end: u32,
}

/// Configuration for a single CEF browser surface.
#[derive(Clone, Debug)]
pub struct CefSurfaceConfig {
    pub initial_url: String,
    pub initial_size: PhysicalSize<u32>,
    /// What CEF paints where the page itself paints nothing (no CSS
    /// `background` on `<body>`/`<html>`, or during load).
    ///
    /// `Some([r, g, b])` paints those regions that opaque colour. `None`
    /// renders them transparent: the imported texture carries premultiplied
    /// alpha 0 there, which a readback sees as `[0, 0, 0, 0]`. CEF has no
    /// partially-transparent option — alpha is either 0 or 255.
    ///
    /// The default is opaque white, what a normal browser window shows.
    /// Before 0.5.0 this knob did not exist (a `transparent: bool` was
    /// declared but wired to nothing) and every page without its own CSS
    /// background silently rendered transparent.
    pub background_color: Option<[u8; 3]>,
    /// Prefer `OnAcceleratedPaint` over `OnPaint`. If accelerated paint is
    /// unavailable and `cpu-paint-fallback` is enabled, falls back automatically.
    pub prefer_accelerated: bool,
    /// Persistent per-producer user-data directory for cookies, storage,
    /// permissions, cache, and service workers.
    ///
    /// Each producer gets a separate CEF `RequestContext`, even when this is
    /// `None`; the `None` case is an isolated in-memory profile rather than
    /// CEF's process-global context. Set an absolute path to retain that one
    /// producer's profile across runs. This requires an explicit
    /// [`CefRuntimeConfig::cache_path`](crate::runtime::CefRuntimeConfig::cache_path)
    /// and the path must be inside it, because CEF otherwise chooses its
    /// shared platform-default root cache directory.
    pub user_data_dir: Option<std::path::PathBuf>,
    /// Subscribe to the Chrome DevTools Protocol.
    ///
    /// Off by default because CDP is chatty and the subscription is not free:
    /// a single `Page.enable` produces a steady stream of events whether or not
    /// anything reads them.
    pub devtools_protocol: bool,
    /// Let pages post to the host with `window.ipc.postMessage("text")`.
    ///
    /// Off by default: until it is set, pages have no `window.ipc` and the
    /// browser process refuses any message sent as if they had. When set,
    /// every page the surface navigates to gets it, in the main frame only,
    /// and each call arrives as [`CefSurfaceEvent::WebMessage`].
    pub page_messages: bool,
    /// Whether the host answers permission requests itself.
    ///
    /// Off by default, and for the same reason as `handle_auth_challenges`: an
    /// unanswered request leaves the page waiting forever. Left off, `welding`
    /// reports the request and immediately denies it, which is what a browser
    /// does when a user dismisses the prompt.
    pub handle_permission_requests: bool,
    /// Whether the host answers HTTP auth challenges itself.
    ///
    /// Off by default, and deliberately: CEF's auth callback can be answered
    /// later, but an unanswered one holds its request open forever. A host
    /// that has not wired [`NavigationEvent::AuthChallenged`] up would hang
    /// every authenticated request rather than fail it. Left off, `welding`
    /// reports the challenge and immediately declines it, which the page sees
    /// as an ordinary authentication failure.
    pub handle_auth_challenges: bool,
    /// Whether the host supplies the print dialog and spooler on Linux, where
    /// CEF has neither.
    ///
    /// Off by default: an unanswered request leaves a page blocked inside
    /// `window.print()`. Left off, `welding` reports the request and cancels
    /// it, and [`CefSurfaceProducer::print`] returns an error. Ignored on
    /// Windows and macOS, which show a native dialog.
    pub handle_print_requests: bool,
    /// Where downloads are written. `None`, the default, refuses them.
    ///
    /// This is policy rather than a per-download question because CEF asks
    /// where to put the file inside a callback it will cancel the download
    /// without an answer to, and on Linux and macOS the thread it asks on is
    /// the one that would have to carry the host's reply. The host still
    /// steers each transfer afterwards with
    /// [`CefSurfaceProducer::cancel_download`] and friends.
    ///
    /// The server's suggested filename is reduced to its final component, so
    /// it cannot place a file outside this directory.
    pub download_dir: Option<std::path::PathBuf>,
    /// What happens when a page opens a window. The default cancels it and
    /// reports [`NavigationEvent::NewWindowRequested`].
    pub popup_policy: crate::PopupPolicy,
    /// Host code that serves custom schemes, or whole `https` hosts, to this
    /// surface. Custom schemes are declared first, in
    /// [`CefRuntimeConfig::url_schemes`](crate::CefRuntimeConfig::url_schemes).
    pub url_scheme_routes: Vec<crate::UrlSchemeRoute>,
    /// Display scale factor, e.g. `2.0` for a 2x HiDPI screen.
    ///
    /// `initial_size` and every other size and coordinate in this API stay in
    /// **physical** pixels; this tells CEF how many of those go to one CSS
    /// pixel. Leave it at 1.0 and a HiDPI host gets a page laid out at twice
    /// the CSS width, which renders everything at half its intended size.
    ///
    /// Follow the window at runtime with
    /// [`CefSurfaceProducer::set_scale_factor`].
    pub scale_factor: f32,
}

impl Default for CefSurfaceConfig {
    fn default() -> Self {
        CefSurfaceConfig {
            initial_url: "about:blank".into(),
            initial_size: PhysicalSize::new(800, 600),
            background_color: Some([255, 255, 255]),
            prefer_accelerated: true,
            user_data_dir: None,
            devtools_protocol: false,
            page_messages: false,
            handle_permission_requests: false,
            handle_auth_challenges: false,
            handle_print_requests: false,
            download_dir: None,
            popup_policy: crate::PopupPolicy::default(),
            url_scheme_routes: Vec::new(),
            scale_factor: 1.0,
        }
    }
}

impl CefSurfaceConfig {
    /// [`Self::background_color`] as CEF's ARGB `cef_color_t`: opaque for
    /// `Some`, all-zero (which is what enables transparent windowless
    /// painting) for `None`.
    ///
    /// Only the producers consume this and they only exist under the feature,
    /// but the unit tests below cover it in every configuration, so this is an
    /// allow rather than a cfg gate.
    #[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
    pub(crate) fn cef_background_color(&self) -> u32 {
        match self.background_color {
            Some([r, g, b]) => {
                0xFF00_0000 | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)
            },
            None => 0,
        }
    }
}

/// The main abstraction for a weld-managed CEF browser surface.
///
/// Platform implementations — [`crate::windows_cef::WindowsCefProducer`],
/// [`crate::macos_cef::MacosCefProducer`], [`crate::linux_cef::LinuxCefProducer`]
/// — all implement this trait.
///
/// For single-platform code, use the [`crate::PlatformCefProducer`] alias.
pub trait CefSurfaceProducer {
    fn mode(&self) -> CefSurfaceMode;

    /// The transfer policy configured at producer creation.
    fn frame_transfer(&self) -> crate::FrameTransfer {
        crate::FrameTransfer::PreferGpu
    }

    fn capabilities(&self) -> CefSurfaceCapabilities {
        CefSurfaceCapabilities::probe()
    }

    /// Take the newest application-owned native frame without importing it.
    ///
    /// This and [`Self::acquire_frame`] are alternative consumers of the same
    /// latest-frame mailbox. The returned value keeps platform handle, file
    /// descriptor, or retain custody until the host moves it into Weld's
    /// importer or another ownership-preserving boundary.
    fn acquire_native_frame(&mut self) -> Option<crate::NativeFrame>;

    /// Take the latest native or CPU frame, reporting a failure to produce the
    /// requested transfer instead of treating it as an unchanged page.
    fn try_acquire_native_frame(&mut self) -> Result<Option<crate::NativeFrame>, WeldError> {
        Ok(self.acquire_native_frame())
    }

    /// Acquire the most recently painted frame as a wgpu texture.
    /// Returns `Ok(None)` if no new frame is available since the last call.
    fn acquire_frame(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<ImportedTexture>, WeldError>;

    /// Acquire a texture and report how its pixels crossed to the host.
    /// Uploading CPU pixels produces a GPU texture but still reports CPU paint.
    /// A producer with per-frame fallback must override this fixed-mode default.
    fn acquire_frame_with_mode(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<(ImportedTexture, CefSurfaceMode)>, WeldError> {
        let frame = self.acquire_frame(ctx)?;
        Ok(frame.map(|texture| (texture, self.mode())))
    }

    /// Acquire a Windows DX12 frame from Weld's bounded reusable destination
    /// pool. Call `release_after_submit` after the final queue submission that
    /// reads the frame; an unreleased frame deliberately keeps its slot held.
    /// Other platforms retain their existing one-shot import behavior.
    #[cfg(windows)]
    fn acquire_reusable_frame(
        &mut self,
        _ctx: &HostWgpuContext,
    ) -> Result<Option<crate::ReusableImportedTexture>, WeldError> {
        Err(WeldError::PlatformUnsupported(
            "reusable imported frames are only available from the Windows CEF producer",
        ))
    }

    /// Acquire the most recently painted **popup widget** surface, if one is
    /// showing and has repainted since the last call.
    ///
    /// Hosts should cache the returned surface and keep drawing it over the
    /// view for as long as [`popup_rect`](Self::popup_rect) returns `Some`;
    /// like [`acquire_frame`](Self::acquire_frame), this only yields on a new
    /// paint. Drop the cached surface when `popup_rect` goes to `None`.
    fn acquire_popup(&mut self, _ctx: &HostWgpuContext) -> Result<Option<PopupSurface>, WeldError> {
        Ok(None)
    }

    /// Where the popup widget is showing, or `None` when no popup is open.
    ///
    /// This is the visibility signal: CEF hides a popup without painting
    /// anything, so a host that waits for a frame would leave a stale dropdown
    /// on screen.
    fn popup_rect(&self) -> Option<PopupRect> {
        None
    }

    /// Resize the view. `size` is in **physical** pixels.
    /// Tell CEF whether the surface is visible.
    ///
    /// A windowless browser that CEF believes is hidden throttles or drops
    /// work, so a host that never says otherwise can end up with a browser
    /// that paints but ignores input.
    fn set_visible(&mut self, _visible: bool) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "visibility is not wired for this producer",
        ))
    }

    /// The cursor shape the page is asking for, if it changed since the last
    /// call. The host owns the pointer under windowless rendering, so nothing
    /// happens unless the host applies it.
    fn poll_cursor_shape(&mut self) -> Option<CursorShape> {
        None
    }

    /// Where the text being composed sits, if it moved since the last call.
    /// Use it to place an IME candidate window.
    fn poll_ime_composition(&mut self) -> Option<ImeComposition> {
        None
    }

    /// Set or update the in-progress IME composition (the "preedit" text).
    ///
    /// `selection` is a character range within `text`. CEF draws the
    /// composition itself as part of the page.
    fn ime_set_composition(
        &mut self,
        _text: &str,
        _selection: (u32, u32),
    ) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    /// Commit the composition, or insert `text` directly when there is none.
    fn ime_commit_text(&mut self, _text: &str) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    /// Finish composing and keep what is there.
    fn ime_finish_composing(&mut self, _keep_selection: bool) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    /// Abandon the composition.
    fn ime_cancel_composition(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> Result<(), WeldError>;

    /// Follow the window's display scale, e.g. after it moves between a 1x and
    /// a 2x screen. Live rather than construction-time, because a window can
    /// cross displays without ever being recreated.
    fn set_scale_factor(&mut self, _scale: f32) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "scale factor is not wired for this producer",
        ))
    }

    /// The scale factor currently reported to CEF.
    fn scale_factor(&self) -> f32 {
        1.0
    }

    /// Start loading a URL and return without waiting for it.
    fn load_url(&mut self, url: &str) -> Result<(), WeldError>;

    /// Start loading inline HTML and return without waiting for it.
    ///
    /// The document travels as a `data:` URL: its origin is opaque, relative
    /// links have no base, and Chromium's URL length limit applies.
    fn load_html(&mut self, html: &str) -> Result<(), WeldError>;
    fn reload(&mut self) -> Result<(), WeldError>;

    /// Send one Chrome DevTools Protocol message, as JSON.
    ///
    /// The wire format, unwrapped: `{"id":1,"method":"Page.enable"}`. Replies
    /// and events come back from [`Self::poll_devtools_message`] in the same
    /// form, so an existing CDP client can drive this directly.
    ///
    /// Requires `CefSurfaceConfig::devtools_protocol`.
    fn send_devtools_message(&mut self, _json: &str) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "the DevTools protocol is not wired for this producer",
        ))
    }

    /// Take the next protocol message, if any. Poll every tick: the queue is
    /// bounded, and a host that falls behind loses the oldest messages.
    fn poll_devtools_message(&mut self) -> Option<String> {
        None
    }

    /// How many protocol messages were dropped because the host was not
    /// polling. Non-zero means its view of the protocol has gaps.
    fn devtools_dropped(&self) -> u64 {
        0
    }

    /// Grant a permission request. Media requests are granted exactly what
    /// they asked for; anything else is accepted.
    fn grant_permission(&mut self, _id: PermissionId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "permission requests are not wired for this producer",
        ))
    }

    /// Deny a permission request.
    fn deny_permission(&mut self, _id: PermissionId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "permission requests are not wired for this producer",
        ))
    }

    /// Answer an auth challenge.
    ///
    /// Neither the username nor the password is logged or kept; both go
    /// straight to CEF. Answering an id twice, or one that was already
    /// declined, is an error rather than a silent no-op.
    fn answer_auth(
        &mut self,
        _id: AuthId,
        _username: &str,
        _password: &str,
    ) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "auth challenges are not wired for this producer",
        ))
    }

    /// Decline an auth challenge. The request fails as if the user cancelled.
    fn cancel_auth(&mut self, _id: AuthId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "auth challenges are not wired for this producer",
        ))
    }

    /// Ask CEF to cancel, pause or resume a download.
    ///
    /// The request is recorded and applied on that download's next update,
    /// because CEF's download callback is callback-scoped like the paint
    /// handles and does not exist between updates. Updates arrive promptly
    /// while a transfer is running; a request for a download that has already
    /// finished is simply never applied.
    fn cancel_download(&mut self, _id: DownloadId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "downloads are not wired for this producer",
        ))
    }

    fn pause_download(&mut self, _id: DownloadId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "downloads are not wired for this producer",
        ))
    }

    fn resume_download(&mut self, _id: DownloadId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "downloads are not wired for this producer",
        ))
    }

    /// Ask CEF to repaint the whole view now.
    ///
    /// Painting is change-driven, so a view nothing has changed does not paint
    /// on its own. That matters after a render process dies: the host can
    /// navigate again and the page will load, but the replacement renderer has
    /// nothing queued for the surface, so the host keeps presenting its last
    /// pre-crash frame. This is the nudge that gets a first frame out of it.
    fn request_repaint(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "repaint is not wired for this producer",
        ))
    }
    fn stop(&mut self) -> Result<(), WeldError>;
    /// Whether there is anything to go back to. A host with a back button
    /// needs this to know when to grey it out; `go_back` on an empty history
    /// is simply ignored, which tells the host nothing.
    fn can_go_back(&self) -> bool {
        false
    }

    fn can_go_forward(&self) -> bool {
        false
    }

    /// Step the zoom one notch, or return it to the default.
    fn zoom(&mut self, _command: ZoomCommand) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "zoom is not wired for this producer",
        ))
    }

    /// Set the zoom to an absolute level instead of stepping it.
    ///
    /// The argument is a CEF zoom *level*, not a scale factor: 0.0 is the
    /// default and the page scale is `1.2^level`, so 120% is level 1.0. A host
    /// holding a factor converts with `factor.ln() / 1.2_f64.ln()`.
    ///
    /// Unlike [`Self::zoom`], which walks Chromium's preset ladder, any level
    /// is accepted. Works everywhere: CEF applies the change immediately when
    /// called on its own UI thread and asynchronously otherwise, which is the
    /// Windows case.
    fn set_zoom_level(&mut self, _level: f64) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "zoom is not wired for this producer",
        ))
    }

    /// The current zoom level. 0.0 is the default and each notch steps
    /// Chromium's ladder — two steps in is 125%, not 120%.
    ///
    /// **Only meaningful where the host thread is CEF's UI thread**, which is
    /// Linux and macOS here. CEF documents `GetZoomLevel` as UI-thread-only,
    /// and Windows runs CEF's UI thread separately, so this reads 0.0 there
    /// however the page is actually zoomed. [`Self::zoom`] itself works
    /// everywhere; CEF applies it asynchronously when called off-thread.
    fn zoom_level(&self) -> f64 {
        0.0
    }

    /// Render the page to a PDF at `path`.
    ///
    /// Asynchronous: completion arrives as
    /// [`NavigationEvent::PdfPrintFinished`]. Chromium prints what the page
    /// looks like to a printer, not a screenshot — a page that styles itself
    /// for `@media print` gets that.
    fn print_to_pdf(&mut self, _path: &std::path::Path) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "print to PDF is not wired for this producer",
        ))
    }

    /// Print the current page through the system.
    ///
    /// This is deliberately separate from [`Self::print_to_pdf`]: PDF export
    /// is a file-producing, callback-backed operation; printing hands the
    /// final printer choice and cancellation to the platform dialog. `Ok(())`
    /// therefore means CEF accepted the request, not that the user printed.
    ///
    /// Windows and macOS open Chromium's native dialog. CEF has none on Linux,
    /// so the host supplies it and the spooler: set
    /// [`CefSurfaceConfig::handle_print_requests`] and answer
    /// [`NavigationEvent::PrintRequested`]. Without that, this returns
    /// [`WeldError::PlatformUnsupported`] there.
    fn print(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "printing is not wired for this producer",
        ))
    }

    /// Answer [`NavigationEvent::PrintRequested`] with the layout to render.
    /// [`NavigationEvent::PrintJobReady`] follows with the PDF to spool.
    ///
    /// An invalid layout is refused and leaves the request open, so the host
    /// can correct it and answer again.
    fn continue_print(&mut self, _id: PrintId, _layout: &PrintLayout) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    /// Abandon a print that is waiting on the host, at the dialog or with its
    /// job ready.
    fn cancel_print(&mut self, _id: PrintId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    /// Release the PDF from [`NavigationEvent::PrintJobReady`] once the
    /// spooler has its own copy. CEF deletes the file.
    fn finish_print(&mut self, _id: PrintId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    /// Start a one-shot PNG capture of the currently composited page.
    ///
    /// The result arrives later from [`Self::poll_snapshot_png`]. It is a
    /// thumbnail/preview/diagnostic helper, not the live frame transport: it
    /// encodes and copies pixels through Chromium's DevTools screenshot path.
    ///
    /// The returned ID is retained in the later completion. Welding admits at
    /// most 16 captures awaiting completion or polling; it rejects another
    /// request once that bound is full instead of dropping an admitted result.
    fn request_snapshot_png(&mut self) -> Result<SnapshotRequestId, WeldError> {
        Err(WeldError::PlatformUnsupported(
            "PNG snapshots are not wired for this producer",
        ))
    }

    /// Take the next completed PNG capture. The completion retains the ID from
    /// [`Self::request_snapshot_png`]; `completion.result` is `Err(_)` when
    /// Chromium answered but could not capture or encode the page.
    fn poll_snapshot_png(&mut self) -> Option<SnapshotPngCompletion> {
        None
    }

    /// Search the page. Results arrive as [`NavigationEvent::FindResult`].
    ///
    /// `find_next` steps through matches for the same text; passing `false`
    /// starts a new search. Stop with [`Self::stop_finding`], which also clears
    /// the highlight.
    fn find(
        &mut self,
        _text: &str,
        _forward: bool,
        _match_case: bool,
        _find_next: bool,
    ) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "find is not wired for this producer",
        ))
    }

    fn stop_finding(&mut self, _clear_selection: bool) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "find is not wired for this producer",
        ))
    }

    fn go_back(&mut self) -> Result<(), WeldError>;
    fn go_forward(&mut self) -> Result<(), WeldError>;

    fn send_mouse_input(&mut self, event: MouseInput) -> Result<(), WeldError>;

    /// Forward one physical-pixel touch or pen contact to Chromium.
    ///
    /// Touch ids distinguish simultaneous contacts. A host must finish every
    /// started id with [`TouchPhase::Ended`] or [`TouchPhase::Cancelled`]; CEF
    /// otherwise retains a pressed contact just like a window system would.
    fn send_pointer_input(&mut self, _event: PointerInput) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "touch input is not wired for this producer",
        ))
    }

    /// Forward an OS drag/drop operation over the webview.
    ///
    /// A `DragInput::Enter` must carry a payload. Subsequent `Over`, `Leave`,
    /// and `Drop` calls only need the operation, pointer position, modifiers,
    /// and allowed effects. Page-originated drags surface separately as
    /// [`NavigationEvent::DragStarted`].
    fn send_drag_input(&mut self, _event: DragInput) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "drag and drop is not wired for this producer",
        ))
    }

    /// Tell CEF that the native system drag started by
    /// [`NavigationEvent::DragStarted`] finished.
    ///
    /// `x` and `y` are physical pixels relative to the webview, matching every
    /// other coordinate in this API. Call this after the host toolkit's drag
    /// loop returns, including for cancellation (`DragOperations::NONE`).
    fn finish_drag_source(
        &mut self,
        _x: i32,
        _y: i32,
        _operation: DragOperations,
    ) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "drag and drop is not wired for this producer",
        ))
    }

    fn send_keyboard_input(&mut self, event: KeyboardInput) -> Result<(), WeldError>;
    fn move_focus(&mut self, reason: FocusReason) -> Result<(), WeldError>;

    /// Deliver a string to the page as a `message` event on `window`, with
    /// `event.data` holding the string and `event.origin` set to `"weld"`.
    /// Works whether or not [`CefSurfaceConfig::page_messages`] is set.
    fn post_web_message(&mut self, message: &str) -> Result<(), WeldError>;

    /// Take the next browser callback in producer-observed order.
    fn poll_web_surface_event(&mut self) -> Option<CefSurfaceEvent>;

    /// Execute a JavaScript expression in the browser's main frame. CEF
    /// provides this natively (`cef_frame_t::execute_java_script`) without
    /// requiring a CDP round-trip.
    fn execute_script(&mut self, script: &str, source_url: &str) -> Result<(), WeldError>;

    /// Evaluate `script` and return its value later under caller-minted `id`.
    ///
    /// The answer arrives through
    /// [`poll_web_surface_event`](Self::poll_web_surface_event), because the value has
    /// to be fetched from the renderer process over CEF's process-message
    /// channel. A blocking call would wait on the very loop that carries the
    /// reply.
    ///
    /// Results come back as JSON: `2+2` yields `4`, `document.title` yields a
    /// quoted string, an object yields an object. A script that throws yields
    /// `Err` with the exception message.
    fn request_script_result(&mut self, _id: WebRequestId, _script: &str) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "script results are not wired for this producer".into(),
        ))
    }

    /// Write a cookie, as if `url` had sent it in a `Set-Cookie` header.
    ///
    /// CEF validates the cookie's domain and path against `url` and rejects
    /// mismatches, so pass the URL the cookie belongs to rather than any URL.
    fn set_cookie(&mut self, _url: &str, _cookie: &Cookie) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    /// Start reading cookies. `url` of `None` reads the whole store.
    ///
    /// The answer arrives later through [`poll_web_surface_event`](Self::poll_web_surface_event);
    /// CEF delivers cookies through a visitor, one at a time, and on Linux and
    /// macOS the calling thread is CEF's own UI thread, so a blocking getter
    /// would wait on the loop that produces the answer.
    fn request_cookies(&mut self, _id: WebRequestId, _url: Option<&str>) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    /// Delete cookies. `url` of `None` means every URL, `name` of `None` means
    /// every name, so both `None` clears the store.
    fn delete_cookies(&mut self, _url: Option<&str>, _name: Option<&str>) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    fn open_devtools_window(&self) -> Result<(), WeldError>;

    /// CEF-internal browser identifier. Useful for routing multi-browser
    /// callback events in the `CefClient` vtable.
    fn browser_id(&self) -> i32;

    /// Whether CEF has finished closing this browser. A successful `close()`
    /// only requests shutdown. Keep pumping CEF until this returns true,
    /// then drop the producer before dropping the runtime. The default for
    /// third-party producers is false (closure not confirmed).
    fn is_closed(&self) -> bool {
        false
    }

    fn close(&mut self) -> Result<(), WeldError>;

    // scry-names alias begin: 0.15 names, removed in the release after 0.16.
    #[deprecated(since = "0.16.0", note = "renamed to `mode`")]
    fn surface_mode(&self) -> CefSurfaceMode {
        self.mode()
    }

    #[deprecated(since = "0.16.0", note = "renamed to `load_url`")]
    fn navigate_to_url(&mut self, url: &str) -> Result<(), WeldError> {
        self.load_url(url)
    }

    #[deprecated(
        since = "0.16.0",
        note = "renamed to `load_html`; the MIME type was never used"
    )]
    fn navigate_to_string(&mut self, content: &str, _mime_type: &str) -> Result<(), WeldError> {
        self.load_html(content)
    }

    #[deprecated(since = "0.16.0", note = "renamed to `poll_web_surface_event`")]
    fn poll_web_event(&mut self) -> Option<CefSurfaceEvent> {
        self.poll_web_surface_event()
    }

    #[deprecated(since = "0.16.0", note = "renamed to `open_devtools_window`")]
    fn open_devtools(&self) -> Result<(), WeldError> {
        self.open_devtools_window()
    }

    #[deprecated(since = "0.16.0", note = "renamed to `send_pointer_input`")]
    fn send_touch_input(&mut self, event: PointerInput) -> Result<(), WeldError> {
        self.send_pointer_input(event)
    }
    // scry-names alias end
}

// scry-names alias begin: 0.15 names, removed in the release after 0.16.
#[deprecated(since = "0.16.0", note = "renamed to `MouseInput`")]
pub type MouseEvent = MouseInput;

#[deprecated(since = "0.16.0", note = "renamed to `KeyboardInput`")]
pub type KeyEvent = KeyboardInput;

#[deprecated(since = "0.16.0", note = "renamed to `FocusReason`")]
pub type FocusDirection = FocusReason;

#[deprecated(since = "0.16.0", note = "renamed to `PointerInput`")]
pub type TouchInput = PointerInput;

#[deprecated(since = "0.16.0", note = "renamed to `PointerDevice`")]
pub type ContactDevice = PointerDevice;

#[allow(non_upper_case_globals)]
impl FocusReason {
    #[deprecated(since = "0.16.0", note = "renamed to `Next`")]
    pub const Forward: Self = Self::Next;
    #[deprecated(since = "0.16.0", note = "renamed to `Previous`")]
    pub const Backward: Self = Self::Previous;
}
// scry-names alias end

// ── Input event types ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct MouseInput {
    pub x: i32,
    pub y: i32,
    pub button: MouseButton,
    pub action: MouseAction,
    pub modifiers: EventModifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseAction {
    Pressed,
    Released,
    Moved,
    WheelScrolled { delta_x: i32, delta_y: i32 },
}

#[derive(Clone, Debug)]
pub struct KeyboardInput {
    pub kind: KeyEventKind,
    pub windows_key_code: i32,
    pub native_key_code: i32,
    pub character: Option<char>,
    pub modifiers: EventModifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyEventKind {
    RawKeyDown,
    KeyDown,
    KeyUp,
    Char,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EventModifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub meta: bool,
    /// Buttons currently held while this input event is delivered. CEF needs
    /// these on move events to distinguish a page drag from a hover.
    pub left_button: bool,
    pub middle_button: bool,
    pub right_button: bool,
}

/// One direct touch or pen contact. Coordinates and radii are **physical** pixels
/// relative to the webview's top-left; welding converts them to the DIP units
/// CEF expects at the boundary.
#[derive(Clone, Copy, Debug)]
pub struct PointerInput {
    /// A non-negative contact id. Distinct live contacts need distinct ids.
    pub id: i32,
    /// CEF routes touch and pen contacts through the same event API but needs
    /// the Pointer Events device kind to preserve DOM `pointerType`.
    pub device: PointerDevice,
    pub x: f32,
    pub y: f32,
    pub radius_x: f32,
    pub radius_y: f32,
    /// Rotation clockwise in degrees, as reported by platform touch APIs.
    pub rotation_angle: f32,
    /// Contact pressure in `0.0..=1.0`. Hosts without pressure data use 1.0
    /// for pressed/moved contacts and 0.0 for ended/cancelled contacts.
    pub pressure: f32,
    pub phase: TouchPhase,
    pub modifiers: EventModifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerDevice {
    Touch,
    Pen,
}

/// The stage of a direct touch contact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

/// A set of drag effects. CEF accepts more than one on entry and reports the
/// final choice on source completion; unknown bits are preserved so a newer
/// window system cannot silently turn into "no operation".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragOperations(pub u32);

impl DragOperations {
    pub const NONE: Self = Self(0);
    pub const COPY: Self = Self(1 << 0);
    pub const LINK: Self = Self(1 << 1);
    pub const GENERIC: Self = Self(1 << 2);
    pub const PRIVATE: Self = Self(1 << 3);
    pub const MOVE: Self = Self(1 << 4);
    pub const DELETE: Self = Self(1 << 5);
}

impl std::ops::BitOr for DragOperations {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// File data made available to the page during a host-originated drag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragFile {
    pub path: std::path::PathBuf,
    /// Optional human-facing filename. `None` lets Chromium derive it from
    /// [`Self::path`].
    pub display_name: Option<String>,
}

/// The portable part of a drag data transfer.
///
/// The host can offer files, a link, fragment text, or fragment HTML. It does
/// not expose a toolkit-specific drag object, which would pin a producer API
/// to winit, GTK, or AppKit and still fail on the other two.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragPayload {
    pub files: Vec<DragFile>,
    pub link_url: Option<String>,
    pub link_title: Option<String>,
    pub fragment_text: Option<String>,
    pub fragment_html: Option<String>,
    pub fragment_base_url: Option<String>,
}

/// One stage of an OS drag/drop operation over the webview.
#[derive(Clone, Debug)]
pub struct DragInput {
    pub kind: DragEventKind,
    /// Required for [`DragEventKind::Enter`], ignored otherwise.
    pub payload: Option<DragPayload>,
    pub x: i32,
    pub y: i32,
    pub modifiers: EventModifiers,
    pub allowed_operations: DragOperations,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragEventKind {
    Enter,
    Over,
    Leave,
    Drop,
}

/// Map CEF's termination status onto the platform-neutral one.
///
/// Compared against the associated constants rather than matched: the status
/// is a newtype over a C enum whose repr differs by platform, so `==` is the
/// portable read. An unrecognised value is carried through rather than
/// flattened into `Abnormal`, so a newer CEF cannot silently look ordinary.
#[cfg(feature = "cef-runtime")]
pub(crate) fn termination_status(status: cef::TerminationStatus) -> ProcessTerminationStatus {
    use cef::TerminationStatus as Ts;
    if status == Ts::PROCESS_WAS_KILLED {
        ProcessTerminationStatus::Killed
    } else if status == Ts::PROCESS_CRASHED {
        ProcessTerminationStatus::Crashed
    } else if status == Ts::PROCESS_OOM {
        ProcessTerminationStatus::OutOfMemory
    } else if status == Ts::LAUNCH_FAILED {
        ProcessTerminationStatus::LaunchFailed
    } else if status == Ts::INTEGRITY_FAILURE {
        ProcessTerminationStatus::IntegrityFailure
    } else if status == Ts::ABNORMAL_TERMINATION {
        ProcessTerminationStatus::Abnormal
    } else {
        ProcessTerminationStatus::Unknown(*status.as_ref() as i32)
    }
}

/// A zoom step. Chromium zooms in notches rather than by percentage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomCommand {
    In,
    Out,
    /// Back to the default level.
    Reset,
}

/// What a right-click landed on. Several apply at once: a right-click on a
/// link inside a page reports both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContextMenuTarget {
    Page,
    Frame,
    Link,
    Media,
    Selection,
    Editable,
    /// A flag this build does not name, kept rather than dropped.
    Other(u32),
}

/// Split CEF's `cef_context_menu_type_flags_t` into named targets.
// Consumed by the cef_backed handlers alone; unit-tested either way.
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
pub(crate) fn context_menu_targets(flags: u32) -> Vec<ContextMenuTarget> {
    let mut out = Vec::new();
    let mut seen = 0u32;
    for (bit, target) in [
        (1 << 0, ContextMenuTarget::Page),
        (1 << 1, ContextMenuTarget::Frame),
        (1 << 2, ContextMenuTarget::Link),
        (1 << 3, ContextMenuTarget::Media),
        (1 << 4, ContextMenuTarget::Selection),
        (1 << 5, ContextMenuTarget::Editable),
    ] {
        if flags & bit != 0 {
            out.push(target);
            seen |= bit;
        }
    }
    let mut rest = flags & !seen;
    while rest != 0 {
        let bit = rest.isolate_lowest_one();
        out.push(ContextMenuTarget::Other(bit));
        rest &= !bit;
    }
    out
}

/// Why a render process died, as CEF reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessTerminationStatus {
    /// Ended abnormally, with no more specific reason.
    Abnormal,
    /// Killed from outside, e.g. by a task manager or a signal.
    Killed,
    /// Crashed.
    Crashed,
    /// Ran out of memory. Reloading on a loop will only repeat this.
    OutOfMemory,
    /// The process never started.
    LaunchFailed,
    /// Failed an integrity check.
    IntegrityFailure,
    /// A status this build of `welding` does not recognise; the raw value is
    /// carried so a host can still log something useful.
    Unknown(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FocusReason {
    /// The host handed focus over, for example after a click.
    Programmatic,
    /// The user tabbed forward into the webview.
    Next,
    /// The user shift-tabbed into the webview.
    Previous,
}

// ── Navigation event ─────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum NavigationEvent {
    LoadStart {
        url: String,
    },
    LoadEnd {
        url: String,
        http_status: i32,
    },
    LoadError {
        url: String,
        error_code: i32,
        error_text: String,
    },
    TitleChanged {
        title: String,
    },
    AddressChanged {
        url: String,
    },
    /// The render process backing this browser died. The browser object
    /// itself survives, and `reload()` brings the page back: Chromium spawns a
    /// fresh renderer for the next navigation. `status` says which kind of
    /// death it was, which is what decides whether reloading is sensible --
    /// retrying an `OutOfMemory` in a loop just kills the machine slower.
    ContentProcessTerminated {
        status: ProcessTerminationStatus,
        /// CEF's error code, 0 when it supplies none.
        error_code: i32,
        /// CEF's description, empty when it supplies none.
        error_string: String,
    },
    /// A page tried to open a window and welding cancelled it. See
    /// [`CefSurfaceConfig::popup_policy`] for the alternatives.
    NewWindowRequested {
        url: String,
        user_gesture: bool,
    },
    /// A print needs its dialog (Linux only), from [`CefSurfaceProducer::print`]
    /// or the page's own `window.print()`.
    ///
    /// Answer with [`CefSurfaceProducer::continue_print`] or
    /// [`CefSurfaceProducer::cancel_print`], quoting `id`. If
    /// `CefSurfaceConfig::handle_print_requests` is off, or another print is
    /// still open, `welding` has already cancelled it and the id is spent.
    PrintRequested {
        id: PrintId,
        /// Whether `PrintLayout::selection_only` has something to print.
        has_selection: bool,
    },
    /// The pages are rendered and ready to spool. `pdf` is CEF's temporary
    /// file: spool or copy it, then call [`CefSurfaceProducer::finish_print`],
    /// which deletes it.
    PrintJobReady {
        id: PrintId,
        title: String,
        pdf: std::path::PathBuf,
    },
    /// The print is over and its id is spent, whether it was spooled,
    /// cancelled, or failed to render. It does not mean paper came out: only
    /// the host's spooler knows that.
    PrintEnded {
        id: PrintId,
    },
    /// A page opened a window under
    /// [`PopupAction::OpenSurface`](crate::PopupAction::OpenSurface). Collect
    /// the new surface with the producer's `take_popup_browser(id)`, then drive
    /// it like any other. A page can close its own popup, so poll
    /// [`CefSurfaceProducer::is_closed`] on it.
    PopupBrowserOpened {
        id: crate::PopupBrowserId,
        url: String,
        user_gesture: bool,
        /// The surface's first size, in physical pixels.
        size: PhysicalSize<u32>,
    },
    /// A `print_to_pdf` finished. `ok` is false when Chromium could not write
    /// the file; the path is the one that was asked for either way.
    PdfPrintFinished {
        path: std::path::PathBuf,
        ok: bool,
    },
    /// The page began a drag that must be driven by the host's native drag
    /// loop. CEF cannot manufacture an OS drag manager for a windowless
    /// surface, so the host receives a portable copy of the payload, starts
    /// its toolkit drag, and then calls [`CefSurfaceProducer::finish_drag_source`].
    ///
    /// `x` and `y` are physical pixels relative to the view. `allowed_operations`
    /// is a set, because the destination chooses the final effect.
    DragStarted {
        payload: DragPayload,
        allowed_operations: DragOperations,
        x: i32,
        y: i32,
    },
    /// How a page search is going. Chromium reports progressively: several of
    /// these arrive for one search as more of the page is scanned, and
    /// `final_update` marks the last.
    FindResult {
        /// How many matches so far.
        count: i32,
        /// Which match is highlighted, 1-based. 0 when there is none.
        active_match: i32,
        /// The last update for this search.
        final_update: bool,
    },
    /// The user right-clicked, and the host should draw its own menu.
    ///
    /// CEF's own menu is inert under windowless rendering — there is no window
    /// to put it in — so `welding` suppresses it and reports this instead. A
    /// host that ignores the event gets what it got before: nothing on
    /// right-click.
    ///
    /// `x` and `y` are **physical** pixels, like every other coordinate in this
    /// API. CEF reports them in DIP; they are converted on the way out.
    ContextMenuRequested {
        x: i32,
        y: i32,
        /// What was under the cursor: page, frame, link, media, selection,
        /// editable. More than one at once is normal.
        targets: Vec<ContextMenuTarget>,
        /// The link's href, when the click was on a link.
        link_url: String,
        /// The media element's source, when the click was on one.
        source_url: String,
        /// The page's own URL.
        page_url: String,
        /// Any selected text under the cursor.
        selection_text: String,
    },
    /// A page asked for something Chromium gates behind a prompt: the
    /// camera, the microphone, the user's location, notifications.
    ///
    /// Answer with [`CefSurfaceProducer::grant_permission`] or
    /// [`CefSurfaceProducer::deny_permission`], quoting `id`. If
    /// `CefSurfaceConfig::handle_permission_requests` is off, `welding` has
    /// already denied it and this is a notification rather than a question.
    PermissionRequested {
        id: PermissionId,
        /// The origin asking, e.g. `https://example.com/`.
        origin: String,
        /// What was asked for. Bits this build does not name still arrive, as
        /// `PermissionKind::Other`.
        permissions: Vec<PermissionKind>,
        /// CEF's raw bitmask, for hosts that want to be exact.
        raw: u32,
    },
    /// A server or proxy demanded credentials.
    ///
    /// Carries no credentials, only the challenge. Answer with
    /// [`CefSurfaceProducer::answer_auth`] or decline with
    /// [`CefSurfaceProducer::cancel_auth`], quoting `id`. If
    /// `CefSurfaceConfig::handle_auth_challenges` is left off, `welding` has
    /// already declined it by the time this arrives and the id is spent — the
    /// event is then a notification, not a question.
    ///
    /// CEF has one challenge channel and reports whether it came from a proxy;
    /// it does not say whether a page load or a download provoked it, so
    /// unlike `scrying` there is no page/download split to report.
    AuthChallenged {
        id: AuthId,
        /// The URL whose load triggered the challenge.
        url: String,
        /// Host the credentials are for.
        host: String,
        port: u16,
        realm: String,
        /// e.g. `basic`, `digest`, `negotiate`.
        scheme: String,
        /// True when a proxy is asking rather than the origin server.
        is_proxy: bool,
    },
    /// A download began. `welding` has already chosen `destination_path`
    /// under the configured download directory and accepted the transfer; the
    /// host owns any UI. The `id` ties the later events to this one.
    DownloadStarted {
        id: DownloadId,
        url: String,
        suggested_filename: String,
        destination_path: std::path::PathBuf,
        /// What the server announced, when it announced anything.
        total_bytes_expected: Option<u64>,
    },
    /// Throttled progress, at most ten a second per download, plus a final one
    /// when it finishes. `bytes_received` is cumulative.
    DownloadProgress {
        id: DownloadId,
        bytes_received: u64,
        total_bytes_expected: Option<u64>,
    },
    /// A download ended. `error` is `Some` when it failed, in which case the
    /// file may be partial or absent. Host-driven cancellation arrives as
    /// `DownloadCancelled` instead.
    DownloadFinished {
        id: DownloadId,
        destination_path: std::path::PathBuf,
        error: Option<String>,
    },
    /// A download was cancelled, either by `cancel_download` or by CEF.
    ///
    /// There is no resume blob: CEF exposes live pause and resume on a running
    /// download but nothing that survives the process, so a cancelled download
    /// starts over.
    DownloadCancelled {
        id: DownloadId,
        destination_path: std::path::PathBuf,
    },
    ConsoleMessage {
        level: i32,
        message: String,
        source: String,
        line: i32,
    },
}

#[cfg(test)]
mod context_menu_tests {
    use super::*;

    #[test]
    fn the_flags_seen_from_a_real_right_click_decode() {
        // Observed: a right-click on plain page text reported 3.
        assert_eq!(
            context_menu_targets(3),
            vec![ContextMenuTarget::Page, ContextMenuTarget::Frame]
        );
    }

    #[test]
    fn a_link_inside_a_page_reports_both() {
        let got = context_menu_targets(1 | 1 << 2);
        assert!(got.contains(&ContextMenuTarget::Page));
        assert!(got.contains(&ContextMenuTarget::Link));
    }

    #[test]
    fn an_unnamed_flag_is_reported_not_dropped() {
        let odd = 1 << 20;
        assert_eq!(
            context_menu_targets(odd),
            vec![ContextMenuTarget::Other(odd)]
        );
    }

    #[test]
    fn nothing_under_the_cursor_decodes_to_nothing() {
        assert!(context_menu_targets(0).is_empty());
    }

    #[test]
    fn drag_effects_are_a_set_not_a_single_choice() {
        let effects = DragOperations::COPY | DragOperations::MOVE;
        assert_eq!(effects.0, 0b1_0001);
        assert_eq!(DragOperations::NONE.0, 0);
    }
}
