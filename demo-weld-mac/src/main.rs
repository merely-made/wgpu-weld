mod blit;
#[path = "../../demo-shared/host_surfaces.rs"]
mod host_surfaces;
mod keys;
mod present;
mod probe;
mod scripted;

use std::{
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};

use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton as WinitMouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    platform::pump_events::{EventLoopExtPumpEvents, PumpStatus},
    window::{Window, WindowAttributes},
};

use welding::{
    CefRuntime, CefRuntimeConfig, CefSandboxMode, CefSurfaceConfig, CefSurfaceEvent,
    CefSurfaceProducer, EventModifiers, FocusDirection, HostWgpuContext, ImportedTexture, KeyEvent,
    KeyEventKind, MouseAction, MouseButton, MouseEvent, PopupSurface, WebRequestId,
    macos_cef::{MacosCefConfig, MacosCefProducer, PreparedMacosCefProfile},
};

use crate::keys::keycode_to_vk;

const PIXEL_FIXTURE_URL: &str = concat!(
    "data:text/html;base64,",
    "PHN0eWxlPmh0bWwsYm9keXttYXJnaW46MDt3aWR0aDoxMDAlO2hlaWdodDoxMDAlO2JhY2tncm91bmQ6IzFlOTBmZn1pe3Bvc2l0aW9uOmZpeGVkO3dpZHRoOjFweDtoZWlnaHQ6MXB4fTwvc3R5bGU+PGk+PC9pPjxzY3JpcHQ+bGV0IG49MDtzZXRJbnRlcnZhbCgoKT0+ZG9jdW1lbnQucXVlcnlTZWxlY3RvcignaScpLnN0eWxlLmJhY2tncm91bmQ9bisrJTI/JyMwMDAnOicjZmZmJywxNik8L3NjcmlwdD4="
);
const TEAR_FIXTURE_URL: &str = concat!(
    "data:text/html;base64,",
    "PCFkb2N0eXBlIGh0bWw+PHN0eWxlPmh0bWwsYm9keXttYXJnaW46MDt3aWR0aDoxMDAlO2hlaWdodDoxMDAlO292ZXJmbG93OmhpZGRlbjtiYWNrZ3JvdW5kOiMwMDB9PC9zdHlsZT48c2NyaXB0PmxldCBuPTA7ZnVuY3Rpb24gZigpe2RvY3VtZW50LmJvZHkuc3R5bGUuYmFja2dyb3VuZENvbG9yPShuKyslMik/IiNmZmZmZmYiOiIjMDAwMDAwIjtyZXF1ZXN0QW5pbWF0aW9uRnJhbWUoZil9cmVxdWVzdEFuaW1hdGlvbkZyYW1lKGYpPC9zY3JpcHQ+"
);
pub(crate) const PIXEL_TOLERANCE: u8 = 8;

struct DemoApp {
    cef_runtime: Option<CefRuntime>,
    pending: Option<PendingState>,
    state: Option<DemoState>,
    exit_after_frames: Option<u32>,
    exit_after_popups: Option<u32>,
    should_exit: bool,
    fixture_result: Option<bool>,
    scripted: scripted::ScriptedInput,
}

struct PendingState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    host_ctx: HostWgpuContext,
    config: MacosCefConfig,
    profile: PreparedMacosCefProfile,
    blit: blit::Blit,
    recover_url: String,
    snapshot_path: Option<std::path::PathBuf>,
    cef_runtime: CefRuntime,
}

struct DemoState {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    surface_config: wgpu::SurfaceConfiguration,
    host_ctx: HostWgpuContext,
    producer: MacosCefProducer,
    blit: blit::Blit,
    frame: Option<ImportedTexture>,
    tear_samples: u32,
    tear_failures: u32,
    tear_color_changes: u32,
    tear_last_color: Option<[u8; 4]>,
    popup: Option<PopupSurface>,
    popup_surfaces: host_surfaces::PopupSurfaces<MacosCefProducer>,
    frames_imported: u32,
    recover_url: String,
    battery_started: bool,
    ticks: u32,
    cdp_ticks: u32,
    snapshot_requested: bool,
    snapshot_path: Option<std::path::PathBuf>,
    popups_imported: u32,
    cursor: (f32, f32),
    mods: EventModifiers,
    focus_pending: bool,
    focus_attempted: bool,
    started_at: Instant,
    history_checked: bool,
    cef_runtime: CefRuntime,
}

impl ApplicationHandler for DemoApp {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.state.is_some() || self.pending.is_some() {
            return;
        }
        let window = Arc::new(
            el.create_window(
                WindowAttributes::default()
                    .with_title("welding demo — CEF → wgpu (Metal IOSurface)")
                    .with_inner_size(PhysicalSize::new(1280u32, 800u32)),
            )
            .expect("window creation failed"),
        );

        let (device, queue, surface, surface_config) = pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::METAL,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let surface = instance.create_surface(window.clone()).unwrap();
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    compatible_surface: Some(&surface),
                    force_fallback_adapter: false,
                    apply_limit_buckets: false,
                })
                .await
                .expect("no suitable wgpu Metal adapter");
            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("welding-demo"),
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
                color_space: wgpu::SurfaceColorSpace::Auto,
                alpha_mode: wgpu::CompositeAlphaMode::Auto,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
            };
            surface.configure(&device, &cfg);
            (device, queue, surface, cfg)
        });

        let host_ctx = HostWgpuContext::new(device, queue);
        log::info!("wgpu interop backend: {:?}", host_ctx.backend);
        let blit = blit::build(&host_ctx.device, surface_config.format);

        let cef_runtime = self.cef_runtime.take().unwrap();
        let win_size = window.inner_size();
        let scale = forced_scale().unwrap_or_else(|| window.scale_factor());
        let url = initial_url();
        let config = MacosCefConfig {
            surface: CefSurfaceConfig {
                initial_url: url.clone(),
                initial_size: win_size,
                scale_factor: scale as f32,
                background_color: env_background(),
                download_dir: std::env::var("WELD_DOWNLOAD_DIR").ok().map(Into::into),
                user_data_dir: std::env::var_os("WELD_PROFILE").map(Into::into),
                devtools_protocol: std::env::var("WELD_CDP").is_ok(),
                page_messages: std::env::var("WELD_PAGE_MESSAGES").is_ok(),
                handle_auth_challenges: std::env::var("WELD_AUTH").is_ok(),
                handle_permission_requests: std::env::var("WELD_PERMISSIONS").is_ok(),
                popup_policy: host_surfaces::popup_policy(),
                url_scheme_routes: host_surfaces::routes(),
                ..Default::default()
            },
        };
        let frame_transfer = frame_transfer();
        log::info!("selected frame transfer policy: {frame_transfer:?}");
        log::info!(
            "strict GPU error fixture enabled: {}",
            expect_gpu_frame_error()
        );
        #[cfg(debug_assertions)]
        if std::env::var_os("WELD_TEST_FORCE_MAC_GPU_SNAPSHOT_FAILURE").is_some() {
            log::info!("debug test injection: Metal snapshot failure enabled");
        }
        let profile = match MacosCefProducer::prepare_profile_with_transfer(
            &cef_runtime,
            &config,
            Some(&host_ctx),
            frame_transfer,
        ) {
            Ok(profile) => profile,
            Err(err) => {
                log::error!("failed to prepare CEF profile: {err}");
                self.cef_runtime = Some(cef_runtime);
                self.should_exit = true;
                return;
            },
        };
        self.pending = Some(PendingState {
            window,
            surface,
            surface_config,
            host_ctx,
            cef_runtime,
            config,
            profile,
            blit,
            recover_url: url,
            snapshot_path: std::env::var_os("WELD_SNAPSHOT").map(Into::into),
        });
    }

    fn window_event(
        &mut self,
        _el: &ActiveEventLoop,
        _win_id: winit::window::WindowId,
        event: WindowEvent,
    ) {
        let mut close_requested = false;
        let s = match self.state.as_mut() {
            Some(s) => s,
            None => return,
        };
        match event {
            WindowEvent::CloseRequested => {
                let _ = s.producer.close();
                close_requested = true;
            },

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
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
                let _ = s.producer.resize(size);
            },

            WindowEvent::Focused(true) => {
                s.focus_pending = true;
                s.focus_attempted = false;
            },

            WindowEvent::ModifiersChanged(m) => {
                s.mods.shift = m.state().shift_key();
                s.mods.ctrl = m.state().control_key();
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
                    let _ = s.producer.send_keyboard_input(KeyEvent {
                        kind: KeyEventKind::RawKeyDown,
                        windows_key_code: vk,
                        native_key_code: 0,
                        character: None,
                        modifiers: s.mods,
                    });
                    if let Some(ch) = ke.text.as_ref().and_then(|t| t.chars().next()) {
                        let _ = s.producer.send_keyboard_input(KeyEvent {
                            kind: KeyEventKind::Char,
                            windows_key_code: vk,
                            native_key_code: 0,
                            character: Some(ch),
                            modifiers: s.mods,
                        });
                    }
                } else {
                    let _ = s.producer.send_keyboard_input(KeyEvent {
                        kind: KeyEventKind::KeyUp,
                        windows_key_code: vk,
                        native_key_code: 0,
                        character: None,
                        modifiers: s.mods,
                    });
                }
            },

            WindowEvent::CursorMoved { position, .. } => {
                s.cursor = (position.x as f32, position.y as f32);
                if s.frames_imported == 0 {
                    return;
                }
                let _ = s.producer.send_mouse_input(MouseEvent {
                    x: position.x as i32,
                    y: position.y as i32,
                    button: MouseButton::Left,
                    action: MouseAction::Moved,
                    modifiers: s.mods,
                });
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
                    MouseButton::Left => s.mods.left_mouse_button = state == ElementState::Pressed,
                    MouseButton::Middle => {
                        s.mods.middle_mouse_button = state == ElementState::Pressed
                    },
                    MouseButton::Right => {
                        s.mods.right_mouse_button = state == ElementState::Pressed
                    },
                }
                if s.frames_imported == 0 {
                    return;
                }
                let _ = s.producer.send_mouse_input(MouseEvent {
                    x: s.cursor.0 as i32,
                    y: s.cursor.1 as i32,
                    button: mb,
                    action,
                    modifiers: s.mods,
                });
            },

            WindowEvent::MouseWheel { delta, .. } => {
                if s.frames_imported == 0 {
                    return;
                }
                let (dx, dy) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => ((x * 20.0) as i32, (y * 20.0) as i32),
                    MouseScrollDelta::PixelDelta(d) => (d.x as i32, d.y as i32),
                };
                let _ = s.producer.send_mouse_input(MouseEvent {
                    x: s.cursor.0 as i32,
                    y: s.cursor.1 as i32,
                    button: MouseButton::Left,
                    action: MouseAction::WheelScrolled {
                        delta_x: dx,
                        delta_y: dy,
                    },
                    modifiers: s.mods,
                });
            },

            _ => {},
        }
        if close_requested {
            self.should_exit = true;
        }
    }
}

impl DemoApp {
    fn start_pending(&mut self) {
        let Some(mut pending) = self.pending.take() else {
            return;
        };
        pending.cef_runtime.do_message_loop_work();
        let producer = match MacosCefProducer::try_new_with_prepared_profile(
            &pending.config,
            &mut pending.profile,
        ) {
            Ok(None) => {
                self.pending = Some(pending);
                return;
            },
            Ok(Some(producer)) => producer,
            Err(err) => {
                log::error!("failed to create CEF browser surface: {err}");
                self.should_exit = true;
                return;
            },
        };
        log::info!(
            "creating CEF browser ({}x{}) at {}",
            pending.config.surface.initial_size.width,
            pending.config.surface.initial_size.height,
            pending.config.surface.initial_url,
        );
        log::info!("CEF browser created");
        self.state = Some(DemoState {
            window: pending.window,
            surface: pending.surface,
            surface_config: pending.surface_config,
            host_ctx: pending.host_ctx,
            cef_runtime: pending.cef_runtime,
            producer,
            blit: pending.blit,
            frame: None,
            tear_samples: 0,
            tear_failures: 0,
            tear_color_changes: 0,
            tear_last_color: None,
            popup: None,
            popup_surfaces: host_surfaces::PopupSurfaces::new(),
            frames_imported: 0,
            recover_url: pending.recover_url,
            battery_started: false,
            ticks: 0,
            cdp_ticks: 0,
            snapshot_requested: false,
            snapshot_path: pending.snapshot_path,
            popups_imported: 0,
            cursor: (0.0, 0.0),
            mods: EventModifiers::default(),
            focus_pending: true,
            focus_attempted: false,
            started_at: Instant::now(),
            history_checked: false,
        });
    }

    fn tick(&mut self) {
        let exit_after = self.exit_after_frames;
        if self.state.is_none() {
            self.start_pending();
        }
        let Some(s) = self.state.as_mut() else {
            return;
        };

        s.cef_runtime.do_message_loop_work();

        match s.producer.acquire_frame_with_mode(&s.host_ctx) {
            Ok(Some((new_frame, mode))) => {
                if s.frames_imported == 0 {
                    eprintln!("weld demo: first frame used {mode:?}");
                }
                s.frames_imported += 1;
                if tear_fixture_enabled() {
                    match probe::sample_full(
                        &s.host_ctx.device,
                        &s.host_ctx.queue,
                        &new_frame.texture,
                    ) {
                        Ok(rb) => {
                            s.tear_samples += 1;
                            if !rb.uniform_within(8) || !rb.uniform_expected_fill(8) {
                                s.tear_failures += 1;
                                log::error!(
                                    "TEAR FIXTURE FAIL: imported frame #{} contains mixed pixels; first pixels {:?}",
                                    s.frames_imported,
                                    rb.first_pixels
                                );
                            }
                            if let Some(color) = rb.first_pixels.first().copied() {
                                if s.tear_last_color.is_some_and(|last| {
                                    last.iter().zip(color).any(|(a, b)| a.abs_diff(b) > 128)
                                }) {
                                    s.tear_color_changes += 1;
                                }
                                s.tear_last_color = Some(color);
                            }
                        },
                        Err(error) => {
                            s.tear_failures += 1;
                            log::error!(
                                "TEAR FIXTURE FAIL: could not read imported frame #{}: {error}",
                                s.frames_imported
                            );
                        },
                    }
                }
                log::info!(
                    "imported frame #{} ({}x{} {:?})",
                    s.frames_imported,
                    new_frame.size.width,
                    new_frame.size.height,
                    new_frame.format
                );
                s.frame = Some(new_frame);
            },
            Ok(None) => {},
            Err(error) if expect_gpu_frame_error() => {
                let matched = matches!(
                    &error,
                    welding::WeldError::Import(
                        welding::native_frame::ImportError::FrameCopy(message)
                    ) if message.contains("test-injected Metal snapshot failure")
                );
                if matched {
                    receipt(format_args!(
                        "GPU-ONLY ERROR PASS: injected Metal snapshot failure surfaced as typed FrameCopy"
                    ));
                } else {
                    receipt(format_args!(
                        "GPU-ONLY ERROR FAIL: expected injected FrameCopy, received {error}"
                    ));
                }
                self.fixture_result = Some(matched);
                let _ = s.producer.close();
                self.should_exit = true;
                return;
            },
            Err(error) => log::error!("acquire_frame error: {error}"),
        }

        if s.focus_pending && !s.focus_attempted && s.frames_imported > 0 {
            s.focus_attempted = true;
            match s.producer.move_focus(FocusDirection::Forward) {
                Ok(()) => s.focus_pending = false,
                Err(err) => log::warn!("deferred move_focus failed: {err}"),
            }
        }

        match s.producer.acquire_popup(&s.host_ctx) {
            Ok(Some(popup)) => {
                s.popups_imported += 1;
                log::info!(
                    "imported popup #{} ({}x{} at {},{})",
                    s.popups_imported,
                    popup.rect.width,
                    popup.rect.height,
                    popup.rect.x,
                    popup.rect.y
                );
                s.popup = Some(popup);
            },
            Ok(None) => {},
            Err(e) => log::error!("acquire_popup error: {e}"),
        }
        if s.producer.popup_rect().is_none() && s.popup.take().is_some() {
            log::info!("popup closed");
        }

        if let Some(shape) = s.producer.poll_cursor_shape() {
            log::info!("cursor -> {shape:?}");
            s.window.set_cursor(present::winit_cursor(&shape));
        }

        s.popup_surfaces.tick(&s.host_ctx);
        while let Some(event) = s.producer.poll_web_event() {
            match event {
                CefSurfaceEvent::Navigation(event) => {
                    log::info!("nav: {event:?}");
                    receipt(format_args!("nav: {event:?}"));
                    scripted::recover_if_crashed(&mut s.producer, &s.recover_url, &event);
                    if let welding::NavigationEvent::PopupBrowserOpened { id, .. } = &event {
                        s.popup_surfaces
                            .opened(*id, |id| s.producer.take_popup_browser(id));
                    }
                    scripted::answer_auth_if_challenged(&mut s.producer, &event);
                    scripted::answer_permission_if_asked(&mut s.producer, &event);
                    scripted::finish_page_drag_if_started(&mut s.producer, &event);
                },
                CefSurfaceEvent::WebMessage { message, url } => {
                    eprintln!("weld demo: web message from {url}: {message:.80?}");
                    receipt(format_args!("web message from {url}: {message:.80?}"));
                    scripted::answer_ping(&mut s.producer, &message);
                },
                CefSurfaceEvent::ScriptCompleted { id, result } => match result {
                    Ok(json) => {
                        log::info!("SCRIPT #{id} => {json}");
                        receipt(format_args!("script #{id}: {json}"));
                    },
                    Err(err) => {
                        log::error!("SCRIPT #{id} threw: {err}");
                        receipt(format_args!("script #{id} failed: {err}"));
                    },
                },
                CefSurfaceEvent::CookiesCompleted { id, result } => match result {
                    Ok(cookies) => {
                        log::info!("COOKIES #{id} n={}", cookies.len());
                        for cookie in cookies.iter().take(3) {
                            log::info!(
                                "  {}={} domain={}",
                                cookie.name,
                                cookie.value,
                                cookie.domain
                            );
                        }
                    },
                    Err(err) => log::error!("COOKIES #{id} failed: {err}"),
                },
                _ => {},
            }
        }

        s.ticks += 1;
        if s.cdp_ticks == 200 || s.ticks == 200 {
            if let Ok(text) = std::env::var("WELD_FIND") {
                match s.producer.find(&text, true, false, false) {
                    Ok(()) => {
                        eprintln!("weld demo: find {text:?}");
                        receipt(format_args!("find requested: {text:?}"));
                    },
                    Err(e) => {
                        eprintln!("weld demo: find failed: {e}");
                        receipt(format_args!("find failed: {e}"));
                    },
                }
            }
            if let Ok(pdf) = std::env::var("WELD_PDF") {
                match s.producer.print_to_pdf(std::path::Path::new(&pdf)) {
                    Ok(()) => {
                        eprintln!("weld demo: print_to_pdf {pdf}");
                        receipt(format_args!("pdf requested: {pdf}"));
                    },
                    Err(e) => {
                        eprintln!("weld demo: print_to_pdf failed: {e}");
                        receipt(format_args!("pdf request failed: {e}"));
                    },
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
                receipt(format_args!("zoom: requested +2"));
            }
        }
        if !s.history_checked
            && std::env::var("WELD_HISTORY").is_ok()
            && s.started_at.elapsed() >= Duration::from_secs(2)
        {
            s.history_checked = true;
            let back = s.producer.can_go_back();
            let forward = s.producer.can_go_forward();
            eprintln!("weld demo: can_go_back={back} can_go_forward={forward}");
            receipt(format_args!(
                "history: can_go_back={back} can_go_forward={forward}"
            ));
        }
        let wait_for_scripted_snapshot = std::env::var("WELD_SNAPSHOT_AFTER_SCRIPTED").is_ok();
        if !s.snapshot_requested
            && s.ticks > 90
            && s.snapshot_path.is_some()
            && (!wait_for_scripted_snapshot || self.scripted.complete())
        {
            s.snapshot_requested = true;
            match s.producer.request_snapshot_png() {
                Ok(id) => eprintln!("weld demo: PNG snapshot #{id} requested"),
                Err(e) => eprintln!("weld demo: snapshot request failed: {e}"),
            }
        }
        if let Ok(method) = std::env::var("WELD_CDP") {
            s.cdp_ticks += 1;
            if s.cdp_ticks == 200 {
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
        if !s.battery_started && s.ticks > 60 {
            s.battery_started = true;
            if let Ok(script) = std::env::var("WELD_SCRIPT") {
                let id = WebRequestId::new(u32::MAX as u64 + 1);
                match s.producer.request_script_result(id, &script) {
                    Ok(()) => log::info!("script request #{id}"),
                    Err(e) => log::error!("request_script_result failed: {e}"),
                }
            }
            if let Ok(url) = std::env::var("WELD_COOKIE_URL") {
                let probe = welding::Cookie {
                    name: "weld_probe".into(),
                    value: "parity".into(),
                    domain: "example.com".into(),
                    path: "/".into(),
                    ..Default::default()
                };
                match s.producer.set_cookie(&url, &probe) {
                    Ok(()) => log::info!("set_cookie accepted"),
                    Err(e) => log::error!("set_cookie failed: {e}"),
                }
                if let Err(e) = s
                    .producer
                    .request_cookies(WebRequestId::new(u32::MAX as u64 + 2), Some(&url))
                {
                    log::error!("request_cookies failed: {e}");
                }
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
                                receipt(format_args!("snapshot: {} bytes", bytes.len()));
                            },
                            Ok(()) => eprintln!("weld demo: snapshot was not a PNG"),
                            Err(e) => eprintln!("weld demo: could not write snapshot: {e}"),
                        }
                    }
                },
                Err(e) => eprintln!("weld demo: snapshot #{snapshot_id} failed: {e}"),
            }
        }
        self.scripted.tick(&mut s.producer, s.frames_imported > 0);

        let done = if self.scripted.armed() {
            self.exit_after_popups
                .is_some_and(|n| s.popups_imported >= n)
        } else {
            exit_after.is_some_and(|n| s.frames_imported >= n)
        };
        if done {
            self.fixture_result = Some(present::report(s));
            let _ = s.producer.close();
            self.should_exit = true;
            return;
        }

        present::render(s);
    }

    fn report_now(&mut self) {
        if let Some(s) = self.state.as_mut() {
            if expect_gpu_frame_error() {
                log::error!("GPU-ONLY ERROR FAIL: timed out before the expected typed frame error");
                self.fixture_result = Some(false);
            } else {
                self.fixture_result = Some(present::report(s));
            }
            let _ = s.producer.close();
        } else {
            log::error!("VALIDATION FAIL: browser state was never created");
            receipt(format_args!(
                "pixel-fixture: FAIL browser state was never created"
            ));
            self.fixture_result = Some(false);
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let exe = std::env::current_exe().expect("current_exe failed");
    let frameworks = exe
        .parent()
        .and_then(|macos| macos.parent())
        .map(|contents| contents.join("Frameworks"))
        .expect("could not resolve Contents/Frameworks from the executable path");
    if !frameworks
        .join("Chromium Embedded Framework.framework")
        .exists()
    {
        eprintln!(
            "demo-weld-mac must run from its .app bundle; no framework at {}\n\
             Build it with: cd demo-weld-mac && cargo run --bin bundle-demo-weld-mac",
            frameworks.display()
        );
        std::process::exit(1);
    }
    log::info!("framework directory: {}", frameworks.display());

    let sandbox = match std::env::var("WELD_SANDBOX").as_deref() {
        Ok("unsandboxed") => CefSandboxMode::UnsandboxedTrustedContent,
        Ok("sandboxed") | Err(std::env::VarError::NotPresent) => CefSandboxMode::Sandboxed,
        Ok(value) => panic!("WELD_SANDBOX must be 'sandboxed' or 'unsandboxed', got {value:?}"),
        Err(error) => panic!("WELD_SANDBOX is not valid Unicode: {error}"),
    };
    let mut config = CefRuntimeConfig::new(&frameworks, sandbox);
    config.cache_path = std::env::var_os("WELD_CACHE_ROOT")
        .map(Into::into)
        .or_else(|| Some(std::env::temp_dir().join("welding-demo-mac-cache")));
    config.user_agent = std::env::var("WELD_UA").ok();
    config.user_agent_product = std::env::var("WELD_UA_PRODUCT").ok();
    config.url_schemes = host_surfaces::schemes();
    config
        .command_line_switches
        .push(("use-mock-keychain".to_owned(), None));
    if let Ok(list) = std::env::var("WELD_SWITCHES") {
        config
            .command_line_switches
            .extend(
                list.split(',')
                    .filter(|s| !s.is_empty())
                    .map(|s| match s.split_once('=') {
                        Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
                        None => (s.to_owned(), None),
                    }),
            );
        eprintln!("weld demo: switches {:?}", config.command_line_switches);
    }
    let runtime = CefRuntime::initialize(config).expect("welding: CEF initialize failed");

    let exit_after_frames = std::env::var("WELD_EXIT_AFTER_FRAMES")
        .ok()
        .and_then(|v| v.parse::<u32>().ok());
    let timeout_explicit = std::env::var("WELD_TIMEOUT_SECS").is_ok();
    let timeout = Duration::from_secs(
        std::env::var("WELD_TIMEOUT_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(60),
    );
    if let Some(n) = exit_after_frames {
        log::info!(
            "unattended mode: will exit after {n} imported frames or {}s",
            timeout.as_secs()
        );
    }

    let mut event_loop = EventLoop::new().expect("event loop creation failed");
    event_loop.set_control_flow(ControlFlow::Poll);

    let scripted = scripted::ScriptedInput::from_env();
    let exit_after_popups = std::env::var("WELD_EXIT_AFTER_POPUPS")
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .or(scripted.armed().then_some(1));

    let scripted_armed = scripted.armed();
    let mut app = DemoApp {
        cef_runtime: Some(runtime),
        pending: None,
        state: None,
        exit_after_frames,
        exit_after_popups,
        should_exit: false,
        fixture_result: None,
        scripted,
    };

    let started = Instant::now();
    loop {
        if let PumpStatus::Exit(code) = event_loop.pump_app_events(Some(Duration::ZERO), &mut app) {
            log::info!("winit asked to exit ({code})");
            break;
        }
        app.tick();
        if app.should_exit {
            break;
        }
        if (exit_after_frames.is_some()
            || scripted_armed
            || timeout_explicit
            || expect_gpu_frame_error())
            && started.elapsed() >= timeout
        {
            log::warn!("timed out after {}s", timeout.as_secs());
            app.report_now();
            break;
        }
    }
    if let Some(s) = app.state.as_mut() {
        s.popup_surfaces.close();
        if let Err(error) = s.producer.close() {
            log::error!("could not close the CEF browser: {error}");
            std::process::exit(1);
        }
        let closing = Instant::now();
        while !(s.producer.is_closed() && s.popup_surfaces.is_closed()) {
            if closing.elapsed() >= timeout {
                log::error!("CEF browser did not finish closing");
                std::process::exit(1);
            }
            s.cef_runtime.do_message_loop_work();
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let failed = (pixel_fixture_enabled() || tear_fixture_enabled() || expect_gpu_frame_error())
        && app.fixture_result != Some(true);
    drop(app);
    log::info!("CEF shutdown complete");
    if failed {
        std::process::exit(1);
    }
}

pub(crate) fn pixel_fixture_enabled() -> bool {
    std::env::var_os("WELD_PIXEL_FIXTURE").is_some()
}

fn frame_transfer() -> welding::FrameTransfer {
    match std::env::var("WELD_FRAME_TRANSFER").as_deref() {
        Ok("gpu-only") => welding::FrameTransfer::GpuOnly,
        Ok("cpu-only") => welding::FrameTransfer::CpuOnly,
        Ok("prefer-gpu") | Err(std::env::VarError::NotPresent) => welding::FrameTransfer::PreferGpu,
        Ok(value) => {
            panic!("WELD_FRAME_TRANSFER must be prefer-gpu, gpu-only, or cpu-only; got {value:?}")
        },
        Err(error) => panic!("WELD_FRAME_TRANSFER is not valid Unicode: {error}"),
    }
}

pub(crate) fn tear_fixture_enabled() -> bool {
    std::env::var_os("WELD_TEAR_FIXTURE").is_some()
}

fn expect_gpu_frame_error() -> bool {
    std::env::var_os("WELD_EXPECT_GPU_FRAME_ERROR").is_some()
}

fn initial_url() -> String {
    if tear_fixture_enabled() {
        return TEAR_FIXTURE_URL.into();
    }
    if pixel_fixture_enabled() {
        PIXEL_FIXTURE_URL.into()
    } else {
        std::env::var("WELD_URL").unwrap_or_else(|_| "https://example.com".into())
    }
}

pub(crate) fn pixel_fixture_expected(format: wgpu::TextureFormat) -> Option<[u8; 4]> {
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

fn forced_scale() -> Option<f64> {
    std::env::var("WELD_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
}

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
    log::error!("set_scale_factor failed: {err}");
}

fn receipt(line: std::fmt::Arguments<'_>) {
    let Some(path) = std::env::var_os("WELD_RECEIPT") else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(file, "{line}");
}
