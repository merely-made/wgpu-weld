use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use cef::{
    ImplRequestContext, ImplRequestContextHandler, RequestContextHandler,
    WrapRequestContextHandler, rc::Rc as _,
};

use crate::{WeldError, runtime::CefRuntime, surface::CefSurfaceConfig};

cef::wrap_request_context_handler! {
    struct ProfileHandler {
        ready: Arc<AtomicBool>,
        filter: Option<crate::RequestFilter>,
    }

    impl RequestContextHandler {
        fn on_request_context_initialized(&self, _request_context: Option<&mut cef::RequestContext>) {
            self.ready.store(true, Ordering::Release);
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            _request: Option<&mut cef::Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            request_initiator: Option<&cef::CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<cef::ResourceRequestHandler> {
            crate::callback_boundary(|| {
                crate::request_filter::handler(self.filter.as_ref(), request_initiator)
            })
        }
    }
}

#[cfg(target_os = "linux")]
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(target_os = "linux")]
pub(crate) fn create_ready(
    runtime: &CefRuntime,
    config: &CefSurfaceConfig,
) -> Result<cef::RequestContext, WeldError> {
    let ready = Arc::new(AtomicBool::new(false));
    let context = create_noting(runtime, config, Some(ready.clone()))?;
    let started = std::time::Instant::now();
    runtime.do_message_loop_work();
    while !ready.load(Ordering::Acquire) {
        if started.elapsed() >= READY_TIMEOUT {
            return Err(WeldError::SurfaceCreation(
                "CEF did not finish opening the profile".into(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
        runtime.do_message_loop_work();
    }
    Ok(context)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn create(
    runtime: &CefRuntime,
    config: &CefSurfaceConfig,
) -> Result<cef::RequestContext, WeldError> {
    create_noting(runtime, config, None)
}

pub(crate) fn create_noting(
    runtime: &CefRuntime,
    config: &CefSurfaceConfig,
    ready: Option<Arc<AtomicBool>>,
) -> Result<cef::RequestContext, WeldError> {
    for route in &config.url_scheme_routes {
        route.validate(&runtime.config().url_schemes)?;
    }
    let mut settings = cef::RequestContextSettings::default();

    if let Some(path) = config.user_data_dir.as_ref() {
        if !path.is_absolute() {
            return Err(WeldError::SurfaceCreation(format!(
                "CefSurfaceConfig::user_data_dir must be absolute: {}",
                path.display()
            )));
        }

        let root = runtime.config().cache_path.as_ref().ok_or_else(|| {
            WeldError::SurfaceCreation(
                "CefRuntimeConfig::cache_path is required when a producer uses user_data_dir; \
                 otherwise CEF selects a shared platform-default root cache"
                    .into(),
            )
        })?;
        if !root.is_absolute() {
            return Err(WeldError::SurfaceCreation(format!(
                "CefRuntimeConfig::cache_path must be absolute for persistent profiles: {}",
                root.display()
            )));
        }
        if !path.starts_with(root) {
            return Err(WeldError::SurfaceCreation(format!(
                "CefSurfaceConfig::user_data_dir ({}) must be inside CefRuntimeConfig::cache_path ({})",
                path.display(),
                root.display(),
            )));
        }

        let path: cef::CefString = path.to_string_lossy().as_ref().into();
        settings.cache_path = path;
        settings.persist_session_cookies = 1;
    }

    let filter = config.request_filter.clone();
    let mut handler = (ready.is_some() || filter.is_some())
        .then(|| ProfileHandler::new(ready.unwrap_or_default(), filter));
    let context = cef::request_context_create_context(Some(&settings), handler.as_mut())
        .ok_or_else(|| {
            WeldError::SurfaceCreation("cef_request_context_create_context returned None".into())
        })?;
    for route in &config.url_scheme_routes {
        let scheme: cef::CefString = route.scheme.as_str().into();
        let host: cef::CefString = route.host.as_deref().unwrap_or_default().into();
        let mut factory = crate::url_scheme::WeldUrlSchemeFactory::build(route.handler.clone());
        if context.register_scheme_handler_factory(Some(&scheme), Some(&host), Some(&mut factory))
            == 0
        {
            return Err(WeldError::UrlScheme(format!(
                "CEF refused the route for {:?}",
                route.scheme
            )));
        }
    }
    Ok(context)
}
