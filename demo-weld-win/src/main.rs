// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Windows demo: CEF accelerated OSR → wgpu surface via `welding`.
//!
//! # Running
//!
//! ```text
//! set CEF_PATH=C:\path\to\cef_binary_156.x_windows64
//! cargo run -p demo-weld-win
//! ```
//!
//! `WELD_PIXEL_FIXTURE=1 WELD_EXIT_AFTER_FRAMES=2` loads an embedded
//! dodger-blue page, checks a centered 64x64 pixel sample, and exits with a
//! failing status if the DX12 shared texture carries the wrong bytes.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton as WinitMouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    window::{Window, WindowAttributes},
};

use welding::{
    CefRuntime, CefRuntimeConfig, CefSandboxMode, CefSurfaceConfig, CefSurfaceEvent,
    CefSurfaceProducer, EventModifiers, FocusReason, FrameTransfer, HostWgpuContext,
    ImportedTexture, KeyEventKind, KeyboardInput, MouseAction, MouseButton, MouseInput,
    PopupSurface, ReusableImportedTexture, WebRequestId,
    windows_cef::{WindowsCefConfig, WindowsCefProducer},
};

use crate::{blit::build_blit_pipeline, host_surfaces, keys::keycode_to_vk, probe, scripted};

const PIXEL_FIXTURE_URL: &str = concat!(
    "data:text/html;base64,",
    "PHN0eWxlPmh0bWwsYm9keXttYXJnaW46MDt3aWR0aDoxMDAlO2hlaWdodDoxMDAlO2JhY2tncm91bmQ6IzFlOTBmZn1pe3Bvc2l0aW9uOmZpeGVkO3dpZHRoOjFweDtoZWlnaHQ6MXB4fTwvc3R5bGU+PGk+PC9pPjxzY3JpcHQ+bGV0IG49MDtzZXRJbnRlcnZhbCgoKT0+ZG9jdW1lbnQucXVlcnlTZWxlY3RvcignaScpLnN0eWxlLmJhY2tncm91bmQ9bisrJTI/JyMwMDAnOicjZmZmJywxNik8L3NjcmlwdD4="
);
const PIXEL_TOLERANCE: u8 = 8;

// ── App state ─────────────────────────────────────────────────────────────────

struct DemoApp {
    cef_runtime: Option<CefRuntime>,
    state: Option<DemoState>,
    started_at: Instant,
    timeout: Option<Duration>,
    fixture_result: Option<bool>,
    reuse_fixture_result: Option<bool>,
    strict_error_result: Option<bool>,
}

struct DemoState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    host_ctx: HostWgpuContext,
    producer: WindowsCefProducer,
    /// Where a crashed renderer is sent back to; see the recovery path below.
    recover_url: String,
    frames_imported: u32,
    _cef_runtime: CefRuntime,
    pipeline: wgpu::RenderPipeline,
    bg_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    frame: Option<ReusableImportedTexture>,
    cpu_frame: Option<ImportedTexture>,
    frame_transfer: FrameTransfer,
    held_reusable_frames: Vec<ReusableImportedTexture>,
    reuse_resize_requested: bool,
    reuse_resize_seen: Option<PhysicalSize<u32>>,
    reuse_fixture_released: bool,
    /// Cached popup widget surface, held across frames because CEF only
    /// repaints it on change and dropped when `popup_rect` goes to `None`.
    popup: Option<PopupSurface>,
    popup_surfaces: host_surfaces::PopupSurfaces<WindowsCefProducer>,
    frames_drawn: u32,
    cookies_requested: bool,
    script_requested: bool,
    snapshot_requested: bool,
    snapshot_path: Option<std::path::PathBuf>,
    scripted: scripted::ScriptedInput,
    cursor: (f32, f32),
    mods: EventModifiers,
    /// Focus can arrive before CEF's asynchronous `on_after_created`.
    /// Defer it until an imported browser frame proves the host exists.
    focus_pending: bool,
    focus_attempted: bool,
    closing: bool,
}

impl DemoApp {
    fn new(cef_runtime: CefRuntime) -> Self {
        Self {
            cef_runtime: Some(cef_runtime),
            state: None,
            started_at: Instant::now(),
            timeout: exit_after_seconds(),
            fixture_result: None,
            reuse_fixture_result: None,
            strict_error_result: None,
        }
    }
}

// ── ApplicationHandler ────────────────────────────────────────────────────────

impl ApplicationHandler for DemoApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let window = Arc::new(
            el.create_window(
                WindowAttributes::default()
                    .with_title("weld demo — CEF → wgpu (Dx12)")
                    .with_inner_size(PhysicalSize::new(1280u32, 800u32)),
            )
            .expect("window creation failed"),
        );

        let (device, queue, surface, surface_config) = pollster::block_on(async {
            let mut instance_desc = wgpu::InstanceDescriptor::new_without_display_handle();
            instance_desc.backends = wgpu::Backends::DX12;
            let instance = wgpu::Instance::new(instance_desc);
            let surface = instance.create_surface(window.clone()).unwrap();
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    // wgpu 30 limit bucketing, off to keep the adapter's real limits.
                    apply_limit_buckets: false,
                })
                .await
                .expect("no suitable wgpu adapter (need Dx12)");
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("weld-demo"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    memory_hints: wgpu::MemoryHints::default(),
                    trace: wgpu::Trace::Off,
                })
                .await
                .expect("request_device failed");
            let caps = surface.get_capabilities(&adapter);
            let fmt = caps
                .formats
                .iter()
                .copied()
                .find(|f| f.is_srgb())
                .unwrap_or(caps.formats[0]);
            let sz = window.inner_size();
            let cfg = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: fmt,
                width: sz.width.max(1),
                height: sz.height.max(1),
                present_mode: wgpu::PresentMode::AutoVsync,
                // wgpu 30 made surface color space explicit; Auto keeps pre-30 behavior.
                color_space: wgpu::SurfaceColorSpace::Auto,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            };
            surface.configure(&device, &cfg);
            (device, queue, surface, cfg)
        });

        let host_ctx = HostWgpuContext::new(device, queue);
        let (pipeline, bg_layout, sampler) =
            build_blit_pipeline(&host_ctx.device, surface_config.format);

        let cef_runtime = self.cef_runtime.take().unwrap();
        let win_size = window.inner_size();
        // WELD_SCALE forces a scale factor regardless of the display, which is
        // how the HiDPI path gets exercised on a 1x screen.
        let scale = forced_scale().unwrap_or_else(|| window.scale_factor());
        let initial_url = initial_url();
        let frame_transfer = frame_transfer();
        let producer = WindowsCefProducer::new_with_transfer(
            &cef_runtime,
            WindowsCefConfig {
                surface: CefSurfaceConfig {
                    initial_url: initial_url.clone(),
                    initial_size: win_size,
                    // Physical size plus the display scale: CEF lays out at
                    // size/scale CSS pixels and paints the full physical size.
                    scale_factor: scale as f32,
                    background_color: env_background(),
                    // WELD_DOWNLOAD_DIR=path accepts downloads into that
                    // directory; unset refuses them, which is the default.
                    download_dir: std::env::var("WELD_DOWNLOAD_DIR").ok().map(Into::into),
                    // WELD_PROFILE is an absolute persistent profile directory.
                    // It must be inside WELD_CACHE_ROOT (or the documented
                    // default below), because that is CEF's root cache path.
                    user_data_dir: std::env::var_os("WELD_PROFILE").map(Into::into),
                    devtools_protocol: std::env::var("WELD_CDP").is_ok(),
                    // WELD_PAGE_MESSAGES=1 gives pages window.ipc.postMessage.
                    page_messages: std::env::var("WELD_PAGE_MESSAGES").is_ok(),
                    // WELD_AUTH=user:pass answers auth challenges; unset
                    // declines them, which is the default.
                    handle_auth_challenges: std::env::var("WELD_AUTH").is_ok(),
                    // WELD_PERMISSIONS=grant|deny answers permission requests;
                    // unset denies them, which is the default.
                    handle_permission_requests: std::env::var("WELD_PERMISSIONS").is_ok(),
                    popup_policy: host_surfaces::popup_policy(),
                    url_scheme_routes: host_surfaces::routes(),
                    ..Default::default()
                },
            },
            &host_ctx,
            frame_transfer,
        )
        .expect("failed to create CEF browser surface");

        self.state = Some(DemoState {
            window,
            surface,
            surface_config,
            host_ctx,
            _cef_runtime: cef_runtime,
            producer,
            recover_url: initial_url,
            frames_imported: 0,
            pipeline,
            bg_layout,
            sampler,
            frame: None,
            cpu_frame: None,
            frame_transfer,
            held_reusable_frames: Vec::new(),
            reuse_resize_requested: false,
            reuse_resize_seen: None,
            reuse_fixture_released: false,
            popup: None,
            popup_surfaces: host_surfaces::PopupSurfaces::new(),
            frames_drawn: 0,
            cookies_requested: false,
            script_requested: false,
            snapshot_requested: false,
            snapshot_path: std::env::var_os("WELD_SNAPSHOT").map(Into::into),
            scripted: scripted::ScriptedInput::from_env(),
            cursor: (0.0, 0.0),
            mods: EventModifiers::default(),
            focus_pending: true,
            focus_attempted: false,
            closing: false,
        });
        self.state.as_ref().unwrap().window.request_redraw();
    }

    fn window_event(
        &mut self,
        el: &ActiveEventLoop,
        _win_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        let s = match self.state.as_mut() {
            Some(s) => s,
            None => return,
        };
        match event {
            WindowEvent::CloseRequested => {
                if !s.closing {
                    eprintln!("weld demo: close requested");
                    s.closing = true;
                    s.popup_surfaces.close();
                    if let Err(err) = s.producer.close() {
                        eprintln!("weld demo: close failed: {err}");
                        el.exit();
                    } else {
                        s.window.request_redraw();
                    }
                }
            },

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                // The window crossed onto a display with a different density.
                // A forced WELD_SCALE outranks it: on a 1x panel winit reports
                // 1.0 here and would undo the very override being tested.
                if forced_scale().is_some() {
                    log::info!(
                        "ScaleFactorChanged({scale_factor}) ignored: WELD_SCALE pins the scale"
                    );
                } else if let Err(err) = s.producer.set_scale_factor(scale_factor as f32) {
                    log_scale_err(err);
                }
            },

            WindowEvent::Resized(size) => {
                s.surface_config.width = size.width.max(1);
                s.surface_config.height = size.height.max(1);
                s.surface.configure(&s.host_ctx.device, &s.surface_config);
                if let Err(err) = s.producer.resize(size) {
                    eprintln!("weld demo: resize failed: {err}");
                }
                if reuse_fixture_enabled() && s.reuse_resize_requested {
                    s.reuse_resize_seen = Some(size);
                    eprintln!(
                        "REUSE FIXTURE: resize reached {}x{}",
                        size.width, size.height
                    );
                }
            },

            WindowEvent::Focused(true) => {
                s.focus_pending = true;
                s.focus_attempted = false;
            },

            WindowEvent::ModifiersChanged(m) => {
                s.mods.shift = m.state().shift_key();
                s.mods.control = m.state().control_key();
                s.mods.alt = m.state().alt_key();
                s.mods.meta = m.state().super_key();
            },

            WindowEvent::KeyboardInput { event: ke, .. } => {
                if s.frames_imported == 0 {
                    return;
                }
                let PhysicalKey::Code(kc) = ke.physical_key else {
                    return;
                };
                let vk = keycode_to_vk(kc);
                if ke.state == ElementState::Pressed {
                    // RawKeyDown first (non-printable nav/modifier keys rely on this)
                    if let Err(err) = s.producer.send_keyboard_input(KeyboardInput {
                        kind: KeyEventKind::RawKeyDown,
                        windows_key_code: vk,
                        native_key_code: 0,
                        character: None,
                        modifiers: s.mods,
                    }) {
                        eprintln!("weld demo: send RawKeyDown failed: {err}");
                    }
                    // Char for printable text — winit's .text field includes Shift
                    if let Some(ch) = ke.text.as_ref().and_then(|t| t.chars().next())
                        && let Err(err) = s.producer.send_keyboard_input(KeyboardInput {
                            kind: KeyEventKind::Char,
                            windows_key_code: vk,
                            native_key_code: 0,
                            character: Some(ch),
                            modifiers: s.mods,
                        })
                    {
                        eprintln!("weld demo: send Char failed: {err}");
                    }
                } else {
                    if let Err(err) = s.producer.send_keyboard_input(KeyboardInput {
                        kind: KeyEventKind::KeyUp,
                        windows_key_code: vk,
                        native_key_code: 0,
                        character: None,
                        modifiers: s.mods,
                    }) {
                        eprintln!("weld demo: send KeyUp failed: {err}");
                    }
                }
            },

            WindowEvent::CursorMoved { position, .. } => {
                s.cursor = (position.x as f32, position.y as f32);
                if s.frames_imported == 0 {
                    return;
                }
                if let Err(err) = s.producer.send_mouse_input(MouseInput {
                    x: position.x as i32,
                    y: position.y as i32,
                    button: MouseButton::Left,
                    action: MouseAction::Moved,
                    modifiers: s.mods,
                }) {
                    eprintln!("weld demo: mouse move failed: {err}");
                }
            },

            WindowEvent::MouseInput { state, button, .. } => {
                let mb = match button {
                    WinitMouseButton::Left => MouseButton::Left,
                    WinitMouseButton::Right => MouseButton::Right,
                    WinitMouseButton::Middle => MouseButton::Middle,
                    _ => return,
                };
                let action = if state == ElementState::Pressed {
                    MouseAction::Pressed
                } else {
                    MouseAction::Released
                };
                match mb {
                    MouseButton::Left => s.mods.left_button = state == ElementState::Pressed,
                    MouseButton::Middle => s.mods.middle_button = state == ElementState::Pressed,
                    MouseButton::Right => s.mods.right_button = state == ElementState::Pressed,
                }
                if s.frames_imported == 0 {
                    return;
                }
                if let Err(err) = s.producer.send_mouse_input(MouseInput {
                    x: s.cursor.0 as i32,
                    y: s.cursor.1 as i32,
                    button: mb,
                    action,
                    modifiers: s.mods,
                }) {
                    eprintln!("weld demo: mouse button failed: {err}");
                }
            },

            WindowEvent::MouseWheel { delta, .. } => {
                if s.frames_imported == 0 {
                    return;
                }
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((x * 20.0) as i32, (y * 20.0) as i32),
                    MouseScrollDelta::PixelDelta(d) => (d.x as i32, d.y as i32),
                };
                if let Err(err) = s.producer.send_mouse_input(MouseInput {
                    x: s.cursor.0 as i32,
                    y: s.cursor.1 as i32,
                    button: MouseButton::Left,
                    action: MouseAction::WheelScrolled {
                        delta_x: dx,
                        delta_y: dy,
                    },
                    modifiers: s.mods,
                }) {
                    eprintln!("weld demo: mouse wheel failed: {err}");
                }
            },

            WindowEvent::RedrawRequested => {
                if s.frame_transfer == FrameTransfer::CpuOnly {
                    match s.producer.acquire_frame_with_mode(&s.host_ctx) {
                        Ok(Some((frame, mode))) => {
                            s.frames_imported += 1;
                            eprintln!(
                                "weld demo: imported CPU-policy frame #{} via {mode:?} ({}x{} {:?})",
                                s.frames_imported,
                                frame.size.width,
                                frame.size.height,
                                frame.format
                            );
                            s.cpu_frame = Some(frame);
                        },
                        Ok(None) => {},
                        Err(err) => eprintln!("weld demo: acquire_frame failed: {err}"),
                    }
                } else {
                    match s.producer.acquire_reusable_frame(&s.host_ctx) {
                        Ok(Some(new_frame)) => {
                            s.frames_imported += 1;
                            if reuse_fixture_enabled() {
                                if !s.reuse_fixture_released {
                                    s.held_reusable_frames.push(new_frame);
                                    eprintln!(
                                        "REUSE FIXTURE: holding slot {}/3",
                                        s.held_reusable_frames.len()
                                    );
                                } else if let Some(expected) = s.reuse_resize_seen {
                                    if new_frame.size.width == expected.width
                                        && new_frame.size.height == expected.height
                                    {
                                        eprintln!(
                                            "REUSE FIXTURE PASS: three held aliases caused backpressure; resized {}x{} frame recovered",
                                            new_frame.size.width, new_frame.size.height
                                        );
                                        self.reuse_fixture_result = Some(true);
                                        s.frame = Some(new_frame);
                                    } else {
                                        eprintln!(
                                            "REUSE FIXTURE: waiting for resized frame, got {}x{} expected {}x{}",
                                            new_frame.size.width,
                                            new_frame.size.height,
                                            expected.width,
                                            expected.height
                                        );
                                        if let Err(err) = new_frame.release_after_submit() {
                                            eprintln!(
                                                "REUSE FIXTURE: stale-size release failed: {err}"
                                            );
                                        }
                                    }
                                } else if let Err(err) = new_frame.release_after_submit() {
                                    eprintln!(
                                        "REUSE FIXTURE: unexpected frame release failed: {err}"
                                    );
                                }
                            } else {
                                eprintln!(
                                    "weld demo: imported reusable frame #{} ({}x{} {:?})",
                                    s.frames_imported,
                                    new_frame.size.width,
                                    new_frame.size.height,
                                    new_frame.format
                                );
                                if let Some(previous) = s.frame.take()
                                    && let Err(err) = previous.release_after_submit()
                                {
                                    eprintln!("weld demo: reusable frame release failed: {err}");
                                }
                                s.frame = Some(new_frame);
                            }
                        },
                        Ok(None) => {},
                        Err(welding::WeldError::Import(
                            welding::native_frame::ImportError::TransferMismatch {
                                supplied: welding::native_frame::NativeFrameKind::CpuBitmap,
                                ..
                            },
                        )) if s.frame_transfer == FrameTransfer::PreferGpu => {
                            match s.producer.acquire_frame_with_mode(&s.host_ctx) {
                                Ok(Some((frame, mode))) => {
                                    s.frames_imported += 1;
                                    eprintln!(
                                        "weld demo: imported CPU fallback frame #{} via {mode:?} ({}x{} {:?})",
                                        s.frames_imported,
                                        frame.size.width,
                                        frame.size.height,
                                        frame.format
                                    );
                                    s.cpu_frame = Some(frame);
                                },
                                Ok(None) => {},
                                Err(err) => {
                                    eprintln!("weld demo: CPU fallback import failed: {err}")
                                },
                            }
                        },
                        Err(err) => {
                            if expect_gpu_frame_error() {
                                let matched = matches!(
                                    &err,
                                    welding::WeldError::Import(
                                        welding::native_frame::ImportError::FrameCopy(message)
                                    ) if message.contains("test-injected D3D11 copy failure")
                                );
                                if matched {
                                    eprintln!(
                                        "GPU-ONLY ERROR PASS: injected D3D11 copy failure surfaced as typed FrameCopy"
                                    );
                                } else {
                                    eprintln!(
                                        "GPU-ONLY ERROR FAIL: expected injected FrameCopy, received {err}"
                                    );
                                }
                                self.strict_error_result = Some(matched);
                                s.closing = true;
                                let _ = s.producer.close();
                            } else {
                                eprintln!("weld demo: acquire_reusable_frame failed: {err}");
                            }
                        },
                    }
                }

                if reuse_fixture_enabled()
                    && !s.reuse_resize_requested
                    && s.held_reusable_frames.len() == 3
                    && s.producer.reusable_backpressure_count() > 0
                {
                    let current = s.window.inner_size();
                    let requested = PhysicalSize::new(current.width + 80, current.height + 40);
                    s.reuse_resize_requested = true;
                    eprintln!(
                        "REUSE FIXTURE: three leases held; backpressure count {}; requesting {}x{} resize",
                        s.producer.reusable_backpressure_count(),
                        requested.width,
                        requested.height
                    );
                    let _ = s.window.request_inner_size(requested);
                }
                if reuse_fixture_enabled()
                    && !s.reuse_fixture_released
                    && s.held_reusable_frames.len() == 3
                    && s.producer.reusable_backpressure_count() > 0
                    && s.reuse_resize_seen.is_some()
                {
                    for held in s.held_reusable_frames.drain(..) {
                        if let Err(err) = held.release_after_submit() {
                            eprintln!("REUSE FIXTURE: held-frame release failed: {err}");
                        }
                    }
                    s.reuse_fixture_released = true;
                    eprintln!("REUSE FIXTURE: released held aliases after resize");
                }

                if s.focus_pending && !s.focus_attempted && s.frames_imported > 0 {
                    s.focus_attempted = true;
                    match s.producer.move_focus(FocusReason::Programmatic) {
                        Ok(()) => s.focus_pending = false,
                        Err(err) => eprintln!("weld demo: deferred move_focus failed: {err}"),
                    }
                }

                // Popup widget surface. CEF paints it separately from the view
                // and hides it without painting, so both questions get asked
                // every frame.
                match s.producer.acquire_popup(&s.host_ctx) {
                    Ok(Some(popup)) => {
                        eprintln!(
                            "weld demo: imported popup {}x{} at {},{}",
                            popup.rect.width, popup.rect.height, popup.rect.x, popup.rect.y
                        );
                        s.popup = Some(popup);
                    },
                    Ok(None) => {},
                    Err(err) => eprintln!("weld demo: acquire_popup failed: {err}"),
                }
                if s.producer.popup_rect().is_none() && s.popup.take().is_some() {
                    eprintln!("weld demo: popup closed");
                }

                // The page owns the cursor's meaning; the host owns the
                // pointer. Nothing shows an I-beam unless we apply it.
                if let Some(shape) = s.producer.poll_cursor_shape() {
                    eprintln!("weld demo: cursor -> {shape:?}");
                    s.window.set_cursor(winit_cursor(&shape));
                }

                // WELD_COOKIE_URL: request the store once a page has loaded,
                // then print whatever comes back. Proves the async read.
                if !s.cookies_requested
                    && s.frames_drawn > 90
                    && let Ok(url) = std::env::var("WELD_COOKIE_URL")
                {
                    s.cookies_requested = true;
                    // Write one first, so the read has something to find
                    // even on a site that sets none.
                    let probe = welding::Cookie {
                        name: "weld_probe".into(),
                        value: "w5".into(),
                        domain: "example.com".into(),
                        path: "/".into(),
                        ..Default::default()
                    };
                    match s.producer.set_cookie(&url, &probe) {
                        Ok(()) => eprintln!("weld demo: set_cookie accepted"),
                        Err(e) => eprintln!("weld demo: set_cookie failed: {e}"),
                    }
                    match s
                        .producer
                        .request_cookies(WebRequestId::new(4_294_967_297), Some(&url))
                    {
                        Ok(()) => eprintln!("weld demo: requested cookies for {url}"),
                        Err(e) => eprintln!("weld demo: request_cookies failed: {e}"),
                    }
                }
                // WELD_SCRIPT: evaluate once the page is up, then print the
                // value the renderer sent back.
                if !s.script_requested
                    && s.frames_drawn > 90
                    && let Ok(script) = std::env::var("WELD_SCRIPT")
                {
                    s.script_requested = true;
                    let id = WebRequestId::new(4_294_967_296);
                    match s.producer.request_script_result(id, &script) {
                        Ok(()) => eprintln!("weld demo: script request #{id}: {script}"),
                        Err(e) => eprintln!("weld demo: request_script_result failed: {e}"),
                    }
                }
                if let Some(completion) = s.producer.poll_snapshot_png() {
                    let snapshot_id = completion.id;
                    match completion.result {
                        Ok(bytes) => {
                            if let Some(path) = s.snapshot_path.as_ref() {
                                match std::fs::write(path, &bytes) {
                                    Ok(()) if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => {
                                        eprintln!(
                                            "weld demo: PNG snapshot #{snapshot_id} {} bytes -> {}",
                                            bytes.len(),
                                            path.display()
                                        );
                                    },
                                    Ok(()) => eprintln!("weld demo: snapshot was not a PNG"),
                                    Err(e) => eprintln!("weld demo: could not write snapshot: {e}"),
                                }
                            }
                        },
                        Err(e) => eprintln!("weld demo: snapshot #{snapshot_id} failed: {e}"),
                    }
                }

                s.popup_surfaces.tick(&s.host_ctx);
                while let Some(event) = s.producer.poll_web_surface_event() {
                    match event {
                        CefSurfaceEvent::Navigation(event) => {
                            eprintln!("weld demo: navigation event: {event:?}");
                            scripted::recover_if_crashed(&mut s.producer, &s.recover_url, &event);
                            if let welding::NavigationEvent::PopupBrowserOpened { id, .. } = &event
                            {
                                s.popup_surfaces
                                    .opened(*id, |id| s.producer.take_popup_browser(id));
                            }
                            scripted::answer_auth_if_challenged(&mut s.producer, &event);
                            scripted::answer_permission_if_asked(&mut s.producer, &event);
                            scripted::finish_page_drag_if_started(&mut s.producer, &event);
                        },
                        CefSurfaceEvent::WebMessage { message, url } => {
                            eprintln!("weld demo: web message from {url}: {message:.80?}");
                            scripted::answer_ping(&mut s.producer, &message);
                        },
                        CefSurfaceEvent::ScriptCompleted { id, result } => match result {
                            Ok(json) => eprintln!("weld demo: SCRIPT #{id} => {json}"),
                            Err(err) => eprintln!("weld demo: SCRIPT #{id} threw: {err}"),
                        },
                        CefSurfaceEvent::CookiesCompleted { id, result } => match result {
                            Ok(cookies) => {
                                eprintln!("weld demo: COOKIES #{id} n={}", cookies.len());
                                for c in cookies.iter().take(5) {
                                    eprintln!(
                                        "weld demo:   {}={} domain={} path={} secure={} http_only={}",
                                        c.name,
                                        c.value,
                                        c.domain,
                                        c.path,
                                        c.is_secure,
                                        c.is_http_only
                                    );
                                }
                            },
                            Err(err) => eprintln!("weld demo: COOKIES #{id} failed: {err}"),
                        },
                        _ => {},
                    }
                }

                // The scripted gestures, for a machine nobody is sitting at:
                // a <select> dropdown needs a real click, and a key never
                // reaches the DOM without a real key event.
                s.frames_drawn += 1;
                // WELD_FIND=<text> searches once the page is up; WELD_ZOOM
                // steps the zoom and reports where it landed.
                if s.frames_drawn == 200 {
                    if let Ok(text) = std::env::var("WELD_FIND") {
                        match s.producer.find(&text, true, false, false) {
                            Ok(()) => eprintln!("weld demo: find {text:?}"),
                            Err(e) => eprintln!("weld demo: find failed: {e}"),
                        }
                    }
                    if let Ok(pdf) = std::env::var("WELD_PDF") {
                        match s.producer.print_to_pdf(std::path::Path::new(&pdf)) {
                            Ok(()) => eprintln!("weld demo: print_to_pdf {pdf}"),
                            Err(e) => eprintln!("weld demo: print_to_pdf failed: {e}"),
                        }
                    }
                    if std::env::var("WELD_PRINT").is_ok() {
                        match s.producer.print() {
                            Ok(()) => eprintln!("weld demo: print dialog requested"),
                            Err(e) => eprintln!("weld demo: print failed: {e}"),
                        }
                    }
                    if std::env::var("WELD_ZOOM").is_ok() {
                        let _ = s.producer.zoom(welding::ZoomCommand::In);
                        let _ = s.producer.zoom(welding::ZoomCommand::In);
                        eprintln!("weld demo: zoom level now {}", s.producer.zoom_level());
                    }
                    eprintln!(
                        "weld demo: can_go_back={} can_go_forward={}",
                        s.producer.can_go_back(),
                        s.producer.can_go_forward()
                    );
                }
                if !s.snapshot_requested && s.frames_drawn > 90 && s.snapshot_path.is_some() {
                    s.snapshot_requested = true;
                    match s.producer.request_snapshot_png() {
                        Ok(id) => eprintln!("weld demo: PNG snapshot #{id} requested"),
                        Err(e) => eprintln!("weld demo: snapshot request failed: {e}"),
                    }
                }
                // WELD_CDP=<method> sends one CDP call once the page is up,
                // then every reply and event is printed as it arrives.
                if let Ok(method) = std::env::var("WELD_CDP") {
                    if s.frames_drawn == 200 {
                        let json = format!(r#"{{"id":1,"method":"{method}"}}"#);
                        match s.producer.send_devtools_message(&json) {
                            Ok(()) => eprintln!("weld demo: CDP sent {json}"),
                            Err(e) => eprintln!("weld demo: CDP send failed: {e}"),
                        }
                    }
                    while let Some(msg) = s.producer.poll_devtools_message() {
                        eprintln!("weld demo: CDP <- {}", &msg[..msg.len().min(110)]);
                    }
                }
                s.scripted.tick(&mut s.producer, s.frames_imported > 0);

                let output = match s.surface.get_current_texture() {
                    wgpu::CurrentSurfaceTexture::Success(t)
                    | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
                    wgpu::CurrentSurfaceTexture::Lost | wgpu::CurrentSurfaceTexture::Outdated => {
                        s.surface.configure(&s.host_ctx.device, &s.surface_config);
                        s.window.request_redraw();
                        return;
                    },
                    wgpu::CurrentSurfaceTexture::Timeout
                    | wgpu::CurrentSurfaceTexture::Occluded => {
                        s.window.request_redraw();
                        return;
                    },
                    wgpu::CurrentSurfaceTexture::Validation => {
                        eprintln!("weld demo: surface validation error");
                        return;
                    },
                };

                let target = output
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default());
                let mut enc =
                    s.host_ctx
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                            label: Some("blit"),
                        });

                let make_bg = |view: &wgpu::TextureView| {
                    s.host_ctx
                        .device
                        .create_bind_group(&wgpu::BindGroupDescriptor {
                            label: None,
                            layout: &s.bg_layout,
                            entries: &[
                                wgpu::BindGroupEntry {
                                    binding: 0,
                                    resource: wgpu::BindingResource::TextureView(view),
                                },
                                wgpu::BindGroupEntry {
                                    binding: 1,
                                    resource: wgpu::BindingResource::Sampler(&s.sampler),
                                },
                            ],
                        })
                };
                let bg = s
                    .frame
                    .as_ref()
                    .map(|f| make_bg(&f.view))
                    .or_else(|| s.cpu_frame.as_ref().map(|f| make_bg(&f.view)));
                let popup_bg = s.popup.as_ref().map(|p| make_bg(&p.texture.view));

                {
                    let clear_color = if bg.is_some() {
                        wgpu::Color::BLACK
                    } else {
                        wgpu::Color {
                            r: 0.1,
                            g: 0.1,
                            b: 0.1,
                            a: 1.0,
                        }
                    };
                    let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("blit"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &target,
                            resolve_target: None,
                            depth_slice: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(clear_color),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        ..Default::default()
                    });
                    if let Some(bg) = &bg {
                        rpass.set_pipeline(&s.pipeline);
                        rpass.set_bind_group(0, bg, &[]);
                        rpass.draw(0..3, 0..1);
                    }

                    // Popup widget (select dropdown, autocomplete) over the
                    // view, clipped to the rect CEF asked for. Same pipeline,
                    // different viewport.
                    if let (Some(popup), Some(popup_bg)) = (&s.popup, &popup_bg) {
                        let vw = s.surface_config.width as f32;
                        let vh = s.surface_config.height as f32;
                        let x = (popup.rect.x as f32).clamp(0.0, vw);
                        let y = (popup.rect.y as f32).clamp(0.0, vh);
                        let w = (popup.rect.width as f32).min(vw - x);
                        let h = (popup.rect.height as f32).min(vh - y);
                        if w > 0.0 && h > 0.0 {
                            rpass.set_viewport(x, y, w, h, 0.0, 1.0);
                            rpass.set_pipeline(&s.pipeline);
                            rpass.set_bind_group(0, popup_bg, &[]);
                            rpass.draw(0..3, 0..1);
                        }
                    }
                }

                s.host_ctx.queue.submit([enc.finish()]);
                // wgpu 30 moved presentation from SurfaceTexture to Queue.
                s.host_ctx.queue.present(output);
                // Outside fixture mode this counts presentation ticks so a
                // static accelerated browser can still finish. The animated
                // pixel fixture counts imported frames and cannot report
                // before a native texture actually arrives.
                let frame_progress = if pixel_fixture_enabled() {
                    s.frames_imported
                } else {
                    s.frames_drawn
                };
                let frame_limit_reached = !reuse_fixture_enabled()
                    && std::env::var("WELD_EXIT_AFTER_FRAMES")
                        .ok()
                        .and_then(|n| n.parse::<u32>().ok())
                        .is_some_and(|n| frame_progress >= n);
                let reuse_fixture_passed =
                    reuse_fixture_enabled() && self.reuse_fixture_result == Some(true);
                let timeout_reached = self
                    .timeout
                    .is_some_and(|timeout| self.started_at.elapsed() >= timeout);
                if !s.closing && (frame_limit_reached || timeout_reached || reuse_fixture_passed) {
                    if timeout_reached {
                        eprintln!("weld demo: exit after configured timeout");
                    } else {
                        eprintln!("weld demo: exit after {frame_progress} frames");
                    }
                    if pixel_fixture_enabled() {
                        self.fixture_result = Some(report(s));
                    }
                    s.closing = true;
                    s.popup_surfaces.close();
                    if let Err(e) = s.producer.close() {
                        eprintln!("weld demo: close failed: {e}");
                        el.exit();
                    }
                }
                if s.closing && s.producer.is_closed() && s.popup_surfaces.is_closed() {
                    el.exit();
                } else {
                    s.window.request_redraw();
                }
            },

            _ => {},
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let Some(s) = self.state.as_mut() else {
            return;
        };

        if s.closing {
            if s.producer.is_closed() && s.popup_surfaces.is_closed() {
                eprintln!("weld demo: CEF browser closed; exiting event loop");
                el.exit();
            } else {
                s.window.request_redraw();
            }
        } else {
            s.window.request_redraw();
        }
    }
}

// ── main ──────────────────────────────────────────────────────────────────────

#[allow(dead_code)]
pub(crate) fn run_direct() -> i32 {
    // The direct executable cannot supply CEF's Windows sandbox context. Keep
    // the trusted-content path available only through an explicit opt-in.
    let cef_path = std::env::var("CEF_PATH")
        .expect("CEF_PATH must point to the CEF binary distribution (contains libcef.dll)");
    if std::env::var("WELD_SANDBOX").as_deref() != Ok("unsandboxed") {
        eprintln!(
            "weld: Windows CEF is sandboxed by default; run the bootstrap bundle. \
             Set WELD_SANDBOX=unsandboxed only for trusted content."
        );
        return 114;
    }
    let sandbox = CefSandboxMode::UnsandboxedTrustedContent;
    match CefRuntime::execute_process_from(cef_path.as_ref(), sandbox) {
        Ok(Some(code)) => return code,
        Ok(None) => {},
        Err(error) => {
            eprintln!("weld: CEF subprocess probe failed: {error}");
            return 115;
        },
    }

    let runtime_config = runtime_config(&cef_path, sandbox);
    let runtime = CefRuntime::initialize(runtime_config).expect("weld: CEF initialize failed");
    run_browser(runtime)
}

/// Run inside CEF's Windows bootstrap/client-DLL contract.
///
/// # Safety
///
/// The pointers must be the unmodified values received by `RunWinMain`.
#[allow(dead_code)]
pub(crate) unsafe fn run_bootstrap(instance: *mut std::ffi::c_void, sandbox_info: *mut u8) -> i32 {
    // Sandboxed subprocesses may receive a reduced environment. The supported
    // bundle keeps libcef beside bootstrap.exe, so that location is canonical.
    let cef_path = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(std::path::Path::to_path_buf))
        .or_else(|| std::env::var_os("CEF_PATH").map(Into::into));
    let Some(cef_path) = cef_path else {
        eprintln!("weld demo: cannot locate the bundled CEF distribution");
        return 110;
    };
    // SAFETY: the exported entry point forwards CEF's values without alteration,
    // and the bootstrap retains the context for the duration of this call.
    let context =
        match unsafe { welding::CefWindowsSandboxContext::from_raw(instance, sandbox_info) } {
            Ok(context) => context,
            Err(error) => {
                eprintln!("weld demo: invalid CEF bootstrap sandbox context: {error}");
                return 111;
            },
        };
    match context.execute_process(&cef_path) {
        Ok(Some(code)) => return code,
        Ok(None) => {},
        Err(error) => {
            eprintln!("weld demo: sandboxed CEF subprocess probe failed: {error}");
            return 112;
        },
    }

    let runtime_config = runtime_config(&cef_path.to_string_lossy(), CefSandboxMode::Sandboxed);
    let runtime = match context.initialize(runtime_config) {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("weld demo: sandboxed CEF initialize failed: {error}");
            return 113;
        },
    };
    run_browser(runtime)
}

fn runtime_config(cef_path: &str, sandbox: CefSandboxMode) -> CefRuntimeConfig {
    let mut runtime_config = CefRuntimeConfig::new(cef_path, sandbox);
    // WELD_SWITCHES=disable-popup-blocking,lang=en-GB
    if let Ok(list) = std::env::var("WELD_SWITCHES") {
        runtime_config.command_line_switches = list
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| match s.split_once('=') {
                Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
                None => (s.to_owned(), None),
            })
            .collect();
        eprintln!(
            "weld demo: switches {:?}",
            runtime_config.command_line_switches
        );
    }
    // WELD_CACHE_ROOT is the CEF root cache. WELD_PROFILE must name a child
    // path, but its final directory must be left for CEF to create.
    runtime_config.cache_path = std::env::var_os("WELD_CACHE_ROOT")
        .map(Into::into)
        .or_else(|| Some(std::env::temp_dir().join("wgpu-weld-demo-cache")));
    // WELD_UA replaces the whole User-Agent; WELD_UA_PRODUCT only the token.
    runtime_config.user_agent = std::env::var("WELD_UA").ok();
    runtime_config.user_agent_product = std::env::var("WELD_UA_PRODUCT").ok();
    runtime_config.url_schemes = host_surfaces::schemes();
    runtime_config
}

fn run_browser(runtime: CefRuntime) -> i32 {
    // Renderer/GPU helpers returned above before logging is initialized.
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();

    if reuse_fixture_enabled() && frame_transfer() == FrameTransfer::CpuOnly {
        eprintln!("REUSE FIXTURE FAIL: reusable Windows destination frames require GPU transfer");
        return 1;
    }
    eprintln!(
        "weld demo: transfer={:?}, forced D3D failure={}, expected GPU-only error={}",
        frame_transfer(),
        std::env::var_os("WELD_TEST_FORCE_D3D_COPY_FAILURE").is_some(),
        expect_gpu_frame_error()
    );

    let event_loop = EventLoop::new().expect("event loop creation failed");
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = DemoApp::new(runtime);
    event_loop.run_app(&mut app).expect("event loop error");
    if pixel_fixture_enabled() && app.fixture_result != Some(true) {
        return 1;
    }
    if reuse_fixture_enabled() && app.reuse_fixture_result != Some(true) {
        return 1;
    }
    if expect_gpu_frame_error() && app.strict_error_result != Some(true) {
        return 1;
    }
    0
}

fn report(state: &DemoState) -> bool {
    let Some((format, texture)) = state
        .frame
        .as_ref()
        .map(|frame| (frame.format, &frame.texture))
        .or_else(|| {
            state
                .cpu_frame
                .as_ref()
                .map(|frame| (frame.format, &frame.texture))
        })
    else {
        eprintln!("PIXEL FIXTURE FAIL: no frame was ever imported");
        return false;
    };
    let Some(expected) = pixel_fixture_expected(format) else {
        eprintln!(
            "PIXEL FIXTURE FAIL: unsupported texture format {:?}",
            format
        );
        return false;
    };
    match probe::sample(&state.host_ctx.device, &state.host_ctx.queue, texture) {
        Ok(readback) => {
            let matched = readback.matching_pixels(expected, PIXEL_TOLERANCE);
            let total = readback.total_pixels();
            if matched == total {
                eprintln!(
                    "PIXEL FIXTURE PASS: {matched}/{total} center pixels at {:?} matched {:?} ±{PIXEL_TOLERANCE}",
                    readback.origin, expected
                );
                true
            } else {
                eprintln!(
                    "PIXEL FIXTURE FAIL: {matched}/{total} center pixels at {:?} matched {:?} ±{PIXEL_TOLERANCE}; first pixels {:?}",
                    readback.origin, expected, readback.first_pixels
                );
                false
            }
        },
        Err(error) => {
            eprintln!("PIXEL FIXTURE FAIL: readback failed: {error}");
            false
        },
    }
}

fn pixel_fixture_enabled() -> bool {
    std::env::var_os("WELD_PIXEL_FIXTURE").is_some()
}

fn reuse_fixture_enabled() -> bool {
    std::env::var_os("WELD_REUSE_FIXTURE").is_some()
}

fn expect_gpu_frame_error() -> bool {
    std::env::var_os("WELD_EXPECT_GPU_FRAME_ERROR").is_some()
}

fn frame_transfer() -> FrameTransfer {
    match std::env::var("WELD_FRAME_TRANSFER").as_deref() {
        Ok("gpu-only") => FrameTransfer::GpuOnly,
        Ok("cpu-only") => FrameTransfer::CpuOnly,
        Ok("prefer-gpu") | Err(std::env::VarError::NotPresent) => FrameTransfer::PreferGpu,
        Ok(value) => {
            panic!("WELD_FRAME_TRANSFER must be prefer-gpu, gpu-only, or cpu-only; got {value:?}")
        },
        Err(error) => panic!("WELD_FRAME_TRANSFER is not valid Unicode: {error}"),
    }
}

fn initial_url() -> String {
    if pixel_fixture_enabled() || reuse_fixture_enabled() {
        PIXEL_FIXTURE_URL.into()
    } else {
        std::env::var("WELD_URL").unwrap_or_else(|_| "https://example.com".into())
    }
}

fn pixel_fixture_expected(format: wgpu::TextureFormat) -> Option<[u8; 4]> {
    match format {
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => {
            Some([255, 144, 30, 255])
        },
        wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb => {
            Some([30, 144, 255, 255])
        },
        _ => None,
    }
}

/// `WELD_TIMEOUT_SECS=N`: gracefully close an unattended run after N seconds.
/// Unlike the frame limit, this works when a real GPU rejects CEF's native
/// frame import but the browser/input path is still being tested.
fn exit_after_seconds() -> Option<Duration> {
    std::env::var("WELD_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Shared vocabulary to winit's icons.
fn winit_cursor(shape: &welding::CursorShape) -> winit::window::Cursor {
    use welding::CursorShape as S;
    use winit::window::CursorIcon as I;
    let icon = match shape {
        S::Default => I::Default,
        S::Pointer => I::Pointer,
        S::Text => I::Text,
        S::Wait => I::Wait,
        S::Crosshair => I::Crosshair,
        S::Move => I::Move,
        S::NotAllowed => I::NotAllowed,
        S::Help => I::Help,
        S::Progress => I::Progress,
        S::ResizeNs => I::NsResize,
        S::ResizeEw => I::EwResize,
        S::ResizeNeSw => I::NeswResize,
        S::ResizeNwSe => I::NwseResize,
        S::ResizeAll => I::AllScroll,
        S::Grab => I::Grab,
        S::Grabbing => I::Grabbing,
        S::ZoomIn => I::ZoomIn,
        S::ZoomOut => I::ZoomOut,
        // Includes CEF's "hidden cursor" request, which winit expresses as
        // set_cursor_visible rather than an icon; left as Default here.
        S::Custom(_) => I::Default,
        _ => I::Default,
    };
    icon.into()
}

/// WELD_SCALE pins the scale factor for testing HiDPI on a 1x display. When it
/// is set it has to survive winit's ScaleFactorChanged, which reports the real
/// display density.
fn forced_scale() -> Option<f64> {
    std::env::var("WELD_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
}

/// `WELD_BACKGROUND=transparent` for alpha-0 windowless painting,
/// `WELD_BACKGROUND=rrggbb` for an opaque colour; unset or unparsable is the
/// library default (opaque white).
fn env_background() -> Option<[u8; 3]> {
    match std::env::var("WELD_BACKGROUND") {
        Ok(v) if v.eq_ignore_ascii_case("transparent") => None,
        Ok(v) => u32::from_str_radix(v.trim_start_matches('#'), 16)
            .ok()
            .map(|n| [(n >> 16) as u8, (n >> 8) as u8, n as u8])
            .or(Some([255, 255, 255])),
        Err(_) => Some([255, 255, 255]),
    }
}

fn log_scale_err(err: welding::WeldError) {
    eprintln!("weld demo: set_scale_factor failed: {err}");
}
