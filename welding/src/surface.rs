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

#[derive(Debug)]
pub struct SnapshotPngCompletion {
    pub id: SnapshotRequestId,
    pub result: Result<Vec<u8>, WeldError>,
}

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

#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum CefSurfaceEvent {
    Navigation(NavigationEvent),
    WebMessage {
        message: String,
        url: String,
    },
    ProducerFailed {
        message: String,
    },
    ScriptCompleted {
        id: WebRequestId,
        result: Result<String, String>,
    },
    CookiesCompleted {
        id: WebRequestId,
        result: Result<Vec<Cookie>, String>,
    },
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CefSurfaceMode {
    AcceleratedPaint,
    #[cfg(any(feature = "cpu-paint-fallback", feature = "cef-runtime"))]
    CpuPaint,
    Unsupported,
}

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
    pub popups: BrowserFeatureStatus,
    pub url_schemes: BrowserFeatureStatus,
    pub context_menus: BrowserFeatureStatus,
    pub console_messages: BrowserFeatureStatus,
    pub printer: BrowserFeatureStatus,
    pub drag_drop: BrowserFeatureStatus,
    pub touch: BrowserFeatureStatus,
    pub png_snapshot: BrowserFeatureStatus,
    pub profile_isolation: BrowserFeatureStatus,
    pub request_filter: BrowserFeatureStatus,
}

pub(crate) const CEF_OSR_DEVTOOLS_REASON: &str = "DevTools windows are disabled for windowless CEF: CEF 151 crashes Windows/Linux; macOS remains refused after its CEF 148 crash";

impl CefSurfaceCapabilities {
    pub fn probe() -> Self {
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
                request_filter: unavailable,
            };
        }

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
            devtools: BrowserFeatureStatus::Unsupported(CEF_OSR_DEVTOOLS_REASON),
            downloads: BrowserFeatureStatus::Supported,
            permission_requests: BrowserFeatureStatus::Supported,
            devtools_protocol: BrowserFeatureStatus::Supported,
            auth_challenges: BrowserFeatureStatus::Partial(
                "GetAuthCredentials is wired and answerable, but CEF 156 was not observed to \
                 call it for server or proxy auth",
            ),
            popups: BrowserFeatureStatus::Supported,
            url_schemes: BrowserFeatureStatus::Supported,
            context_menus: BrowserFeatureStatus::Supported,
            console_messages: BrowserFeatureStatus::Supported,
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
            drag_drop: BrowserFeatureStatus::Supported,
            touch: BrowserFeatureStatus::Supported,
            png_snapshot: BrowserFeatureStatus::Supported,
            profile_isolation: BrowserFeatureStatus::Supported,
            request_filter: BrowserFeatureStatus::Partial(
                "CEF opens web sockets without asking the host",
            ),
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
                caps.request_filter,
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

        assert_eq!(caps.script_execution, BrowserFeatureStatus::Supported);
        assert!(matches!(
            caps.devtools,
            BrowserFeatureStatus::Unsupported(CEF_OSR_DEVTOOLS_REASON)
        ));
        assert_eq!(caps.console_messages, BrowserFeatureStatus::Supported);
        assert_eq!(caps.cookies, BrowserFeatureStatus::Supported);
        assert_eq!(caps.script_result, BrowserFeatureStatus::Supported);
        assert_eq!(caps.downloads, BrowserFeatureStatus::Supported);
        assert!(caps.accelerated_paint_available);
        assert_eq!(caps.preferred_mode, CefSurfaceMode::AcceleratedPaint);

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

        assert!(matches!(
            caps.auth_challenges,
            BrowserFeatureStatus::Partial(_)
        ));

        assert_eq!(caps.popups, BrowserFeatureStatus::Supported);
        assert_eq!(caps.url_schemes, BrowserFeatureStatus::Supported);
        assert!(matches!(
            caps.request_filter,
            BrowserFeatureStatus::Partial(_)
        ));
    }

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PopupRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub struct PopupSurface {
    pub texture: ImportedTexture,
    pub rect: PopupRect,
}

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
    Custom(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImeComposition {
    pub bounds: PopupRect,
    pub selection_start: u32,
    pub selection_end: u32,
}

#[derive(Clone, Debug)]
pub struct CefSurfaceConfig {
    pub initial_url: String,
    pub initial_size: PhysicalSize<u32>,
    pub background_color: Option<[u8; 3]>,
    pub prefer_accelerated: bool,
    pub user_data_dir: Option<std::path::PathBuf>,
    pub devtools_protocol: bool,
    pub page_messages: bool,
    pub handle_permission_requests: bool,
    pub handle_auth_challenges: bool,
    pub handle_print_requests: bool,
    pub download_dir: Option<std::path::PathBuf>,
    pub popup_policy: crate::PopupPolicy,
    pub url_scheme_routes: Vec<crate::UrlSchemeRoute>,
    pub request_filter: Option<crate::RequestFilter>,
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
            request_filter: None,
            scale_factor: 1.0,
        }
    }
}

impl CefSurfaceConfig {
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

pub trait CefSurfaceProducer {
    fn mode(&self) -> CefSurfaceMode;

    fn frame_transfer(&self) -> crate::FrameTransfer {
        crate::FrameTransfer::PreferGpu
    }

    fn capabilities(&self) -> CefSurfaceCapabilities {
        CefSurfaceCapabilities::probe()
    }

    fn acquire_native_frame(&mut self) -> Option<crate::NativeFrame>;

    fn try_acquire_native_frame(&mut self) -> Result<Option<crate::NativeFrame>, WeldError> {
        Ok(self.acquire_native_frame())
    }

    fn acquire_frame(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<ImportedTexture>, WeldError>;

    fn acquire_frame_with_mode(
        &mut self,
        ctx: &HostWgpuContext,
    ) -> Result<Option<(ImportedTexture, CefSurfaceMode)>, WeldError> {
        let frame = self.acquire_frame(ctx)?;
        Ok(frame.map(|texture| (texture, self.mode())))
    }

    #[cfg(windows)]
    fn acquire_reusable_frame(
        &mut self,
        _ctx: &HostWgpuContext,
    ) -> Result<Option<crate::ReusableImportedTexture>, WeldError> {
        Err(WeldError::PlatformUnsupported(
            "reusable imported frames are only available from the Windows CEF producer",
        ))
    }

    fn acquire_popup(&mut self, _ctx: &HostWgpuContext) -> Result<Option<PopupSurface>, WeldError> {
        Ok(None)
    }

    fn popup_rect(&self) -> Option<PopupRect> {
        None
    }

    fn set_visible(&mut self, _visible: bool) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "visibility is not wired for this producer",
        ))
    }

    fn poll_cursor_shape(&mut self) -> Option<CursorShape> {
        None
    }

    fn poll_ime_composition(&mut self) -> Option<ImeComposition> {
        None
    }

    fn ime_set_composition(
        &mut self,
        _text: &str,
        _selection: (u32, u32),
    ) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    fn ime_commit_text(&mut self, _text: &str) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    fn ime_finish_composing(&mut self, _keep_selection: bool) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    fn ime_cancel_composition(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "IME is not wired for this producer",
        ))
    }

    fn resize(&mut self, size: PhysicalSize<u32>) -> Result<(), WeldError>;

    fn set_scale_factor(&mut self, _scale: f32) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "scale factor is not wired for this producer",
        ))
    }

    fn scale_factor(&self) -> f32 {
        1.0
    }

    fn load_url(&mut self, url: &str) -> Result<(), WeldError>;
    /// Loads inline HTML through a `data:` URL, so its origin is opaque and
    /// relative links have no base.
    fn load_html(&mut self, html: &str) -> Result<(), WeldError>;
    fn reload(&mut self) -> Result<(), WeldError>;

    fn send_devtools_message(&mut self, _json: &str) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "the DevTools protocol is not wired for this producer",
        ))
    }

    fn poll_devtools_message(&mut self) -> Option<String> {
        None
    }

    fn devtools_dropped(&self) -> u64 {
        0
    }

    fn grant_permission(&mut self, _id: PermissionId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "permission requests are not wired for this producer",
        ))
    }

    fn deny_permission(&mut self, _id: PermissionId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "permission requests are not wired for this producer",
        ))
    }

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

    fn cancel_auth(&mut self, _id: AuthId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "auth challenges are not wired for this producer",
        ))
    }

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

    fn request_repaint(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "repaint is not wired for this producer",
        ))
    }
    fn stop(&mut self) -> Result<(), WeldError>;
    fn can_go_back(&self) -> bool {
        false
    }

    fn can_go_forward(&self) -> bool {
        false
    }

    fn zoom(&mut self, _command: ZoomCommand) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "zoom is not wired for this producer",
        ))
    }

    fn set_zoom_level(&mut self, _level: f64) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "zoom is not wired for this producer",
        ))
    }

    fn zoom_level(&self) -> f64 {
        0.0
    }

    fn print_to_pdf(&mut self, _path: &std::path::Path) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "print to PDF is not wired for this producer",
        ))
    }

    fn print(&mut self) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "printing is not wired for this producer",
        ))
    }

    fn continue_print(&mut self, _id: PrintId, _layout: &PrintLayout) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    fn cancel_print(&mut self, _id: PrintId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    fn finish_print(&mut self, _id: PrintId) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "host-owned printing is not wired for this producer",
        ))
    }

    fn request_snapshot_png(&mut self) -> Result<SnapshotRequestId, WeldError> {
        Err(WeldError::PlatformUnsupported(
            "PNG snapshots are not wired for this producer",
        ))
    }

    fn poll_snapshot_png(&mut self) -> Option<SnapshotPngCompletion> {
        None
    }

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

    fn send_pointer_input(&mut self, _event: PointerInput) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "touch input is not wired for this producer",
        ))
    }

    fn send_drag_input(&mut self, _event: DragInput) -> Result<(), WeldError> {
        Err(WeldError::PlatformUnsupported(
            "drag and drop is not wired for this producer",
        ))
    }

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

    fn post_web_message(&mut self, message: &str) -> Result<(), WeldError>;

    fn poll_web_surface_event(&mut self) -> Option<CefSurfaceEvent>;

    fn execute_script(&mut self, script: &str, source_url: &str) -> Result<(), WeldError>;

    fn request_script_result(&mut self, _id: WebRequestId, _script: &str) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "script results are not wired for this producer".into(),
        ))
    }

    fn set_cookie(&mut self, _url: &str, _cookie: &Cookie) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    fn request_cookies(&mut self, _id: WebRequestId, _url: Option<&str>) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    fn delete_cookies(&mut self, _url: Option<&str>, _name: Option<&str>) -> Result<(), WeldError> {
        Err(WeldError::BrowserOp(
            "cookies are not wired for this producer".into(),
        ))
    }

    fn open_devtools_window(&self) -> Result<(), WeldError>;

    fn browser_id(&self) -> i32;

    fn is_closed(&self) -> bool {
        false
    }

    fn close(&mut self) -> Result<(), WeldError>;

    // The deprecated 0.15 names go in the release after 0.16.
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
}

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
    pub left_button: bool,
    pub middle_button: bool,
    pub right_button: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PointerInput {
    pub id: i32,
    pub device: PointerDevice,
    pub x: f32,
    pub y: f32,
    pub radius_x: f32,
    pub radius_y: f32,
    pub rotation_angle: f32,
    pub pressure: f32,
    pub phase: TouchPhase,
    pub modifiers: EventModifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerDevice {
    Touch,
    Pen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Started,
    Moved,
    Ended,
    Cancelled,
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragFile {
    pub path: std::path::PathBuf,
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragPayload {
    pub files: Vec<DragFile>,
    pub link_url: Option<String>,
    pub link_title: Option<String>,
    pub fragment_text: Option<String>,
    pub fragment_html: Option<String>,
    pub fragment_base_url: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DragInput {
    pub kind: DragEventKind,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomCommand {
    In,
    Out,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContextMenuTarget {
    Page,
    Frame,
    Link,
    Media,
    Selection,
    Editable,
    Other(u32),
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessTerminationStatus {
    Abnormal,
    Killed,
    Crashed,
    OutOfMemory,
    LaunchFailed,
    IntegrityFailure,
    Unknown(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FocusReason {
    Programmatic,
    Next,
    Previous,
}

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
    ContentProcessTerminated {
        status: ProcessTerminationStatus,
        error_code: i32,
        error_string: String,
    },
    NewWindowRequested {
        url: String,
        user_gesture: bool,
    },
    PrintRequested {
        id: PrintId,
        has_selection: bool,
    },
    PrintJobReady {
        id: PrintId,
        title: String,
        pdf: std::path::PathBuf,
    },
    PrintEnded {
        id: PrintId,
    },
    PopupBrowserOpened {
        id: crate::PopupBrowserId,
        url: String,
        user_gesture: bool,
        size: PhysicalSize<u32>,
    },
    PdfPrintFinished {
        path: std::path::PathBuf,
        ok: bool,
    },
    DragStarted {
        payload: DragPayload,
        allowed_operations: DragOperations,
        x: i32,
        y: i32,
    },
    FindResult {
        count: i32,
        active_match: i32,
        final_update: bool,
    },
    ContextMenuRequested {
        x: i32,
        y: i32,
        targets: Vec<ContextMenuTarget>,
        link_url: String,
        source_url: String,
        page_url: String,
        selection_text: String,
    },
    PermissionRequested {
        id: PermissionId,
        origin: String,
        permissions: Vec<PermissionKind>,
        raw: u32,
    },
    AuthChallenged {
        id: AuthId,
        url: String,
        host: String,
        port: u16,
        realm: String,
        scheme: String,
        is_proxy: bool,
    },
    DownloadStarted {
        id: DownloadId,
        url: String,
        suggested_filename: String,
        destination_path: std::path::PathBuf,
        total_bytes_expected: Option<u64>,
    },
    DownloadProgress {
        id: DownloadId,
        bytes_received: u64,
        total_bytes_expected: Option<u64>,
    },
    DownloadFinished {
        id: DownloadId,
        destination_path: std::path::PathBuf,
        error: Option<String>,
    },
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
