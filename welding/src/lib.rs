// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

#![doc = include_str!("../README.md")]
// The subprocess-tax doc examples exist to show WHERE in `main` the call must
// sit, so their `fn main` wrapper is the point, not boilerplate.
#![allow(clippy::needless_doctest_main)]

// Alias the feature-selected wgpu family back to the plain crate names. Public
// re-exports let hosts name the exact Device/Texture types welding expects.
#[cfg(feature = "wgpu-30")]
pub extern crate wgpu_30 as wgpu;
#[cfg(feature = "wgpu-30")]
pub extern crate wgpu_hal_30 as wgpu_hal;

#[cfg(all(feature = "wgpu-29", not(feature = "wgpu-30")))]
pub extern crate wgpu_29 as wgpu;
#[cfg(all(feature = "wgpu-29", not(feature = "wgpu-30")))]
pub extern crate wgpu_hal_29 as wgpu_hal;

#[cfg(all(
    feature = "wgpu-28",
    not(feature = "wgpu-29"),
    not(feature = "wgpu-30")
))]
pub extern crate wgpu_28 as wgpu;
#[cfg(all(
    feature = "wgpu-28",
    not(feature = "wgpu-29"),
    not(feature = "wgpu-30")
))]
pub extern crate wgpu_hal_28 as wgpu_hal;

#[cfg(not(any(feature = "wgpu-28", feature = "wgpu-29", feature = "wgpu-30")))]
compile_error!(
    "welding needs a host wgpu feature: enable `wgpu-30` (default), `wgpu-29`, or `wgpu-28`"
);

// File-descriptor numbers are process-wide and may be reused immediately after
// close. Tests which assert descriptor ownership must share one lock across
// modules or a parallel test can make a closed descriptor appear live again.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn lock_fd_table() -> std::sync::MutexGuard<'static, ()> {
    static FD_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    FD_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Lock callback-shared state without turning an earlier panic into a second
/// panic at the CEF FFI boundary. Poisoned state remains available for the
/// caller to handle or conservatively ignore.
pub(crate) fn callback_lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Keep Rust unwinding inside the process when an embedder callback, logger,
/// or CEF handler panics. CEF callbacks are an FFI boundary: unwinding through
/// them is undefined behavior. The fallback is deliberately the Rust default
/// for the callback's return type; security-sensitive integer callbacks use
/// `callback_boundary_or` with a deny/cancel value.
pub(crate) fn callback_boundary<T: Default>(f: impl FnOnce() -> T) -> T {
    callback_boundary_or(T::default(), f)
}

pub(crate) fn callback_boundary_or<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    callback_boundary_on_panic(f, fallback, || {})
}

// A user-supplied panic payload can itself panic on drop. Run its destructor
// behind a second boundary; leak only the secondary payload in that case.
fn discard_callback_panic(payload: Box<dyn std::any::Any + Send>) {
    if let Err(second) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
        std::mem::forget(second);
    }
}

pub(crate) fn callback_boundary_on_panic<T>(
    f: impl FnOnce() -> T,
    fallback: T,
    on_panic: impl FnOnce(),
) -> T {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => {
            discard_callback_panic(payload);
            // The fallback itself is also foreign-callback work. Contain a
            // panic there too rather than letting it escape into CEF.
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(on_panic)) {
                discard_callback_panic(payload);
            }
            fallback
        },
    }
}

#[cfg(test)]
mod callback_lock_tests {
    #[test]
    fn a_panicking_payload_destructor_cannot_escape_the_callback() {
        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("payload destructor");
            }
        }
        let ret = super::callback_boundary_or(7, || std::panic::panic_any(PanicOnDrop));
        assert_eq!(ret, 7);
    }

    #[test]
    fn poisoned_callback_state_remains_lockable() {
        let mutex = std::sync::Mutex::new(7);
        let _ = std::panic::catch_unwind(|| {
            let _guard = mutex.lock().expect("first lock");
            panic!("poison test");
        });
        assert_eq!(*super::callback_lock(&mutex), 7);
    }

    #[test]
    fn injected_panic_returns_through_callback_boundary() {
        let returned = super::callback_boundary_or(17, || -> i32 {
            panic!("injected callback panic");
        });
        assert_eq!(returned, 17);
    }

    #[test]
    fn callback_panic_uses_conservative_continuation_then_fallback() {
        let denied = std::cell::Cell::new(false);
        let returned = super::callback_boundary_on_panic(
            || -> i32 {
                panic!("injected permission callback panic");
            },
            1,
            || denied.set(true),
        );
        assert_eq!(returned, 1);
        assert!(denied.get());
    }
}

pub mod error;
pub mod native_frame;
pub mod runtime;
pub mod surface;
mod transfer;
pub use transfer::FrameTransfer;

#[cfg(target_os = "macos")]
mod wgpu_compat;

// Only the producers consume this, and they are cef-runtime-only. The logic is
// worth unit-testing either way, so allow rather than cfg the module out.
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
pub mod app;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod auth;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod cookies;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod cursor;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod devtools;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod downloads;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod ime;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod page_messages;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod permissions;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod popup;
// Only the Linux producer drives this; the other two use a native dialog.
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod popup_browser;
#[cfg_attr(
    not(all(feature = "cef-runtime", target_os = "linux")),
    allow(dead_code)
)]
mod print;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod url_scheme;
#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
mod view;

#[cfg(feature = "cef-runtime")]
mod cef_input;
#[cfg(feature = "cef-runtime")]
mod drag;
#[cfg(feature = "cef-runtime")]
mod profile;
#[cfg(feature = "cef-runtime")]
mod snapshot;

#[cfg(windows)]
pub mod windows_cef;

#[cfg(target_os = "macos")]
pub mod macos_cef;

#[cfg(target_os = "linux")]
pub mod linux_cef;

// ── Platform aliases (mirrors wgpu-scry's PlatformWebSurfaceProducer pattern) ─

#[cfg(windows)]
pub use windows_cef::{
    WindowsCefConfig as PlatformCefConfig, WindowsCefProducer as PlatformCefProducer,
};

#[cfg(target_os = "macos")]
pub use macos_cef::{MacosCefConfig as PlatformCefConfig, MacosCefProducer as PlatformCefProducer};

#[cfg(target_os = "linux")]
pub use linux_cef::{LinuxCefConfig as PlatformCefConfig, LinuxCefProducer as PlatformCefProducer};

// ── Flat re-exports ───────────────────────────────────────────────────────────

pub use auth::AuthId;
pub use downloads::DownloadId;
pub use error::WeldError;
#[cfg(windows)]
pub use native_frame::ReusableImportedTexture;
#[cfg(target_os = "linux")]
pub use native_frame::build_dmabuf_capable_device;
pub use native_frame::{
    HostWgpuContext, ImportError, ImportedTexture, InteropBackend, NativeFrame, NativeFrameKind,
    NativeFramePixelFormat, WgpuTextureImporter,
};
pub use permissions::{PermissionId, PermissionKind};
pub use popup_browser::{
    MAX_UNCLAIMED as MAX_UNCLAIMED_POPUP_BROWSERS, PopupAction, PopupBrowserId, PopupDisposition,
    PopupPolicy, PopupRequest,
};
pub use print::{PrintId, PrintLayout, PrintPaper};
#[cfg(all(feature = "cef-runtime", target_os = "windows"))]
pub use runtime::CefWindowsSandboxContext;
pub use runtime::{CefLogSeverity, CefRuntime, CefRuntimeConfig, CefSandboxMode};
pub use surface::{
    BrowserFeatureStatus, CefSurfaceCapabilities, CefSurfaceConfig, CefSurfaceEvent,
    CefSurfaceMode, CefSurfaceProducer, ContextMenuTarget, Cookie, CursorShape, DragEventKind,
    DragFile, DragInput, DragOperations, DragPayload, EventModifiers, FocusReason, ImeComposition,
    KeyEventKind, KeyboardInput, MouseAction, MouseButton, MouseInput, NavigationEvent,
    PointerDevice, PointerInput, PopupRect, PopupSurface, ProcessTerminationStatus, SameSite,
    SnapshotPngCompletion, SnapshotRequestId, TouchPhase, WebRequestId, ZoomCommand,
};
pub use url_scheme::{
    UrlScheme, UrlSchemeBodyPart, UrlSchemeHandler, UrlSchemeRequest, UrlSchemeResponder,
    UrlSchemeResponse, UrlSchemeRoute,
};
// scry-names alias begin
#[allow(deprecated)]
pub use surface::{ContactDevice, FocusDirection, KeyEvent, MouseEvent, TouchInput};
// scry-names alias end
