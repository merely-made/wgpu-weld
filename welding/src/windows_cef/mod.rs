// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Windows CEF producer: accelerated OSR via `OnAcceleratedPaint`.
//!
//! # Handle lifetime
//!
//! `CefAcceleratedPaintInfo::shared_texture_handle` is callback-scoped. Under
//! `cef-runtime` the `on_accelerated_paint` callback calls `DuplicateHandle`
//! and copies into an application-owned texture before returning. The copied
//! shared handle crosses the callback boundary; callers may either let Weld
//! import it or take it through [`WindowsCefProducer::acquire_native_frame`].
//!
//! # Threading
//!
//! CEF invokes `on_accelerated_paint` on the render thread. The host calls
//! `acquire_frame` and browser-control methods from the winit/wgpu thread.
//! The copied-frame and browser slots are protected by `Mutex`. On Windows,
//! CEF owns its dedicated UI thread and proxies browser-control operations
//! called from the host thread.

#[cfg(feature = "cef-runtime")]
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicI32, Ordering},
};

use dpi::PhysicalSize;

#[cfg(feature = "cef-runtime")]
use crate::native_frame::{D3d11CallbackFrameCopier, WgpuTextureImporter};
use crate::{
    error::WeldError,
    native_frame::{Dx12SharedTexture, HostWgpuContext, ImportedTexture, NativeFrame},
    runtime::CefRuntime,
    surface::{
        CefSurfaceConfig, CefSurfaceEvent, CefSurfaceMode, CefSurfaceProducer, FocusReason,
        KeyboardInput, MouseInput, WebEventQueue, WebRequestId,
    },
};

#[cfg(feature = "cef-runtime")]
use cef::{
    ImplAuthCallback, ImplBrowser, ImplBrowserHost, ImplFrame, ImplListValue,
    ImplMediaAccessCallback, ImplPermissionPromptCallback, ImplProcessMessage,
};

// ── Public config ─────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct WindowsCefConfig {
    pub surface: CefSurfaceConfig,
}

// ── Shared callback state ─────────────────────────────────────────────────────

// Under cef-runtime the render handler and the producer share this Arc so that
// resize() can update the size the render handler reports in view_rect().
#[cfg(feature = "cef-runtime")]
#[derive(Clone)]
struct WeldRenderHandlerInner {
    frame_slot: Arc<Mutex<Option<Dx12SharedTexture>>>,
    cpu_frame_slot: Arc<Mutex<Option<crate::native_frame::CpuBitmap>>>,
    cpu_popup_slot: Arc<Mutex<Option<crate::native_frame::CpuBitmap>>>,
    frame_transfer: crate::FrameTransfer,
    saw_cpu_frame: Arc<AtomicBool>,
    frame_error: Arc<Mutex<Option<String>>>,
    popup_error: Arc<Mutex<Option<String>>>,
    popup_slot: Arc<Mutex<Option<Dx12SharedTexture>>>,
    popup: Arc<crate::popup::PopupState>,
    cursor: Arc<crate::cursor::LatestCursor>,
    ime: Arc<crate::ime::LatestComposition>,
    next_generation: Arc<AtomicU64>,
    callback_copier: Option<Arc<D3d11CallbackFrameCopier>>,
    copy_failed: Arc<AtomicBool>,
    events: Arc<WebEventQueue>,
    metrics: Arc<Mutex<crate::view::ViewMetrics>>,
}

#[cfg(feature = "cef-runtime")]
#[derive(Clone)]
struct WeldLifeSpanState {
    closed: Arc<AtomicBool>,
    close_requested: Arc<AtomicBool>,
    /// `create_browser` is asynchronous. Keep the host's requested visibility
    /// until `on_after_created` has a BrowserHost to receive it.
    visible: Arc<AtomicBool>,
    browser_id: Arc<AtomicI32>,
    browser: Arc<Mutex<Option<cef::Browser>>>,
    scripts: Arc<crate::app::PendingScripts>,
    cookies: Arc<crate::cookies::CookieJar>,
}

// ── cef-runtime: render handler + client ─────────────────────────────────────

// too_many_arguments: CEF vtable glue takes one argument per handler; the
// signatures are dictated by CEF, and a params struct would carry the same names.
#[allow(clippy::too_many_arguments)]
#[cfg(feature = "cef-runtime")]
mod cef_backed;

// ── Producer struct ───────────────────────────────────────────────────────────

pub struct WindowsCefProducer {
    browser_id: Arc<AtomicI32>,
    #[cfg(feature = "cef-runtime")]
    browser: Arc<Mutex<Option<cef::Browser>>>,
    #[cfg(feature = "cef-runtime")]
    metrics: Arc<Mutex<crate::view::ViewMetrics>>,
    #[cfg(feature = "cef-runtime")]
    closed: Arc<AtomicBool>,
    #[cfg(feature = "cef-runtime")]
    close_requested: Arc<AtomicBool>,
    #[cfg(feature = "cef-runtime")]
    visible: Arc<AtomicBool>,
    frame_slot: Arc<Mutex<Option<Dx12SharedTexture>>>,
    #[cfg(feature = "cef-runtime")]
    cpu_frame_slot: Arc<Mutex<Option<crate::native_frame::CpuBitmap>>>,
    #[cfg(feature = "cef-runtime")]
    cpu_popup_slot: Arc<Mutex<Option<crate::native_frame::CpuBitmap>>>,
    frame_transfer: crate::FrameTransfer,
    accelerated_enabled: bool,
    #[cfg(feature = "cef-runtime")]
    saw_cpu_frame: Arc<AtomicBool>,
    #[cfg(feature = "cef-runtime")]
    frame_error: Arc<Mutex<Option<String>>>,
    #[cfg(feature = "cef-runtime")]
    popup_error: Arc<Mutex<Option<String>>>,
    #[cfg(feature = "cef-runtime")]
    callback_copier: Option<Arc<D3d11CallbackFrameCopier>>,
    #[cfg(feature = "cef-runtime")]
    popup_slot: Arc<Mutex<Option<Dx12SharedTexture>>>,
    #[cfg(feature = "cef-runtime")]
    popup: Arc<crate::popup::PopupState>,
    #[cfg(feature = "cef-runtime")]
    cursor: Arc<crate::cursor::LatestCursor>,
    #[cfg(feature = "cef-runtime")]
    ime: Arc<crate::ime::LatestComposition>,
    #[cfg(feature = "cef-runtime")]
    downloads: Arc<crate::downloads::Downloads>,
    #[cfg(feature = "cef-runtime")]
    auth: Arc<crate::auth::AuthChallenges>,
    #[cfg(feature = "cef-runtime")]
    permissions: Arc<crate::permissions::Permissions>,
    #[cfg(feature = "cef-runtime")]
    devtools: Arc<crate::devtools::DevToolsChannel>,
    #[cfg(feature = "cef-runtime")]
    snapshots: Arc<crate::snapshot::SnapshotChannel>,
    /// Keeps the CDP subscription alive: dropping the registration
    /// unsubscribes, so the observer must outlive the producer's interest.
    #[cfg(feature = "cef-runtime")]
    _devtools_registration: Option<cef::Registration>,
    #[cfg(feature = "cef-runtime")]
    cookies: Arc<crate::cookies::CookieJar>,
    #[cfg(feature = "cef-runtime")]
    scripts: Arc<crate::app::PendingScripts>,
    #[cfg(feature = "cef-runtime")]
    next_snapshot_id: i32,
    #[cfg(feature = "cef-runtime")]
    popups: Arc<crate::popup_browser::PopupBrowsers<Self>>,
    events: Arc<WebEventQueue>,
    size: PhysicalSize<u32>,
}

// Safety: cef::Browser wraps *mut CEF objects whose ref-counts are
// thread-safe. On Windows, CEF runs a supported dedicated UI thread and proxies
// browser-host operations from the host thread to that UI thread.
#[cfg(feature = "cef-runtime")]
unsafe impl Send for WindowsCefProducer {}

// needless_return: cfg-dispatch bodies end in `return X;` because a cfg-gated
// scaffold block follows; when the runtime arm is the only one compiled the
// return looks needless to clippy but the idiom requires it.
#[allow(clippy::needless_return)]
impl WindowsCefProducer {
    pub fn reusable_backpressure_count(&self) -> u64 {
        #[cfg(feature = "cef-runtime")]
        {
            self.callback_copier
                .as_ref()
                .map_or(0, |copier| copier.backpressure_count())
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            0
        }
    }

    /// Create a CEF browser in OSR (windowless + shared-texture) mode.
    ///
    /// Under `cef-runtime`: wires the CEF `Client` + `RenderHandler` vtables,
    /// starts async browser creation, and returns a producer whose browser slot
    /// is populated by `on_after_created`. Requires [`CefRuntime::initialize`]
    /// to have been called.
    ///
    /// Without `cef-runtime`: returns `Err(SurfaceCreation(...))` — vtable
    /// wiring is pending `cef-runtime` enablement.
    pub fn new(
        _runtime: &CefRuntime,
        config: WindowsCefConfig,
        host_ctx: &HostWgpuContext,
    ) -> Result<Self, WeldError> {
        Self::new_with_transfer(_runtime, config, host_ctx, crate::FrameTransfer::PreferGpu)
    }

    /// Create a producer with an explicit GPU/CPU source-transfer policy.
    pub fn new_with_transfer(
        _runtime: &CefRuntime,
        config: WindowsCefConfig,
        host_ctx: &HostWgpuContext,
        frame_transfer: crate::FrameTransfer,
    ) -> Result<Self, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let url: cef::CefString = config.surface.initial_url.as_str().into();
            let mut request_context = crate::profile::create(_runtime, &config.surface)?;
            let (mut wired, producer) =
                Self::wire(config.surface, host_ctx.clone(), frame_transfer)?;
            let create_started = cef::browser_host_create_browser(
                Some(&wired.window_info),
                Some(&mut wired.client),
                Some(&url),
                Some(&wired.settings),
                wired.extra_info.as_mut(),
                Some(&mut request_context),
            );
            if create_started == 0 {
                return Err(WeldError::SurfaceCreation(
                    "browser_host_create_browser returned false".into(),
                ));
            }

            return Ok(producer);
        }

        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (_runtime, config, host_ctx, frame_transfer);
            Err(WeldError::SurfaceCreation(
                "Windows CEF vtable wiring requires the `cef-runtime` feature".into(),
            ))
        }
    }

    pub fn is_closed(&self) -> bool {
        #[cfg(feature = "cef-runtime")]
        {
            self.closed.load(Ordering::Acquire) && self.popups.unclaimed_closed()
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            self.browser_id.load(Ordering::Acquire) == 0
        }
    }

    /// Take the newest application-owned CEF frame without importing it.
    ///
    /// This is the neutral-host path: the returned frame owns its Win32 shared
    /// handle. Prefer handing it to `WgpuTextureImporter`, which converts the
    /// handle into the next RAII owner exactly once. Callers that use the raw
    /// escape hatch are responsible for closing the handle themselves. Calling
    /// this and `CefSurfaceProducer::acquire_frame` are alternatives; each
    /// consumes the single-slot mailbox.
    pub fn acquire_native_frame(&mut self) -> Option<Dx12SharedTexture> {
        self.frame_slot.lock().unwrap().take()
    }

    #[cfg(feature = "cef-runtime")]
    fn browser(&self) -> Option<cef::Browser> {
        self.browser.lock().unwrap().clone()
    }

    /// Build a surface's handlers and its producer. CEF's own thread delivers
    /// the browser later, into the slot the two share.
    #[cfg(feature = "cef-runtime")]
    fn wire(
        config: CefSurfaceConfig,
        host_ctx: HostWgpuContext,
        frame_transfer: crate::FrameTransfer,
    ) -> Result<(crate::popup_browser::Wired, Self), WeldError> {
        let initial_size = config.initial_size;
        let frame_slot = Arc::new(Mutex::new(None));
        let cpu_frame_slot = Arc::new(Mutex::new(None));
        let cpu_popup_slot = Arc::new(Mutex::new(None));
        let saw_cpu_frame = Arc::new(AtomicBool::new(false));
        let frame_error = Arc::new(Mutex::new(None));
        let popup_error = Arc::new(Mutex::new(None));
        let next_generation = Arc::new(AtomicU64::new(0));
        let events = Arc::new(WebEventQueue::default());
        let metrics = Arc::new(Mutex::new(crate::view::ViewMetrics::new(
            initial_size,
            config.scale_factor,
        )));
        let closed = Arc::new(AtomicBool::new(false));
        let close_requested = Arc::new(AtomicBool::new(false));
        let visible = Arc::new(AtomicBool::new(true));
        let browser_id = Arc::new(AtomicI32::new(0));
        let browser = Arc::new(Mutex::new(None));
        let accelerated_enabled = frame_transfer != crate::FrameTransfer::CpuOnly
            && host_ctx.backend == crate::native_frame::InteropBackend::Dx12;
        if frame_transfer == crate::FrameTransfer::GpuOnly && !accelerated_enabled {
            return Err(crate::native_frame::ImportError::BackendMismatch {
                frame: crate::native_frame::NativeFrameKind::Dx12SharedTexture,
                wgpu: host_ctx.backend,
            }
            .into());
        }
        let callback_copier = if accelerated_enabled {
            match D3d11CallbackFrameCopier::new(&host_ctx) {
                Ok(copier) => Some(Arc::new(copier)),
                Err(error) if frame_transfer == crate::FrameTransfer::PreferGpu => {
                    log::warn!("CEF will use software paint: {error}");
                    None
                },
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        let accelerated_enabled = callback_copier.is_some();
        let copy_failed = Arc::new(AtomicBool::new(false));

        let popup_slot: Arc<Mutex<Option<Dx12SharedTexture>>> = Arc::new(Mutex::new(None));
        let popup = Arc::new(crate::popup::PopupState::default());
        let cursor = Arc::new(crate::cursor::LatestCursor::default());
        let ime = Arc::new(crate::ime::LatestComposition::default());
        let cookies = Arc::new(crate::cookies::CookieJar::new(events.clone()));
        let scripts = Arc::new(crate::app::PendingScripts::new(events.clone()));
        let downloads = Arc::new(crate::downloads::Downloads::default());
        let auth = Arc::new(crate::auth::AuthChallenges::default());
        auth.set_enabled(config.handle_auth_challenges);

        let created = Arc::new(crate::popup_browser::CreatedHook::default());
        let popups = crate::popup_browser::PopupBrowsers::new(
            config.clone(),
            metrics.clone(),
            events.clone(),
            Box::new(move |config| {
                let (wired, producer) = Self::wire(config, host_ctx.clone(), frame_transfer)?;
                // `on_after_created` has already stored the browser.
                let finish: crate::popup_browser::Finish<Self> = Box::new(move |_| producer);
                Ok((wired, finish))
            }),
        );

        let inner = WeldRenderHandlerInner {
            frame_slot: frame_slot.clone(),
            cpu_frame_slot: cpu_frame_slot.clone(),
            cpu_popup_slot: cpu_popup_slot.clone(),
            frame_transfer,
            saw_cpu_frame: saw_cpu_frame.clone(),
            frame_error: frame_error.clone(),
            popup_error: popup_error.clone(),
            popup_slot: popup_slot.clone(),
            popup: popup.clone(),
            cursor: cursor.clone(),
            ime: ime.clone(),
            next_generation,
            callback_copier: callback_copier.clone(),
            copy_failed,
            events: events.clone(),
            metrics: metrics.clone(),
        };
        let life_span_state = WeldLifeSpanState {
            closed: closed.clone(),
            close_requested: close_requested.clone(),
            visible: visible.clone(),
            browser_id: browser_id.clone(),
            browser: browser.clone(),
            scripts: scripts.clone(),
            cookies: cookies.clone(),
        };

        let render_handler = cef_backed::WeldRenderHandler::build(inner.clone());
        let life_span_handler = cef_backed::WeldLifeSpanHandler::build(
            life_span_state,
            popups.clone(),
            created.clone(),
        );
        let load_handler = cef_backed::WeldLoadHandler::build(inner.clone());
        let display_handler = cef_backed::WeldDisplayHandler::build(inner);
        let request_handler =
            cef_backed::WeldRequestHandler::build(events.clone(), auth.clone(), scripts.clone());
        downloads.set_dir(config.download_dir.clone());
        let download_handler =
            cef_backed::WeldDownloadHandler::build(events.clone(), downloads.clone());
        let devtools = Arc::new(crate::devtools::DevToolsChannel::default());
        devtools.set_enabled(config.devtools_protocol);
        let snapshots = Arc::new(crate::snapshot::SnapshotChannel::default());
        let permissions = Arc::new(crate::permissions::Permissions::default());
        permissions.set_enabled(config.handle_permission_requests);
        let permission_handler =
            cef_backed::WeldPermissionHandler::build(events.clone(), permissions.clone());
        let context_menu_handler =
            cef_backed::WeldContextMenuHandler::build(events.clone(), metrics.clone());
        let find_handler = cef_backed::WeldFindHandler::build(events.clone());
        let client = cef_backed::WeldClient::build(
            render_handler,
            life_span_handler,
            load_handler,
            display_handler,
            request_handler,
            download_handler,
            permission_handler,
            context_menu_handler,
            find_handler,
            scripts.clone(),
            events.clone(),
            config.page_messages,
        );

        let window_info = cef::WindowInfo {
            windowless_rendering_enabled: 1,
            shared_texture_enabled: i32::from(accelerated_enabled),
            // CEF self-drives paints at `windowless_frame_rate`. Setting
            // this to 1 requires the host to call SendExternalBeginFrame.
            external_begin_frame_enabled: 0,
            ..Default::default()
        };
        let browser_settings = cef::BrowserSettings {
            windowless_frame_rate: 60,
            background_color: config.cef_background_color(),
            ..Default::default()
        };
        let wired = crate::popup_browser::Wired {
            client,
            window_info,
            settings: browser_settings,
            extra_info: crate::page_messages::extra_info(config.page_messages),
            created,
        };
        let producer = WindowsCefProducer {
            browser_id,
            browser,
            metrics,
            closed,
            close_requested,
            visible,
            frame_slot,
            cpu_frame_slot,
            cpu_popup_slot,
            frame_transfer,
            accelerated_enabled,
            saw_cpu_frame,
            frame_error,
            popup_error,
            callback_copier,
            popup_slot,
            popup,
            cursor,
            ime,
            cookies,
            scripts,
            downloads,
            auth,
            permissions,
            devtools: devtools.clone(),
            snapshots,
            _devtools_registration: None,
            next_snapshot_id: 1,
            popups,
            events,
            size: initial_size,
        };
        Ok((wired, producer))
    }

    /// Take a popup surface announced by
    /// [`NavigationEvent::PopupBrowserOpened`](crate::NavigationEvent::PopupBrowserOpened).
    ///
    /// It is an ordinary producer from here on: the host drives it, and closes
    /// it before dropping it. Popups nobody took close with their opener.
    pub fn take_popup_browser(&mut self, id: crate::PopupBrowserId) -> Option<Self> {
        #[cfg(feature = "cef-runtime")]
        {
            return self.popups.take(id);
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = id;
            None
        }
    }
}

// ── CefSurfaceProducer impl ───────────────────────────────────────────────────

// unreachable_code: cfg-gated fallback Errs are unreachable on the cef-runtime path.
// unused_variables/mut: parameters used only in cfg(cef-runtime) branches appear unused on scaffold path.
// needless_return: cfg-dispatch bodies end in `return X;` so the scaffold block can follow.
#[allow(
    unreachable_code,
    unused_mut,
    unused_variables,
    clippy::needless_return
)]
impl WindowsCefProducer {
    /// Answer a held permission request. Media hands back the subset being
    /// granted, everything else an accept/deny result.
    fn answer_permission(
        &mut self,
        id: crate::PermissionId,
        granted: bool,
    ) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let Some(pending) = self.permissions.take(id) else {
                return Err(WeldError::PlatformUnsupported(
                    "no permission request is waiting on that id",
                ));
            };
            match pending {
                crate::permissions::Pending::Prompt(callback) => {
                    callback.cont(if granted {
                        cef::PermissionRequestResult::ACCEPT
                    } else {
                        cef::PermissionRequestResult::DENY
                    });
                },
                crate::permissions::Pending::Media(callback, requested) => {
                    callback.cont(if granted { requested } else { 0 });
                },
            }
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (id, granted);
            Err(pending("cef_permission_prompt_callback_t"))
        }
    }

    /// Subscribe to CDP if asked and not already subscribed.
    ///
    /// Lazy on purpose: the browser is created asynchronously, so there is no
    /// host to register against until it exists. Dropping the registration
    /// unsubscribes, so it is kept on the producer.
    #[cfg(feature = "cef-runtime")]
    fn ensure_devtools_observer(&mut self) -> Result<(), WeldError> {
        if self._devtools_registration.is_some() {
            return Ok(());
        }
        let Some(host) = self.browser().and_then(|browser| browser.host()) else {
            return Err(WeldError::PlatformUnsupported(
                "the browser is not ready yet",
            ));
        };
        let mut observer =
            cef_backed::WeldDevToolsObserver::build(self.devtools.clone(), self.snapshots.clone());
        self._devtools_registration = host.add_dev_tools_message_observer(Some(&mut observer));
        Ok(())
    }

    #[cfg(feature = "cef-runtime")]
    fn ensure_devtools(&mut self) -> Result<(), WeldError> {
        if !self.devtools.is_enabled() {
            return Err(WeldError::PlatformUnsupported(
                "set CefSurfaceConfig::devtools_protocol to use the DevTools protocol",
            ));
        }
        self.ensure_devtools_observer()
    }

    /// Record a download request. It is applied on that download's next
    /// update, because CEF's download callback exists only inside one.
    fn request_download(
        &mut self,
        id: crate::DownloadId,
        op: crate::downloads::DownloadOp,
    ) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if !self.downloads.is_enabled() {
                return Err(WeldError::PlatformUnsupported(
                    "no download_dir is configured, so there are no downloads to steer",
                ));
            }
            self.downloads.request(id, op);
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (id, op);
            Err(pending("cef_download_item_callback_t"))
        }
    }
}

// unreachable_code: shared fallback tails are unreachable on the cef-runtime path.
// unused_variables: parameters used only in cfg(cef-runtime) branches appear unused on scaffold path.
// needless_return: cfg-dispatch bodies end in `return X;` so the scaffold block can follow.
#[allow(unreachable_code, unused_variables, clippy::needless_return)]
impl CefSurfaceProducer for WindowsCefProducer {
    fn frame_transfer(&self) -> crate::FrameTransfer {
        self.frame_transfer
    }

    fn mode(&self) -> CefSurfaceMode {
        #[cfg(feature = "cef-runtime")]
        if !self.accelerated_enabled {
            return CefSurfaceMode::CpuPaint;
        }
        CefSurfaceMode::AcceleratedPaint
    }

    fn acquire_native_frame(&mut self) -> Option<NativeFrame> {
        self.try_acquire_native_frame().ok().flatten()
    }

    fn try_acquire_native_frame(&mut self) -> Result<Option<NativeFrame>, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let gpu = self
                .frame_slot
                .lock()
                .unwrap()
                .take()
                .map(NativeFrame::Dx12SharedTexture);
            let cpu = || {
                self.cpu_frame_slot
                    .lock()
                    .unwrap()
                    .take()
                    .map(NativeFrame::CpuBitmap)
            };
            match self.frame_transfer {
                crate::FrameTransfer::GpuOnly => match gpu {
                    Some(frame) => Ok(Some(frame)),
                    None => match crate::callback_lock(&self.frame_error).take() {
                        Some(error) => {
                            Err(crate::native_frame::ImportError::FrameCopy(error).into())
                        },
                        None if self.saw_cpu_frame.load(Ordering::Acquire) => {
                            Err(crate::native_frame::ImportError::InvalidFrame(
                                "CEF produced a CPU frame for a GPU-only host",
                            )
                            .into())
                        },
                        None => Ok(None),
                    },
                },
                crate::FrameTransfer::CpuOnly => Ok(cpu()),
                crate::FrameTransfer::PreferGpu => match gpu {
                    Some(frame) => {
                        self.cpu_frame_slot.lock().unwrap().take();
                        crate::callback_lock(&self.frame_error).take();
                        Ok(Some(frame))
                    },
                    None => match cpu() {
                        Some(frame) => {
                            crate::callback_lock(&self.frame_error).take();
                            Ok(Some(frame))
                        },
                        None => match crate::callback_lock(&self.frame_error).take() {
                            Some(error) => {
                                Err(crate::native_frame::ImportError::FrameCopy(error).into())
                            },
                            None => Ok(None),
                        },
                    },
                },
            }
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            Ok(self
                .frame_slot
                .lock()
                .unwrap()
                .take()
                .map(NativeFrame::Dx12SharedTexture))
        }
    }

    fn acquire_frame(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<ImportedTexture>, WeldError> {
        Ok(self
            .acquire_frame_with_mode(ctx)?
            .map(|(texture, _)| texture))
    }

    fn acquire_frame_with_mode(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<(ImportedTexture, CefSurfaceMode)>, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let Some(frame) = self.try_acquire_native_frame()? else {
                return Ok(None);
            };
            let mode = frame.surface_mode();
            let texture = match frame {
                NativeFrame::Dx12SharedTexture(frame) => {
                    WgpuTextureImporter::import_owned_dx12_callback_frame_with_scratch(
                        frame,
                        ctx,
                        self.callback_copier
                            .as_ref()
                            .ok_or(WeldError::PlatformUnsupported(
                                "DX12 frame arrived without an enabled DX12 copier",
                            ))?
                            .cache_flush_buffer(),
                    )?
                },
                frame => WgpuTextureImporter::import(frame, ctx)?,
            };
            Ok(Some((texture, mode)))
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = ctx;
            Err(pending("cef-runtime"))
        }
    }

    fn acquire_reusable_frame(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<crate::ReusableImportedTexture>, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if self.frame_transfer == crate::FrameTransfer::CpuOnly {
                return Err(WeldError::PlatformUnsupported(
                    "the Windows reusable-frame path requires GPU transfer",
                ));
            }
            let Some(callback_copier) = self.callback_copier.as_ref() else {
                return Err(WeldError::PlatformUnsupported(
                    "reusable frames require a DX12 host device",
                ));
            };
            callback_copier.enable_reusable_frames();
            let Some(frame) = self.frame_slot.lock().unwrap().take() else {
                if self.frame_transfer == crate::FrameTransfer::PreferGpu
                    && self.cpu_frame_slot.lock().unwrap().is_some()
                {
                    return Err(crate::native_frame::ImportError::TransferMismatch {
                        requested: self.frame_transfer,
                        supplied: crate::native_frame::NativeFrameKind::CpuBitmap,
                    }
                    .into());
                }
                if let Some(error) = crate::callback_lock(&self.frame_error).take() {
                    return Err(crate::native_frame::ImportError::FrameCopy(error).into());
                }
                return Ok(None);
            };
            let Some(lease) = frame.pool_lease() else {
                // The latest callback may have arrived before the host opted in.
                // Drop it and let CEF's next paint populate the reusable pool.
                return Ok(None);
            };
            if !lease.claim() {
                return Ok(None);
            }
            let frame = WgpuTextureImporter::import_reusable_dx12_callback_frame(
                frame,
                ctx,
                callback_copier.cache_flush_buffer(),
            )?;
            return Ok(Some(frame));
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = ctx;
            Err(WeldError::PlatformUnsupported(
                "reusable frames require the cef-runtime feature",
            ))
        }
    }

    fn acquire_popup(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<crate::surface::PopupSurface>, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let Some(rect) = self.popup.rect_if_visible() else {
                return Ok(None);
            };
            // CEF reports popup geometry in DIP; hosts draw in physical pixels.
            let rect = self.metrics.lock().unwrap().rect_to_physical(rect);
            if self.frame_transfer == crate::FrameTransfer::CpuOnly {
                let Some(bitmap) = self.cpu_popup_slot.lock().unwrap().take() else {
                    return Ok(None);
                };
                let texture = WgpuTextureImporter::import(NativeFrame::CpuBitmap(bitmap), ctx)?;
                return Ok(Some(crate::surface::PopupSurface { texture, rect }));
            }
            let Some(frame) = self.popup_slot.lock().unwrap().take() else {
                if self.frame_transfer == crate::FrameTransfer::PreferGpu {
                    match self.cpu_popup_slot.lock().unwrap().take() {
                        Some(bitmap) => {
                            crate::callback_lock(&self.popup_error).take();
                            let texture =
                                WgpuTextureImporter::import(NativeFrame::CpuBitmap(bitmap), ctx)?;
                            return Ok(Some(crate::surface::PopupSurface { texture, rect }));
                        },
                        None => match crate::callback_lock(&self.popup_error).take() {
                            Some(error) => {
                                return Err(
                                    crate::native_frame::ImportError::FrameCopy(error).into()
                                );
                            },
                            None => return Ok(None),
                        },
                    }
                }
                if let Some(error) = crate::callback_lock(&self.popup_error).take() {
                    return Err(crate::native_frame::ImportError::FrameCopy(error).into());
                }
                if self.frame_transfer == crate::FrameTransfer::GpuOnly
                    && self.saw_cpu_frame.load(Ordering::Acquire)
                {
                    return Err(crate::native_frame::ImportError::InvalidFrame(
                        "CEF produced a CPU frame for a GPU-only host",
                    )
                    .into());
                }
                return Ok(None);
            };
            self.cpu_popup_slot.lock().unwrap().take();
            let texture = WgpuTextureImporter::import_owned_dx12_callback_frame_with_scratch(
                frame,
                ctx,
                self.callback_copier
                    .as_ref()
                    .ok_or(WeldError::PlatformUnsupported(
                        "DX12 frame arrived without an enabled DX12 copier",
                    ))?
                    .cache_flush_buffer(),
            )?;
            return Ok(Some(crate::surface::PopupSurface { texture, rect }));
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            Ok(None)
        }
    }

    fn popup_rect(&self) -> Option<crate::surface::PopupRect> {
        #[cfg(feature = "cef-runtime")]
        {
            let rect = self.popup.rect_if_visible()?;
            return Some(self.metrics.lock().unwrap().rect_to_physical(rect));
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            None
        }
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> Result<(), WeldError> {
        self.size = size;
        #[cfg(feature = "cef-runtime")]
        {
            self.metrics.lock().unwrap().set_size(size);
            if let Some(host) = self.browser().and_then(|browser| browser.host()) {
                host.was_resized();
                // Force a fresh paint for newly exposed regions after resize.
                host.invalidate(cef::PaintElementType::default());
            }
            return Ok(());
        }
        Err(pending("cef_browser_host_t::was_resized"))
    }

    fn request_script_result(&mut self, id: WebRequestId, script: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let Some(frame) = self.browser().and_then(|b| b.main_frame()) else {
                return Err(WeldError::BrowserOp("browser has no main frame yet".into()));
            };
            let name: cef::CefString = crate::app::EVAL_REQUEST.into();
            let Some(mut message) = cef::process_message_create(Some(&name)) else {
                return Err(WeldError::BrowserOp(
                    "could not create a process message".into(),
                ));
            };
            let Some(args) = message.argument_list() else {
                return Err(WeldError::BrowserOp(
                    "script process message has no argument list".into(),
                ));
            };
            let wire_id = id.to_string();
            let wire_id: cef::CefString = wire_id.as_str().into();
            args.set_string(0, Some(&wire_id));
            let script: cef::CefString = script.into();
            args.set_string(1, Some(&script));
            self.scripts.begin(id)?;
            // cef-rs exposes this CEF send as unit, so construction and a live
            // main frame are the synchronous acceptance boundary. Renderer
            // loss settles every admitted request through the request handler.
            frame.send_process_message(cef::ProcessId::RENDERER, Some(&mut message));
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (id, script);
            Err(WeldError::PlatformUnsupported(
                "script results require the cef-runtime feature",
            ))
        }
    }

    fn set_cookie(&mut self, url: &str, cookie: &crate::surface::Cookie) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let browser = self.browser().ok_or_else(|| pending("cef browser"))?;
            return crate::cookies::set(&browser, url, cookie);
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (url, cookie);
            Err(WeldError::PlatformUnsupported(
                "cookies require the cef-runtime feature",
            ))
        }
    }

    fn request_cookies(&mut self, id: WebRequestId, url: Option<&str>) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let browser = self.browser().ok_or_else(|| pending("cef browser"))?;
            return crate::cookies::request(&browser, &self.cookies, id, url);
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (id, url);
            Err(WeldError::PlatformUnsupported(
                "cookies require the cef-runtime feature",
            ))
        }
    }

    fn delete_cookies(&mut self, url: Option<&str>, name: Option<&str>) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let browser = self.browser().ok_or_else(|| pending("cef browser"))?;
            return crate::cookies::delete(&browser, url, name);
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (url, name);
            Err(WeldError::PlatformUnsupported(
                "cookies require the cef-runtime feature",
            ))
        }
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            self.visible.store(visible, Ordering::Release);
            if let Some(host) = self.browser().and_then(|browser| browser.host()) {
                host.was_hidden(if visible { 0 } else { 1 });
            }
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = visible;
            Err(WeldError::PlatformUnsupported(
                "visibility requires the cef-runtime feature",
            ))
        }
    }

    fn poll_cursor_shape(&mut self) -> Option<crate::surface::CursorShape> {
        #[cfg(feature = "cef-runtime")]
        {
            return self.cursor.take();
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            None
        }
    }

    fn poll_ime_composition(&mut self) -> Option<crate::surface::ImeComposition> {
        #[cfg(feature = "cef-runtime")]
        {
            return self.ime.take();
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            None
        }
    }

    fn ime_set_composition(&mut self, text: &str, selection: (u32, u32)) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let text: cef::CefString = text.into();
            let selection = cef::Range {
                from: selection.0,
                to: selection.1,
            };
            // `replacement_range` must be a real pointer, never None. CEF's own
            // C++ wrapper takes it by reference and so always passes one, which
            // makes non-null the C API's contract; libcef's generated entry
            // point verifies it and returns early on NULL. That return is
            // silent in a release build, so passing None here did not fail --
            // it dropped every composition before CEF saw it. UINT32_MAX twice
            // is the invalid range that means "replace nothing", which is what
            // cefclient passes.
            let no_replacement = cef::Range {
                from: u32::MAX,
                to: u32::MAX,
            };
            // No underlines: CEF renders the composition inside the page, and
            // the default styling is what a page author expects.
            host.ime_set_composition(Some(&text), None, Some(&no_replacement), Some(&selection));
            return Ok(());
        }
        Err(WeldError::PlatformUnsupported(
            "IME requires the cef-runtime feature",
        ))
    }

    fn ime_commit_text(&mut self, text: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let text: cef::CefString = text.into();
            // Same contract as ime_set_composition: a NULL replacement_range is
            // dropped silently by libcef's entry point.
            let no_replacement = cef::Range {
                from: u32::MAX,
                to: u32::MAX,
            };
            host.ime_commit_text(Some(&text), Some(&no_replacement), 0);
            return Ok(());
        }
        Err(WeldError::PlatformUnsupported(
            "IME requires the cef-runtime feature",
        ))
    }

    fn ime_finish_composing(&mut self, keep_selection: bool) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.ime_finish_composing_text(keep_selection as _);
            return Ok(());
        }
        Err(WeldError::PlatformUnsupported(
            "IME requires the cef-runtime feature",
        ))
    }

    fn ime_cancel_composition(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.ime_cancel_composition();
            return Ok(());
        }
        Err(WeldError::PlatformUnsupported(
            "IME requires the cef-runtime feature",
        ))
    }

    fn set_scale_factor(&mut self, scale: f32) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            self.metrics.lock().unwrap().set_scale(scale);
            // CEF only re-reads GetViewRect / GetScreenInfo when told the view
            // changed, so a scale change has to be announced like a resize or
            // nothing repaints at the new density.
            if let Some(host) = self.browser().and_then(|browser| browser.host()) {
                host.notify_screen_info_changed();
                host.was_resized();
                host.invalidate(cef::PaintElementType::default());
            }
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = scale;
            Err(WeldError::PlatformUnsupported(
                "scale factor requires the cef-runtime feature",
            ))
        }
    }

    fn scale_factor(&self) -> f32 {
        #[cfg(feature = "cef-runtime")]
        {
            return self.metrics.lock().unwrap().scale();
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            1.0
        }
    }

    fn load_url(&mut self, url: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(frame) = self.browser().and_then(|browser| browser.main_frame()) {
            frame.load_url(Some(&url.into()));
            return Ok(());
        }
        Err(pending("cef_frame_t::load_url"))
    }

    fn load_html(&mut self, html: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(frame) = self.browser().and_then(|browser| browser.main_frame()) {
            frame.load_url(Some(&crate::cef_input::html_data_url(html).as_str().into()));
            return Ok(());
        }
        Err(pending("cef_frame_t::load_url"))
    }

    fn request_repaint(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if let Some(host) = self.browser().and_then(|browser| browser.host()) {
                // The same pair `resize` uses: was_resized makes CEF re-query
                // the view rect, invalidate asks for the paint itself.
                host.was_resized();
                host.invalidate(cef::PaintElementType::default());
                return Ok(());
            }
        }
        Err(pending("cef_browser_host_t::invalidate"))
    }

    fn send_devtools_message(&mut self, json: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            self.ensure_devtools()?;
            let Some(host) = self.browser().and_then(|browser| browser.host()) else {
                return Err(WeldError::PlatformUnsupported(
                    "the browser is not ready yet",
                ));
            };
            // The wire format goes straight through, unparsed.
            host.send_dev_tools_message(Some(json.as_bytes()));
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = json;
            Err(pending("cef_browser_host_t::send_dev_tools_message"))
        }
    }

    fn poll_devtools_message(&mut self) -> Option<String> {
        #[cfg(feature = "cef-runtime")]
        {
            // Subscribing here too, so a host that only listens still receives.
            let _ = self.ensure_devtools();
            return self.devtools.pop();
        }
        #[cfg(not(feature = "cef-runtime"))]
        None
    }

    fn devtools_dropped(&self) -> u64 {
        #[cfg(feature = "cef-runtime")]
        {
            return self.devtools.dropped();
        }
        #[cfg(not(feature = "cef-runtime"))]
        0
    }

    fn grant_permission(&mut self, id: crate::PermissionId) -> Result<(), WeldError> {
        self.answer_permission(id, true)
    }

    fn deny_permission(&mut self, id: crate::PermissionId) -> Result<(), WeldError> {
        self.answer_permission(id, false)
    }

    fn answer_auth(
        &mut self,
        id: crate::AuthId,
        username: &str,
        password: &str,
    ) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            // Deliberately not logged, here or anywhere.
            let Some(callback) = self.auth.take(id) else {
                return Err(WeldError::PlatformUnsupported(
                    "no auth challenge is waiting on that id",
                ));
            };
            let user: cef::CefString = username.into();
            let pass: cef::CefString = password.into();
            callback.cont(Some(&user), Some(&pass));
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = (id, username, password);
            Err(pending("cef_auth_callback_t::cont"))
        }
    }

    fn cancel_auth(&mut self, id: crate::AuthId) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            let Some(callback) = self.auth.take(id) else {
                return Err(WeldError::PlatformUnsupported(
                    "no auth challenge is waiting on that id",
                ));
            };
            callback.cancel();
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        {
            let _ = id;
            Err(pending("cef_auth_callback_t::cancel"))
        }
    }

    fn cancel_download(&mut self, id: crate::DownloadId) -> Result<(), WeldError> {
        self.request_download(id, crate::downloads::DownloadOp::Cancel)
    }

    fn pause_download(&mut self, id: crate::DownloadId) -> Result<(), WeldError> {
        self.request_download(id, crate::downloads::DownloadOp::Pause)
    }

    fn resume_download(&mut self, id: crate::DownloadId) -> Result<(), WeldError> {
        self.request_download(id, crate::downloads::DownloadOp::Resume)
    }

    fn reload(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if let Some(browser) = self.browser() {
                browser.reload();
                return Ok(());
            }
        }
        Err(pending("cef_browser_t::reload"))
    }

    fn stop(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if let Some(browser) = self.browser() {
                browser.stop_load();
                return Ok(());
            }
        }
        Err(pending("cef_browser_t::stop_load"))
    }

    fn can_go_back(&self) -> bool {
        #[cfg(feature = "cef-runtime")]
        {
            return self
                .browser()
                .map(|b| b.can_go_back() != 0)
                .unwrap_or(false);
        }
        #[cfg(not(feature = "cef-runtime"))]
        false
    }

    fn can_go_forward(&self) -> bool {
        #[cfg(feature = "cef-runtime")]
        {
            return self
                .browser()
                .map(|b| b.can_go_forward() != 0)
                .unwrap_or(false);
        }
        #[cfg(not(feature = "cef-runtime"))]
        false
    }

    fn zoom(&mut self, command: crate::ZoomCommand) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.zoom(match command {
                crate::ZoomCommand::In => cef::ZoomCommand::IN,
                crate::ZoomCommand::Out => cef::ZoomCommand::OUT,
                crate::ZoomCommand::Reset => cef::ZoomCommand::RESET,
            });
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        let _ = command;
        Err(pending("cef_browser_host_t::zoom"))
    }

    fn set_zoom_level(&mut self, level: f64) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.set_zoom_level(level);
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        let _ = level;
        Err(pending("cef_browser_host_t::set_zoom_level"))
    }

    fn zoom_level(&self) -> f64 {
        #[cfg(feature = "cef-runtime")]
        {
            return self
                .browser()
                .and_then(|browser| browser.host())
                .map(|h| h.zoom_level())
                .unwrap_or(0.0);
        }
        #[cfg(not(feature = "cef-runtime"))]
        0.0
    }

    fn print_to_pdf(&mut self, path: &std::path::Path) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let path_str: cef::CefString = path.to_string_lossy().as_ref().into();
            let mut callback = cef_backed::WeldPdfCallback::build(self.events.clone());
            // Default settings: Chromium's own page size and margins, which is
            // what a host that did not ask for anything else expects.
            let settings = cef::PdfPrintSettings::default();
            host.print_to_pdf(Some(&path_str), Some(&settings), Some(&mut callback));
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        let _ = path;
        Err(pending("cef_browser_host_t::print_to_pdf"))
    }

    fn print(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.print();
            return Ok(());
        }
        Err(pending("cef_browser_host_t::print"))
    }

    fn request_snapshot_png(&mut self) -> Result<crate::SnapshotRequestId, WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            self.ensure_devtools_observer()?;
            let Some(host) = self.browser().and_then(|browser| browser.host()) else {
                return Err(WeldError::PlatformUnsupported(
                    "the browser is not ready yet",
                ));
            };
            let id = crate::SnapshotRequestId::from_cef_message_id(self.next_snapshot_id);
            self.next_snapshot_id = self.next_snapshot_id.checked_add(1).unwrap_or(1);
            self.snapshots.begin(id)?;
            let method: cef::CefString = "Page.captureScreenshot".into();
            // On Windows CEF returns 0 off its UI thread even when the
            // callback is accepted, so the observer result is authoritative.
            let _ = host.execute_dev_tools_method(id.cef_message_id(), Some(&method), None);
            return Ok(id);
        }
        Err(pending("cef_browser_host_t::execute_dev_tools_method"))
    }

    fn poll_snapshot_png(&mut self) -> Option<crate::SnapshotPngCompletion> {
        #[cfg(feature = "cef-runtime")]
        {
            return self.snapshots.take();
        }
        #[cfg(not(feature = "cef-runtime"))]
        None
    }

    fn find(
        &mut self,
        text: &str,
        forward: bool,
        match_case: bool,
        find_next: bool,
    ) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let text: cef::CefString = text.into();
            host.find(Some(&text), forward as _, match_case as _, find_next as _);
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        let _ = (text, forward, match_case, find_next);
        Err(pending("cef_browser_host_t::find"))
    }

    fn stop_finding(&mut self, clear_selection: bool) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            host.stop_finding(clear_selection as _);
            return Ok(());
        }
        #[cfg(not(feature = "cef-runtime"))]
        let _ = clear_selection;
        Err(pending("cef_browser_host_t::stop_finding"))
    }

    fn go_back(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if let Some(browser) = self.browser() {
                browser.go_back();
                return Ok(());
            }
        }
        Err(pending("cef_browser_t::go_back"))
    }

    fn go_forward(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            if let Some(browser) = self.browser() {
                browser.go_forward();
                return Ok(());
            }
        }
        Err(pending("cef_browser_t::go_forward"))
    }

    fn send_mouse_input(&mut self, event: MouseInput) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            // Hosts speak physical pixels; CEF wants DIP. Skipping this makes
            // every click land at the wrong place on a scaled display.
            let (x, y) = self.metrics.lock().unwrap().point_to_dip(event.x, event.y);
            let event = MouseInput { x, y, ..event };
            crate::cef_input::send_mouse(&host, &event);
            return Ok(());
        }
        Err(pending("cef_browser_host_t mouse input"))
    }

    fn send_pointer_input(&mut self, event: crate::PointerInput) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let scale = self.metrics.lock().unwrap().scale();
            crate::drag::send_touch(&host, event, scale);
            return Ok(());
        }
        Err(pending("cef_browser_host_t::send_touch_event"))
    }

    fn send_drag_input(&mut self, event: crate::DragInput) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let scale = self.metrics.lock().unwrap().scale();
            return crate::drag::send_drag(&host, event, scale);
        }
        Err(pending("cef_browser_host_t drag target input"))
    }

    fn finish_drag_source(
        &mut self,
        x: i32,
        y: i32,
        operation: crate::DragOperations,
    ) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            let scale = self.metrics.lock().unwrap().scale();
            crate::drag::finish_drag_source(&host, x, y, operation, scale);
            return Ok(());
        }
        Err(pending("cef_browser_host_t drag source completion"))
    }

    fn send_keyboard_input(&mut self, event: KeyboardInput) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            crate::cef_input::send_key(&host, &event);
            return Ok(());
        }
        Err(pending("cef_browser_host_t::send_key_event"))
    }

    fn move_focus(&mut self, reason: FocusReason) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(host) = self.browser().and_then(|browser| browser.host()) {
            crate::cef_input::set_focus(&host, reason);
            return Ok(());
        }
        Err(pending("cef_browser_host_t::set_focus"))
    }

    fn post_web_message(&mut self, message: &str) -> Result<(), WeldError> {
        // Escape the message as a JS string literal and dispatch a MessageEvent
        // on window so that `window.addEventListener("message", ...)` works.
        let escaped = escape_js_string(message);
        let script = format!(
            "window.dispatchEvent(new MessageEvent('message',{{data:{escaped},origin:'weld'}}));"
        );
        self.execute_script(&script, "weld://post_web_message")
    }

    fn poll_web_surface_event(&mut self) -> Option<CefSurfaceEvent> {
        self.events.poll()
    }

    fn execute_script(&mut self, script: &str, source_url: &str) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        if let Some(frame) = self.browser().and_then(|browser| browser.main_frame()) {
            let code: cef::CefString = script.into();
            let url: cef::CefString = source_url.into();
            frame.execute_java_script(Some(&code), Some(&url), 0);
            return Ok(());
        }
        Err(pending("cef_frame_t::execute_java_script"))
    }

    fn open_devtools_window(&self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            crate::surface::CEF_OSR_DEVTOOLS_REASON,
        ))
    }

    fn browser_id(&self) -> i32 {
        self.browser_id.load(Ordering::Acquire)
    }

    fn is_closed(&self) -> bool {
        WindowsCefProducer::is_closed(self)
    }

    fn close(&mut self) -> Result<(), WeldError> {
        #[cfg(feature = "cef-runtime")]
        {
            self.popups.close_unclaimed();
            if self.is_closed() || self.close_requested.swap(true, Ordering::AcqRel) {
                return Ok(());
            }
            self.scripts.fail_all("browser closed");
            self.cookies.fail_active("browser closed");
            if let Some(host) = self.browser().and_then(|browser| browser.host()) {
                log::debug!("requesting CEF browser close");
                host.close_browser(true as _);
            } else {
                log::debug!("browser close queued until CEF on_after_created");
            }
            return Ok(());
        }
        self.browser_id.store(0, Ordering::Release);
        Err(pending("cef_browser_host_t::close_browser"))
    }
}

fn pending(op: &'static str) -> WeldError {
    WeldError::BrowserOp(format!(
        "{op}: requires `cef-runtime` feature or pending wiring"
    ))
}

/// Encode `s` as a JSON string literal (double-quoted, backslash-escapes only).
/// Used to build a JS snippet that dispatches a MessageEvent without eval-injection risk.
fn escape_js_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            },
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
