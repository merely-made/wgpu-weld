// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! CEF handler vtables for the Windows producer: render handler (accelerated
//! OSR paint), life-span, client, load, and display handlers.
//!
//! Split out of `windows_cef/mod.rs`; the producer itself stays there.

use super::*;
use cef::*;

cef::wrap_render_handler! {
    pub(super) struct WeldRenderHandler {
        handler: WeldRenderHandlerInner,
    }

    impl RenderHandler {
        fn view_rect(
            &self,
            _browser: Option<&mut cef::Browser>,
            rect: Option<&mut cef::Rect>,
        ) {
            crate::callback_boundary(|| {
                if let Some(rect) = rect {
                    // GetViewRect is answered in DIP, not physical pixels.
                    let (w, h) = crate::callback_lock(&self.handler.metrics).logical();
                    rect.x = 0;
                    rect.y = 0;
                    rect.width = w;
                    rect.height = h;
                }

            })
        }

        fn screen_info(
            &self,
            _browser: Option<&mut cef::Browser>,
            screen_info: Option<&mut cef::ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                if let Some(info) = screen_info {
                    info.device_scale_factor = crate::callback_lock(&self.handler.metrics).scale();
                    return 1;
                }
                0

            })
        }

        fn screen_point(
            &self,
            _browser: Option<&mut cef::Browser>,
            _view_x: ::std::os::raw::c_int,
            _view_y: ::std::os::raw::c_int,
            _screen_x: Option<&mut ::std::os::raw::c_int>,
            _screen_y: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            0
        }

        fn on_paint(
            &self,
            _browser: Option<&mut cef::Browser>,
            type_: cef::PaintElementType,
            _dirty_rects: Option<&[cef::Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            crate::callback_boundary(|| {
                if self.handler.frame_transfer == crate::FrameTransfer::GpuOnly {
                    self.handler.saw_cpu_frame.store(true, Ordering::Release);
                    return;
                }
                let generation = self.handler.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
                let bitmap = unsafe {
                    crate::native_frame::CpuBitmap::from_cef_paint(
                        buffer,
                        width,
                        height,
                        generation,
                    )
                };
                let bitmap = match bitmap {
                    Ok(bitmap) => bitmap,
                    Err(error) => {
                        log::error!("failed to copy CEF software paint: {error}");
                        return;
                    }
                };
                let slot = if type_ == cef::PaintElementType::POPUP {
                    &self.handler.cpu_popup_slot
                } else {
                    &self.handler.cpu_frame_slot
                };
                *crate::callback_lock(slot) = Some(bitmap);
                let error_slot = if type_ == cef::PaintElementType::POPUP {
                    &self.handler.popup_error
                } else {
                    &self.handler.frame_error
                };
                crate::callback_lock(error_slot).take();
                if self.handler.frame_transfer == crate::FrameTransfer::PreferGpu {
                    let frame_slot = if type_ == cef::PaintElementType::POPUP {
                        &self.handler.popup_slot
                    } else {
                        &self.handler.frame_slot
                    };
                    if let Some(mut stale) = crate::callback_lock(frame_slot).take() {
                        if let Some(lease) = stale.take_pool_lease() {
                            lease.cancel_pending();
                        }
                    }
                }
            })
        }

        #[cfg(feature = "cef-runtime")]
        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut cef::Browser>,
            type_: cef::PaintElementType,
            _dirty_rects: Option<&[cef::Rect]>,
            info: Option<&cef::AcceleratedPaintInfo>,
        ) {
            crate::callback_boundary(|| {
                if self.handler.frame_transfer == crate::FrameTransfer::CpuOnly {
                    return;
                }
                if self.handler.copy_failed.load(Ordering::Acquire) {
                    return;
                }
                // CEF paints the popup widget (select dropdowns, autocomplete) as
                // its own element rather than compositing it into the view, so it
                // lands here with PET_POPUP and goes to a separate slot.
                let is_popup = type_ == cef::PaintElementType::POPUP;
                let error_slot = if is_popup {
                    &self.handler.popup_error
                } else {
                    &self.handler.frame_error
                };
                let Some(info) = info else {
                    *crate::callback_lock(error_slot) =
                        Some("CEF accelerated paint callback omitted frame metadata".into());
                    return;
                };
                if info.shared_texture_handle.is_null() {
                    *crate::callback_lock(error_slot) =
                        Some("CEF accelerated paint callback omitted its shared handle".into());
                    return;
                }

                let source_handle = windows::Win32::Foundation::HANDLE(info.shared_texture_handle);
                if source_handle.is_invalid() {
                    return;
                }

                if info.extra.coded_size.width <= 0 || info.extra.coded_size.height <= 0 {
                    *crate::callback_lock(error_slot) =
                        Some("CEF accelerated paint has invalid coded dimensions".into());
                    return;
                }
                let width = info.extra.coded_size.width as u32;
                let height = info.extra.coded_size.height as u32;

                let format = match *info.format.as_ref() {
                    cef::sys::cef_color_type_t::CEF_COLOR_TYPE_RGBA_8888 => {
                        wgpu::TextureFormat::Rgba8Unorm
                    }
                    cef::sys::cef_color_type_t::CEF_COLOR_TYPE_BGRA_8888 => {
                        wgpu::TextureFormat::Bgra8Unorm
                    }
                    _ => {
                        *crate::callback_lock(error_slot) =
                            Some("CEF accelerated paint uses an unsupported pixel format".into());
                        return;
                    }
                };

                let generation = self.handler.next_generation.fetch_add(1, Ordering::Relaxed) + 1;
                let Some(callback_copier) = self.handler.callback_copier.as_ref() else {
                    *crate::callback_lock(if is_popup {
                        &self.handler.popup_error
                    } else {
                        &self.handler.frame_error
                    }) = Some("CEF delivered a GPU frame without a compatible DX12 host".into());
                    return;
                };
                let reusable = !is_popup && callback_copier.reuse_enabled();
                if reusable {
                    if let Some(mut stale) =
                        crate::callback_lock(&self.handler.frame_slot).take()
                    {
                        if let Some(lease) = stale.take_pool_lease() {
                            lease.cancel_pending();
                        }
                    }
                }
                #[cfg(debug_assertions)]
                let inject_copy_failure =
                    std::env::var_os("WELD_TEST_FORCE_D3D_COPY_FAILURE").is_some();
                #[cfg(not(debug_assertions))]
                let inject_copy_failure = false;
                let copied = if inject_copy_failure {
                    log::warn!("WELD_TEST_FORCE_D3D_COPY_FAILURE injected a D3D11 copy failure");
                    Err(crate::native_frame::ImportError::Hal(
                        "test-injected D3D11 copy failure".into(),
                    ))
                } else if reusable {
                    callback_copier.copy_borrowed_to_reusable_callback_frame(
                        source_handle,
                        PhysicalSize::new(width, height),
                        format,
                        generation,
                    )
                } else {
                    callback_copier.copy_borrowed_to_owned_callback_frame(
                        source_handle,
                        PhysicalSize::new(width, height),
                        format,
                        generation,
                    )
                };
                match copied {
                    Ok(frame) => {
                        crate::callback_lock(error_slot).take();
                        let cpu_slot = if is_popup {
                            &self.handler.cpu_popup_slot
                        } else {
                            &self.handler.cpu_frame_slot
                        };
                        crate::callback_lock(cpu_slot).take();
                        if is_popup {
                            *crate::callback_lock(&self.handler.popup_slot) = Some(frame);
                        } else {
                            *crate::callback_lock(&self.handler.frame_slot) = Some(frame);
                        }
                    }
                    Err(err) => {
                        if self.handler.frame_transfer == crate::FrameTransfer::PreferGpu
                            && !matches!(err, crate::native_frame::ImportError::FramePoolBusy)
                        {
                            match callback_copier.copy_borrowed_to_cpu_fallback(
                                source_handle,
                                PhysicalSize::new(width, height),
                                format,
                                generation,
                            ) {
                                Ok(bitmap) => {
                                    let cpu_slot = if is_popup {
                                        &self.handler.cpu_popup_slot
                                    } else {
                                        &self.handler.cpu_frame_slot
                                    };
                                    *crate::callback_lock(cpu_slot) = Some(bitmap);
                                    crate::callback_lock(error_slot).take();
                                    let frame_slot = if is_popup {
                                        &self.handler.popup_slot
                                    } else {
                                        &self.handler.frame_slot
                                    };
                                    if let Some(mut stale) =
                                        crate::callback_lock(frame_slot).take()
                                    {
                                        if let Some(lease) = stale.take_pool_lease() {
                                            lease.cancel_pending();
                                        }
                                    }
                                }
                                Err(cpu_error) => {
                                    let message = format!(
                                        "GPU copy failed ({err}); CPU fallback failed ({cpu_error})"
                                    );
                                    *crate::callback_lock(error_slot) = Some(message.clone());
                                    log::error!("{message}");
                                }
                            }
                        } else if !matches!(err, crate::native_frame::ImportError::FramePoolBusy) {
                            *crate::callback_lock(error_slot) = Some(err.to_string());
                            log::error!("failed to copy CEF accelerated frame: {err}");
                        }
                        if matches!(err, crate::native_frame::ImportError::DeviceLost(_))
                            && !self.handler.copy_failed.swap(true, Ordering::AcqRel)
                        {
                            self.handler.events.push(crate::surface::CefSurfaceEvent::ProducerFailed {
                                message: format!("Windows CEF texture device was removed: {err}"),
                            });
                        }
                    }
                }

            })
        }

        fn on_ime_composition_range_changed(
            &self,
            _browser: Option<&mut cef::Browser>,
            selected_range: Option<&cef::Range>,
            character_bounds: Option<&[cef::Rect]>,
        ) {
            crate::callback_boundary(|| {
                let rects: Vec<crate::surface::PopupRect> = character_bounds
                    .unwrap_or(&[])
                    .iter()
                    .map(|r| crate::surface::PopupRect {
                        x: r.x,
                        y: r.y,
                        width: r.width.max(0) as u32,
                        height: r.height.max(0) as u32,
                    })
                    .collect();
                let Some(bounds) = crate::ime::bounds_union(&rects) else { return };
                // CEF reports these in DIP, like popup geometry.
                let bounds = crate::callback_lock(&self.handler.metrics).rect_to_physical(bounds);
                let (start, end) = selected_range
                    .map(|r| (r.from, r.to))
                    .unwrap_or((0, 0));
                self.handler.ime.set(crate::surface::ImeComposition {
                    bounds,
                    selection_start: start,
                    selection_end: end,
            });

            })
        }

        fn on_virtual_keyboard_requested(
            &self,
            _browser: Option<&mut cef::Browser>,
            input_mode: cef::TextInputMode,
        ) {
            crate::callback_boundary(|| {
                // CEF calls this when the focused node's text-input state changes.
                // It is the only outward sign that the *browser* side knows an
                // editable field has focus, which is the state the IME methods act
                // on -- SendKeyEvent needs no such thing, which is why typing can
                // work while IME does nothing.
                log::debug!("on_virtual_keyboard_requested({:?})", *input_mode.as_ref() as i32);

            })
        }

        fn on_popup_show(&self, _browser: Option<&mut cef::Browser>, show: ::std::os::raw::c_int) {
            crate::callback_boundary(|| {
                let showing = show != 0;
                log::debug!("on_popup_show({showing})");
                self.handler.popup.set_visible(showing);
                if !showing {
                    // A hidden popup never paints again; drop the stale surface so
                    // acquire_popup cannot hand back a dropdown that is gone.
                    *crate::callback_lock(&self.handler.popup_slot) = None;
                }

            })
        }

        fn on_popup_size(&self, _browser: Option<&mut cef::Browser>, rect: Option<&cef::Rect>) {
            crate::callback_boundary(|| {
                let Some(rect) = rect else { return };
                log::debug!(
                    "on_popup_size({}x{} at {},{})",
                    rect.width, rect.height, rect.x, rect.y
                );
                self.handler.popup.set_rect(crate::surface::PopupRect {
                    x: rect.x,
                    y: rect.y,
                    width: rect.width.max(0) as u32,
                    height: rect.height.max(0) as u32,
            });

            })
        }

        fn start_dragging(
            &self,
            _browser: Option<&mut cef::Browser>,
            drag_data: Option<&mut cef::DragData>,
            allowed_ops: cef::DragOperationsMask,
            x: ::std::os::raw::c_int,
            y: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                let Some(drag_data) = drag_data else { return 0 };
                let scale = crate::callback_lock(&self.handler.metrics).scale();
                self.handler.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::DragStarted {
                        payload: crate::drag::payload_from_cef(drag_data),
                        allowed_operations: crate::DragOperations(allowed_ops.as_ref().0 as u32),
                        x: (x as f32 * scale).round() as i32,
                        y: (y as f32 * scale).round() as i32,
                    },
                ));
                1

            })
        }
    }
}

impl WeldRenderHandler {
    pub fn build(inner: WeldRenderHandlerInner) -> cef::RenderHandler {
        Self::new(inner)
    }
}

cef::wrap_life_span_handler! {
    pub(super) struct WeldLifeSpanHandler {
        state: WeldLifeSpanState,
        events: Arc<WebEventQueue>,
    }

    impl LifeSpanHandler {
        // Popup browsers (window.open, target=_blank) are denied and reported
        // instead. welding renders one surface per producer; letting CEF create
        // a second browser here would produce a browser the host never sees.
        // The host decides what to do with the URL.
        #[allow(clippy::too_many_arguments)]
        fn on_before_popup(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&cef::CefString>,
            _target_frame_name: Option<&cef::CefString>,
            _target_disposition: cef::WindowOpenDisposition,
            user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&cef::PopupFeatures>,
            _window_info: Option<&mut cef::WindowInfo>,
            _client: Option<&mut Option<cef::Client>>,
            _settings: Option<&mut cef::BrowserSettings>,
            _extra_info: Option<&mut Option<cef::DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary_or(1, || {
                let url = target_url.map(|u| u.to_string()).unwrap_or_default();
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::NewWindowRequested {
                        url,
                        user_gesture: user_gesture != 0,
                    },
                ));
                1 // cancel popup creation

            })
        }

        fn on_after_created(&self, browser: Option<&mut cef::Browser>) {
            crate::callback_boundary(|| {
                let Some(browser) = browser else { return };
                let browser_id = browser.identifier();
                *crate::callback_lock(&self.state.browser) = Some(browser.clone());
                self.state.browser_id.store(browser_id, Ordering::Release);
                if let Some(host) = browser.host() {
                    host.was_hidden(if self.state.visible.load(Ordering::Acquire) {
                        0
                    } else {
                        1
                    });
                }
                if self.state.close_requested.load(Ordering::Acquire)
                    && let Some(host) = browser.host()
                {
                    host.close_browser(1);
                }

            })
        }

        fn on_before_close(&self, _browser: Option<&mut cef::Browser>) {
            crate::callback_boundary(|| {
                log::debug!("CEF on_before_close");
                self.state.scripts.fail_all("browser closed");
                self.state.cookies.fail_active("browser closed");
                *crate::callback_lock(&self.state.browser) = None;
                self.state.browser_id.store(0, Ordering::Release);
                self.state.closed.store(true, Ordering::Release);

            })
        }
    }
}

impl WeldLifeSpanHandler {
    pub fn build(state: WeldLifeSpanState, events: Arc<WebEventQueue>) -> cef::LifeSpanHandler {
        Self::new(state, events)
    }
}

// ── Request handler ───────────────────────────────────────────────────────

cef::wrap_request_handler! {
    pub(super) struct WeldRequestHandler {
        events: Arc<WebEventQueue>,
        auth: Arc<crate::auth::AuthChallenges>,
        scripts: Arc<crate::app::PendingScripts>,
    }

    impl RequestHandler {
        fn auth_credentials(
            &self,
            _browser: Option<&mut cef::Browser>,
            origin_url: Option<&cef::CefString>,
            is_proxy: ::std::os::raw::c_int,
            host: Option<&cef::CefString>,
            port: ::std::os::raw::c_int,
            realm: Option<&cef::CefString>,
            scheme: Option<&cef::CefString>,
            callback: Option<&mut cef::AuthCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                let id = self.auth.next_id();
                let event = crate::surface::NavigationEvent::AuthChallenged {
                    id,
                    origin_url: origin_url.map(|s| s.to_string()).unwrap_or_default(),
                    host: host.map(|s| s.to_string()).unwrap_or_default(),
                    port: port.clamp(0, u16::MAX as _) as u16,
                    realm: realm.map(|s| s.to_string()).unwrap_or_default(),
                    scheme: scheme.map(|s| s.to_string()).unwrap_or_default(),
                    is_proxy: is_proxy != 0,
                };
                self.events.push(CefSurfaceEvent::Navigation(event));

                let Some(callback) = callback else { return 0 };
                if self.auth.is_enabled() {
                    // Held for the host to answer. CEF's auth callback is
                    // reference-counted and may be answered later, unlike the
                    // download destination.
                    self.auth.hold(id, callback.clone());
                } else {
                    // Declined now rather than held: a host that never answers
                    // would otherwise keep this request open forever.
                    callback.cancel();
                }
                1

            })
        }

        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut cef::Browser>,
            _status: cef::TerminationStatus,
            error_code: ::std::os::raw::c_int,
            error_string: Option<&cef::CefString>,
        ) {
            crate::callback_boundary(|| {
                let status = crate::surface::termination_status(_status);
                let error_string = error_string.map(|s| s.to_string()).unwrap_or_default();
                log::error!(
                    "weld: CEF render process terminated ({status:?}, code {error_code}, {error_string})"
                );
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::ContentProcessTerminated {
                        status,
                        error_code,
                        error_string,
                    },
                ));
                self.scripts.fail_all("renderer process terminated");

            })
        }
    }
}

impl WeldRequestHandler {
    pub fn build(
        events: Arc<WebEventQueue>,
        auth: Arc<crate::auth::AuthChallenges>,
        scripts: Arc<crate::app::PendingScripts>,
    ) -> cef::RequestHandler {
        Self::new(events, auth, scripts)
    }
}

cef::wrap_client! {
    pub(super) struct WeldClient {
        render_handler: cef::RenderHandler,
        life_span_handler: cef::LifeSpanHandler,
        load_handler: cef::LoadHandler,
        display_handler: cef::DisplayHandler,
        request_handler: cef::RequestHandler,
        download_handler: cef::DownloadHandler,
        permission_handler: cef::PermissionHandler,
        context_menu_handler: cef::ContextMenuHandler,
        find_handler: cef::FindHandler,
        scripts: Arc<crate::app::PendingScripts>,
        events: Arc<WebEventQueue>,
    }

    impl Client {
        fn render_handler(&self) -> Option<cef::RenderHandler> {
            crate::callback_boundary(|| Some(self.render_handler.clone()))
        }

        fn life_span_handler(&self) -> Option<cef::LifeSpanHandler> {
            crate::callback_boundary(|| Some(self.life_span_handler.clone()))
        }

        fn request_handler(&self) -> Option<cef::RequestHandler> {
            crate::callback_boundary(|| Some(self.request_handler.clone()))
        }

        fn download_handler(&self) -> Option<cef::DownloadHandler> {
            crate::callback_boundary(|| Some(self.download_handler.clone()))
        }

        fn permission_handler(&self) -> Option<cef::PermissionHandler> {
            crate::callback_boundary(|| Some(self.permission_handler.clone()))
        }

        fn context_menu_handler(&self) -> Option<cef::ContextMenuHandler> {
            crate::callback_boundary(|| Some(self.context_menu_handler.clone()))
        }

        fn find_handler(&self) -> Option<cef::FindHandler> {
            crate::callback_boundary(|| Some(self.find_handler.clone()))
        }

        fn load_handler(&self) -> Option<cef::LoadHandler> {
            crate::callback_boundary(|| Some(self.load_handler.clone()))
        }

        fn display_handler(&self) -> Option<cef::DisplayHandler> {
            crate::callback_boundary(|| Some(self.display_handler.clone()))
        }

        fn on_process_message_received(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            source_process: cef::ProcessId,
            message: Option<&mut cef::ProcessMessage>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                if source_process != cef::ProcessId::RENDERER { return 0; }
                let Some(msg) = message else { return 0 };
                let name = cef::CefString::from(&msg.name()).to_string();
                if name == crate::app::EVAL_RESULT {
                    // The renderer answering a request_script_result.
                    if let Some(args) = msg.argument_list() {
                        let id = cef::CefString::from(&args.string(0)).to_string();
                        let ok = args.int(1) != 0;
                        let payload = cef::CefString::from(&args.string(2)).to_string();
                        if let Ok(id) = id.parse::<u64>() {
                            self.scripts.complete(
                                WebRequestId::new(id),
                                if ok { Ok(payload) } else { Err(payload) },
                            );
                        } else {
                            log::error!("weld: renderer returned invalid script request id {id:?}");
                            self.scripts
                                .fail_all("renderer returned an invalid script request id");
                        }
                    } else {
                        self.scripts
                            .fail_all("renderer returned a script result without arguments");
                    }
                    return 1;
                }
                if name != "weld.message" { return 0; }
                if let Some(args) = msg.argument_list() {
                    let text = cef::CefString::from(&args.string(0)).to_string();
                    self.events.push(CefSurfaceEvent::WebMessage(text));
                }
                1

            })
        }
    }
}

impl WeldClient {
    pub fn build(
        render_handler: cef::RenderHandler,
        life_span_handler: cef::LifeSpanHandler,
        load_handler: cef::LoadHandler,
        display_handler: cef::DisplayHandler,
        request_handler: cef::RequestHandler,
        download_handler: cef::DownloadHandler,
        permission_handler: cef::PermissionHandler,
        context_menu_handler: cef::ContextMenuHandler,
        find_handler: cef::FindHandler,
        scripts: Arc<crate::app::PendingScripts>,
        events: Arc<WebEventQueue>,
    ) -> cef::Client {
        Self::new(
            render_handler,
            life_span_handler,
            load_handler,
            display_handler,
            request_handler,
            download_handler,
            permission_handler,
            context_menu_handler,
            find_handler,
            scripts,
            events,
        )
    }
}

// ── Load handler ─────────────────────────────────────────────────────────

cef::wrap_load_handler! {
    pub(super) struct WeldLoadHandler {
        inner: WeldRenderHandlerInner,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            _browser: Option<&mut cef::Browser>,
            frame: Option<&mut cef::Frame>,
            _transition_type: cef::TransitionType,
        ) {
            crate::callback_boundary(|| {
                let is_main = frame.as_ref().map(|f| f.is_main() != 0).unwrap_or(false);
                if !is_main { return; }
                let url = frame.map(|f| cef::CefString::from(&f.url()).to_string()).unwrap_or_default();
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::LoadStart { url },
                ));

            })
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut cef::Browser>,
            frame: Option<&mut cef::Frame>,
            http_status_code: ::std::os::raw::c_int,
        ) {
            crate::callback_boundary(|| {
                let is_main = frame.as_ref().map(|f| f.is_main() != 0).unwrap_or(false);
                if !is_main { return; }
                let url = frame.map(|f| cef::CefString::from(&f.url()).to_string()).unwrap_or_default();
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::LoadEnd {
                        url,
                        http_status: http_status_code,
                    },
                ));

            })
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut cef::Browser>,
            frame: Option<&mut cef::Frame>,
            _error_code: cef::Errorcode,
            error_text: Option<&cef::CefString>,
            failed_url: Option<&cef::CefString>,
        ) {
            crate::callback_boundary(|| {
                let is_main = frame.as_ref().map(|f| f.is_main() != 0).unwrap_or(false);
                if !is_main { return; }
                let url = failed_url.map(|u| u.to_string()).unwrap_or_default();
                let text = error_text.map(|t| t.to_string()).unwrap_or_default();
                // Safety: Errorcode wraps cef_errorcode_t which wraps c_int;
                // both are #[repr(transparent)] around a 4-byte integer.
                let code: i32 = unsafe { std::mem::transmute(_error_code) };
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::LoadError {
                        url,
                        error_code: code,
                        error_text: text,
                    },
                ));

            })
        }
    }
}

impl WeldLoadHandler {
    pub fn build(inner: WeldRenderHandlerInner) -> cef::LoadHandler {
        Self::new(inner)
    }
}

// ── Display handler ───────────────────────────────────────────────────────

cef::wrap_display_handler! {
    pub(super) struct WeldDisplayHandler {
        inner: WeldRenderHandlerInner,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut cef::Browser>,
            frame: Option<&mut cef::Frame>,
            url: Option<&cef::CefString>,
        ) {
            crate::callback_boundary(|| {
                let is_main = frame.as_ref().map(|f| f.is_main() != 0).unwrap_or(false);
                if !is_main { return; }
                let url = url.map(|u| u.to_string()).unwrap_or_default();
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::AddressChanged { url },
                ));

            })
        }

        fn on_title_change(
            &self,
            _browser: Option<&mut cef::Browser>,
            title: Option<&cef::CefString>,
        ) {
            crate::callback_boundary(|| {
                let title = title.map(|t| t.to_string()).unwrap_or_default();
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::TitleChanged { title },
                ));

            })
        }

        // CEF puts OnCursorChange on the display handler, not the render
        // handler, and types the handle differently per platform (cef::sys::HCURSOR here).
        fn on_cursor_change(
            &self,
            _browser: Option<&mut cef::Browser>,
            _cursor: cef::sys::HCURSOR,
            type_: cef::CursorType,
            _custom_cursor_info: Option<&cef::CursorInfo>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                log::debug!("on_cursor_change({type_:?})");
                self.inner.cursor.set(crate::cursor::from_cef(type_));
                1 // handled: under OSR the host owns the pointer

            })
        }

        fn on_console_message(
            &self,
            _browser: Option<&mut cef::Browser>,
            level: cef::LogSeverity,
            message: Option<&cef::CefString>,
            source: Option<&cef::CefString>,
            line: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                self.inner.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::ConsoleMessage {
                        // cef_log_severity_t is repr(i32) on Windows and repr(u32)
                        // elsewhere, so go through the reference rather than From.
                        level: *level.as_ref() as i32,
                        message: message.map(|m| m.to_string()).unwrap_or_default(),
                        source: source.map(|s| s.to_string()).unwrap_or_default(),
                        line,
                    },
                ));
                0 // let CEF log it as well

            })
        }
    }
}

impl WeldDisplayHandler {
    pub fn build(inner: WeldRenderHandlerInner) -> cef::DisplayHandler {
        Self::new(inner)
    }
}

// ── Download handler ──────────────────────────────────────────────────────

cef::wrap_download_handler! {
    pub(super) struct WeldDownloadHandler {
        events: Arc<WebEventQueue>,
        downloads: Arc<crate::downloads::Downloads>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut cef::Browser>,
            _url: Option<&cef::CefString>,
            _request_method: Option<&cef::CefString>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                // Refuse before anything is created when there is nowhere to put it,
                // rather than starting a transfer and cancelling it later.
                self.downloads.is_enabled() as _

            })
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut cef::Browser>,
            download_item: Option<&mut cef::DownloadItem>,
            suggested_name: Option<&cef::CefString>,
            callback: Option<&mut cef::BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary_or(1, || {
                let (Some(item), Some(callback)) = (download_item, callback) else {
                    return 0;
                };
                let suggested = suggested_name.map(|s| s.to_string()).unwrap_or_default();
                let Some(destination) = self.downloads.destination_for(&suggested) else {
                    // Answering with nothing cancels it, which is what a host
                    // without a download directory asked for.
                    return 0;
                };
                let id = item.id();
                let url = cef_string(item.url());
                let total = item.total_bytes();
                self.downloads.mark_started(id);
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::DownloadStarted {
                        id,
                        url,
                        suggested_filename: suggested,
                        destination_path: destination.clone(),
                        total_bytes_expected: (total > 0).then_some(total as u64),
                    },
                ));
                let path: cef::CefString = destination.to_string_lossy().as_ref().into();
                // false: no system save dialog. The destination is already decided,
                // and a machine nobody is sitting at cannot answer one.
                callback.cont(Some(&path), 0);
                1

            })
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut cef::Browser>,
            download_item: Option<&mut cef::DownloadItem>,
            callback: Option<&mut cef::DownloadItemCallback>,
        ) {
            crate::callback_boundary(|| {
                let Some(item) = download_item else { return };
                let id = item.id();
                // CEF updates an item before it asks where to put it. Staying quiet
                // until the download has been accepted keeps DownloadStarted first.
                if !self.downloads.has_started(id) {
                    return;
                }
                let path = std::path::PathBuf::from(cef_string(item.full_path()));

                // The host's cancel/pause/resume lands here: this callback is the
                // only place CEF offers one, and only for the length of this call.
                if let (Some(callback), Some(op)) = (callback, self.downloads.take_pending(id)) {
                    match op {
                        crate::downloads::DownloadOp::Cancel => callback.cancel(),
                        crate::downloads::DownloadOp::Pause => callback.pause(),
                        crate::downloads::DownloadOp::Resume => callback.resume(),
                    }
                }

                let total = item.total_bytes();
                let total_bytes_expected = (total > 0).then_some(total as u64);
                let received = item.received_bytes().max(0) as u64;
                let complete = item.is_complete() != 0;
                let canceled = item.is_canceled() != 0;

                if complete || canceled || self.downloads.due_for_progress(id, std::time::Instant::now()) {
                    self.events.push(CefSurfaceEvent::Navigation(
                        crate::surface::NavigationEvent::DownloadProgress {
                            id,
                            bytes_received: received,
                            total_bytes_expected,
                        },
                    ));
                }
                if canceled {
                    self.events.push(CefSurfaceEvent::Navigation(
                        crate::surface::NavigationEvent::DownloadCancelled {
                            id,
                            destination_path: path,
                        },
                    ));
                } else if complete {
                    let interrupted = item.is_interrupted() != 0;
                    self.events.push(CefSurfaceEvent::Navigation(
                        crate::surface::NavigationEvent::DownloadFinished {
                            id,
                            destination_path: path,
                            error: interrupted.then(|| {
                                format!("interrupted: {:?}", *item.interrupt_reason().as_ref() as i32)
                            }),
                        },
                    ));
                }
                if complete || canceled {
                    self.downloads.forget(id);
                }

            })
        }
    }
}

/// CEF hands strings back as `CefStringUserfree`, which is empty when unset.
fn cef_string(s: cef::CefStringUserfree) -> String {
    let raw: Option<&cef::sys::_cef_string_utf16_t> = (&s).into();
    raw.map(|r| cef::CefStringUtf16::from(*r).to_string())
        .unwrap_or_default()
}

impl WeldDownloadHandler {
    pub fn build(
        events: Arc<WebEventQueue>,
        downloads: Arc<crate::downloads::Downloads>,
    ) -> cef::DownloadHandler {
        Self::new(events, downloads)
    }
}

// ── Permission handler ────────────────────────────────────────────────────

cef::wrap_permission_handler! {
    pub(super) struct WeldPermissionHandler {
        events: Arc<WebEventQueue>,
        permissions: Arc<crate::permissions::Permissions>,
    }

    impl PermissionHandler {
        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut cef::Browser>,
            _prompt_id: u64,
            requesting_origin: Option<&cef::CefString>,
            requested_permissions: u32,
            callback: Option<&mut cef::PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let panic_callback = callback.as_ref().map(|value| (**value).clone());
            let fallback_result = if panic_callback.is_some() { 1 } else { 0 };
            let pending_id = std::cell::Cell::new(None);
            crate::callback_boundary_on_panic(|| {
                let id = self.permissions.next_id();
                pending_id.set(Some(id));
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::PermissionRequested {
                        id,
                        origin: requesting_origin.map(|s| s.to_string()).unwrap_or_default(),
                        permissions: crate::permissions::decode(requested_permissions),
                        raw: requested_permissions,
                    },
                ));
                let Some(callback) = callback else { return 0 };
                if self.permissions.is_enabled() {
                    self.permissions.hold(id, crate::permissions::Pending::Prompt(callback.clone()));
                } else {
                    // Denied now rather than held: an unanswered prompt leaves the
                    // page waiting forever.
                    callback.cont(cef::PermissionRequestResult::DENY);
                }
                1

                }, fallback_result, || {
                    let pending = pending_id.get().and_then(|id| self.permissions.take(id));
                    if let Some(crate::permissions::Pending::Prompt(callback)) = pending {
                        callback.cont(cef::PermissionRequestResult::DENY);
                    } else if let Some(callback) = panic_callback {
                        callback.cont(cef::PermissionRequestResult::DENY);
                    }
            })
        }

        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            requesting_origin: Option<&cef::CefString>,
            requested_permissions: u32,
            callback: Option<&mut cef::MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let panic_callback = callback.as_ref().map(|value| (**value).clone());
            let fallback_result = if panic_callback.is_some() { 1 } else { 0 };
            let pending_id = std::cell::Cell::new(None);
            crate::callback_boundary_on_panic(|| {
                let id = self.permissions.next_id();
                pending_id.set(Some(id));
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::PermissionRequested {
                        id,
                        origin: requesting_origin.map(|s| s.to_string()).unwrap_or_default(),
                        // Media capture arrives on its own callback with its own
                        // bits, so it is decoded from the media set rather than the
                        // prompt set.
                        permissions: crate::permissions::decode_media(requested_permissions),
                        raw: requested_permissions,
                    },
                ));
                let Some(callback) = callback else { return 0 };
                if self.permissions.is_enabled() {
                    self.permissions.hold(
                        id,
                        crate::permissions::Pending::Media(callback.clone(), requested_permissions),
                    );
                } else {
                    callback.cont(0);
                }
                1

                }, fallback_result, || {
                    let pending = pending_id.get().and_then(|id| self.permissions.take(id));
                    if let Some(crate::permissions::Pending::Media(callback, _)) = pending {
                        callback.cont(0);
                    } else if let Some(callback) = panic_callback {
                        callback.cont(0);
                    }
            })
        }
    }
}

impl WeldPermissionHandler {
    pub fn build(
        events: Arc<WebEventQueue>,
        permissions: Arc<crate::permissions::Permissions>,
    ) -> cef::PermissionHandler {
        Self::new(events, permissions)
    }
}

// ── Context menu handler ──────────────────────────────────────────────────

cef::wrap_context_menu_handler! {
    pub(super) struct WeldContextMenuHandler {
        events: Arc<WebEventQueue>,
        metrics: Arc<Mutex<crate::view::ViewMetrics>>,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            params: Option<&mut cef::ContextMenuParams>,
            model: Option<&mut cef::MenuModel>,
        ) {
            crate::callback_boundary(|| {
                if let Some(params) = params {
                    // CEF reports DIP; every coordinate this API hands out or takes
                    // is physical, so convert on the way out.
                    let scale = crate::callback_lock(&self.metrics).scale();
                    let flags = params.type_flags().as_ref().0 as u32;
                    self.events.push(CefSurfaceEvent::Navigation(
                        crate::surface::NavigationEvent::ContextMenuRequested {
                            x: (params.xcoord() as f32 * scale).round() as i32,
                            y: (params.ycoord() as f32 * scale).round() as i32,
                            targets: crate::surface::context_menu_targets(flags),
                            link_url: cef_string(params.link_url()),
                            source_url: cef_string(params.source_url()),
                            page_url: cef_string(params.page_url()),
                            selection_text: cef_string(params.selection_text()),
                        },
                    ));
                }
                // Empty the menu. CEF's own has nowhere to draw itself under
                // windowless rendering, so leaving it populated only invites CEF to
                // try; the host draws its own from the event above.
                if let Some(model) = model {
                    model.clear();
                }

            })
        }

        fn run_context_menu(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            _params: Option<&mut cef::ContextMenuParams>,
            _model: Option<&mut cef::MenuModel>,
            callback: Option<&mut cef::RunContextMenuCallback>,
        ) -> ::std::os::raw::c_int {
            let panic_callback = callback.as_ref().map(|value| (**value).clone());
            let fallback_result = if panic_callback.is_some() { 1 } else { 0 };
            crate::callback_boundary_on_panic(|| {
                // Claim it and dismiss immediately: the event has already gone out.
                if let Some(callback) = callback {
                    callback.cancel();
                }
                1

                }, fallback_result, || {
                    if let Some(callback) = panic_callback {
                        callback.cancel();
                    }
            })
        }
    }
}

impl WeldContextMenuHandler {
    pub fn build(
        events: Arc<WebEventQueue>,
        metrics: Arc<Mutex<crate::view::ViewMetrics>>,
    ) -> cef::ContextMenuHandler {
        Self::new(events, metrics)
    }
}

// ── DevTools protocol observer ────────────────────────────────────────────

cef::wrap_dev_tools_message_observer! {
    pub(super) struct WeldDevToolsObserver {
        channel: Arc<crate::devtools::DevToolsChannel>,
        snapshots: Arc<crate::snapshot::SnapshotChannel>,
    }

    impl DevToolsMessageObserver {
        fn on_dev_tools_message(
            &self,
            _browser: Option<&mut cef::Browser>,
            message: Option<&[u8]>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                // The raw wire format, results and events alike. Taking it here
                // rather than from the parsed callbacks keeps what a host sees
                // identical to what the protocol documents.
                if self.channel.is_enabled()
                    && let Some(bytes) = message
                {
                    self.channel.push(String::from_utf8_lossy(bytes).into_owned());
                }
                // 0: not consumed, so CEF still runs its own parsed callbacks for
                // anything else that wants them.
                0

            })
        }

        fn on_dev_tools_method_result(
            &self,
            _browser: Option<&mut cef::Browser>,
            message_id: ::std::os::raw::c_int,
            success: ::std::os::raw::c_int,
            result: Option<&[u8]>,
        ) {
            crate::callback_boundary(|| {
                self.snapshots.complete(message_id, success != 0, result);

            })
        }
    }
}

impl WeldDevToolsObserver {
    pub fn build(
        channel: Arc<crate::devtools::DevToolsChannel>,
        snapshots: Arc<crate::snapshot::SnapshotChannel>,
    ) -> cef::DevToolsMessageObserver {
        Self::new(channel, snapshots)
    }
}

// ── Find handler ──────────────────────────────────────────────────────────

cef::wrap_find_handler! {
    pub(super) struct WeldFindHandler {
        events: Arc<WebEventQueue>,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut cef::Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&cef::Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            final_update: ::std::os::raw::c_int,
        ) {
            crate::callback_boundary(|| {
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::FindResult {
                        count,
                        active_match: active_match_ordinal,
                        final_update: final_update != 0,
                    },
                ));

            })
        }
    }
}

impl WeldFindHandler {
    pub fn build(events: Arc<WebEventQueue>) -> cef::FindHandler {
        Self::new(events)
    }
}

// ── PDF print callback ────────────────────────────────────────────────────

cef::wrap_pdf_print_callback! {
    pub(super) struct WeldPdfCallback {
        events: Arc<WebEventQueue>,
    }

    impl PdfPrintCallback {
        fn on_pdf_print_finished(
            &self,
            path: Option<&cef::CefString>,
            ok: ::std::os::raw::c_int,
        ) {
            crate::callback_boundary(|| {
                self.events.push(CefSurfaceEvent::Navigation(
                    crate::surface::NavigationEvent::PdfPrintFinished {
                        path: path.map(|p| p.to_string()).unwrap_or_default().into(),
                        ok: ok != 0,
                    },
                ));

            })
        }
    }
}

impl WeldPdfCallback {
    pub fn build(events: Arc<WebEventQueue>) -> cef::PdfPrintCallback {
        Self::new(events)
    }
}
