use std::path::PathBuf;

use crate::error::WeldError;

#[derive(Clone, Debug)]
pub struct CefRuntimeConfig {
    pub cef_path: PathBuf,
    pub user_agent: Option<String>,
    pub user_agent_product: Option<String>,
    pub command_line_switches: Vec<(String, Option<String>)>,

    pub url_schemes: Vec<crate::UrlScheme>,

    pub sandbox: CefSandboxMode,

    pub browser_subprocess_path: Option<PathBuf>,

    pub cache_path: Option<PathBuf>,

    pub single_process: bool,

    pub log_severity: CefLogSeverity,
}

impl CefRuntimeConfig {
    pub fn new(cef_path: impl Into<PathBuf>, sandbox: CefSandboxMode) -> Self {
        CefRuntimeConfig {
            cef_path: cef_path.into(),
            user_agent: None,
            user_agent_product: None,
            command_line_switches: Vec::new(),
            url_schemes: Vec::new(),
            sandbox,
            browser_subprocess_path: None,
            cache_path: None,
            single_process: false,
            log_severity: CefLogSeverity::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
#[derive(Default)]
pub enum CefSandboxMode {
    UnsandboxedTrustedContent,

    #[default]
    Sandboxed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CefLogSeverity {
    #[default]
    Default,
    Verbose,
    Info,
    Warning,
    Error,
    Fatal,
    Disable,
}

#[cfg(feature = "cef-runtime")]
mod cef_backed {
    use super::*;
    use cef::args::Args;
    use cef::*;

    #[derive(Clone)]
    pub struct CefRuntime {
        pub(super) config: CefRuntimeConfig,
    }

    #[cfg(target_os = "windows")]
    pub struct CefWindowsSandboxContext<'a> {
        instance: cef::sys::HINSTANCE,
        sandbox_info: std::ptr::NonNull<u8>,
        _borrow: std::marker::PhantomData<&'a mut u8>,
    }

    #[cfg(target_os = "windows")]
    impl<'a> CefWindowsSandboxContext<'a> {
        pub unsafe fn from_raw(
            instance: *mut std::ffi::c_void,
            sandbox_info: *mut u8,
        ) -> Result<Self, WeldError> {
            let instance = std::ptr::NonNull::new(instance).ok_or_else(|| {
                WeldError::SandboxSetup(
                    "CEF bootstrap entered the client DLL without a process instance".into(),
                )
            })?;
            let sandbox_info = std::ptr::NonNull::new(sandbox_info).ok_or_else(|| {
                WeldError::SandboxSetup(
                    "CEF bootstrap entered the client DLL without a sandbox context".into(),
                )
            })?;
            Ok(Self {
                instance: cef::sys::HINSTANCE(instance.as_ptr().cast()),
                sandbox_info,
                _borrow: std::marker::PhantomData,
            })
        }

        pub fn execute_process(
            &self,
            cef_path: &std::path::Path,
        ) -> Result<Option<i32>, WeldError> {
            maybe_load_library(cef_path)?;
            pin_cef_api_version();
            let args = cef::MainArgs {
                instance: self.instance,
            };
            let mut app = crate::app::WeldApp::for_subprocess();
            let code =
                cef::execute_process(Some(&args), Some(&mut app), self.sandbox_info.as_ptr());
            if code >= 0 { Ok(Some(code)) } else { Ok(None) }
        }

        pub fn initialize(&self, config: CefRuntimeConfig) -> Result<CefRuntime, WeldError> {
            if config.sandbox != CefSandboxMode::Sandboxed {
                return Err(WeldError::SandboxSetup(
                    "a Windows bootstrap sandbox context requires CefSandboxMode::Sandboxed".into(),
                ));
            }
            maybe_load_library(&config.cef_path)?;
            pin_cef_api_version();
            let args = cef::MainArgs {
                instance: self.instance,
            };
            crate::url_scheme::validate(&config.url_schemes)?;
            let mut app = crate::app::WeldApp::for_browser(&config);
            let settings = build_settings(&config);
            let code = cef::initialize(
                Some(&args),
                Some(&settings),
                Some(&mut app),
                self.sandbox_info.as_ptr(),
            );
            if code == 0 {
                return Err(WeldError::InitFailed { code });
            }
            Ok(CefRuntime { config })
        }
    }

    impl CefRuntime {
        pub fn execute_process_from(
            cef_path: &std::path::Path,
            sandbox: CefSandboxMode,
        ) -> Result<Option<i32>, WeldError> {
            validate_direct_entrypoint(sandbox)?;
            #[cfg(target_os = "linux")]
            crate::linux_cef::core_dumps::disable_in_cef_child();
            maybe_load_library(cef_path)?;
            pin_cef_api_version();
            let args = Args::new();
            let mut app = crate::app::WeldApp::for_subprocess();
            let code = cef::execute_process(
                Some(args.as_main_args()),
                Some(&mut app),
                sandbox_info_for(sandbox),
            );
            if code >= 0 { Ok(Some(code)) } else { Ok(None) }
        }

        pub fn try_run_subprocess(
            args: &cef::args::Args,
            sandbox: CefSandboxMode,
        ) -> Result<i32, WeldError> {
            #[cfg(target_os = "linux")]
            crate::linux_cef::core_dumps::disable_in_cef_child();
            pin_cef_api_version();
            #[cfg(target_os = "macos")]
            let _sandbox = MacSandbox::initialize(args.as_main_args(), sandbox)?;
            let mut app = crate::app::WeldApp::for_subprocess();
            Ok(cef::execute_process(
                Some(args.as_main_args()),
                Some(&mut app),
                sandbox_info_for(sandbox),
            ))
        }

        pub fn run_subprocess(args: &cef::args::Args, sandbox: CefSandboxMode) -> i32 {
            match Self::try_run_subprocess(args, sandbox) {
                Ok(code) => code,
                Err(error) => {
                    eprintln!("welding: {error}");
                    1
                },
            }
        }

        pub fn initialize(config: CefRuntimeConfig) -> Result<Self, WeldError> {
            validate_direct_entrypoint(config.sandbox)?;
            maybe_load_library(&config.cef_path)?;
            pin_cef_api_version();
            let args = Args::new();
            crate::url_scheme::validate(&config.url_schemes)?;
            let mut app = crate::app::WeldApp::for_browser(&config);
            let settings = build_settings(&config);
            let code = cef::initialize(
                Some(args.as_main_args()),
                Some(&settings),
                Some(&mut app),
                sandbox_info_for(config.sandbox),
            );
            if code == 0 {
                return Err(WeldError::InitFailed { code });
            }
            Ok(CefRuntime { config })
        }

        pub fn run_message_loop(&self) {
            cef::run_message_loop();
        }

        pub fn do_message_loop_work(&self) {
            #[cfg(not(target_os = "windows"))]
            cef::do_message_loop_work();
        }

        pub fn config(&self) -> &CefRuntimeConfig {
            &self.config
        }
    }

    impl Drop for CefRuntime {
        fn drop(&mut self) {
            cef::shutdown();
        }
    }

    fn pin_cef_api_version() {
        let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
    }

    fn build_settings(config: &CefRuntimeConfig) -> cef::Settings {
        let mut s = cef::Settings {
            windowless_rendering_enabled: 1,
            multi_threaded_message_loop: cfg!(target_os = "windows") as _,
            external_message_pump: cfg!(not(target_os = "windows")) as _,
            no_sandbox: no_sandbox_for(config.sandbox),
            log_severity: match config.log_severity {
                CefLogSeverity::Default => LogSeverity::DEFAULT,
                CefLogSeverity::Verbose => LogSeverity::VERBOSE,
                CefLogSeverity::Info => LogSeverity::INFO,
                CefLogSeverity::Warning => LogSeverity::WARNING,
                CefLogSeverity::Error => LogSeverity::ERROR,
                CefLogSeverity::Fatal => LogSeverity::FATAL,
                CefLogSeverity::Disable => LogSeverity::DISABLE,
            },
            ..Default::default()
        };
        if let Some(cache_path) = config.cache_path.as_ref() {
            let path_str = cache_path.to_string_lossy();
            s.root_cache_path = (&*path_str).into();
        }
        if let Some(subprocess_path) = config.browser_subprocess_path.as_ref() {
            let path_str = subprocess_path.to_string_lossy();
            s.browser_subprocess_path = (&*path_str).into();
        }
        if let Some(ua) = config.user_agent.as_deref() {
            s.user_agent = ua.into();
        }
        if let Some(product) = config.user_agent_product.as_deref() {
            s.user_agent_product = product.into();
        }
        s
    }

    fn sandbox_info_for(sandbox: CefSandboxMode) -> *mut u8 {
        match sandbox {
            CefSandboxMode::UnsandboxedTrustedContent | CefSandboxMode::Sandboxed => {
                std::ptr::null_mut()
            },
        }
    }

    fn no_sandbox_for(sandbox: CefSandboxMode) -> i32 {
        match sandbox {
            CefSandboxMode::UnsandboxedTrustedContent => 1,
            CefSandboxMode::Sandboxed => 0,
        }
    }

    fn validate_direct_entrypoint(sandbox: CefSandboxMode) -> Result<(), WeldError> {
        #[cfg(target_os = "windows")]
        if sandbox == CefSandboxMode::Sandboxed {
            return Err(WeldError::SandboxSetup(
                "sandboxed Windows CEF requires bootstrap.exe and a client-DLL entry point; \
                 execute_process_from cannot create the required sandbox context"
                    .into(),
            ));
        }
        let _ = sandbox;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    struct MacSandbox {
        library: libloading::Library,
        context: std::ptr::NonNull<std::ffi::c_void>,
    }

    #[cfg(target_os = "macos")]
    impl MacSandbox {
        fn initialize(
            args: &cef::MainArgs,
            mode: CefSandboxMode,
        ) -> Result<Option<Self>, WeldError> {
            if mode == CefSandboxMode::UnsandboxedTrustedContent {
                return Ok(None);
            }

            let executable = std::env::current_exe().map_err(|error| {
                WeldError::SandboxSetup(format!("cannot locate macOS helper executable: {error}"))
            })?;
            let helper_dir = executable.parent().ok_or_else(|| {
                WeldError::SandboxSetup(
                    "macOS helper executable has no containing directory".into(),
                )
            })?;
            let library_path = helper_dir
                .join(
                    "../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib",
                )
                .canonicalize()
                .map_err(|error| {
                    WeldError::SandboxSetup(format!(
                        "cannot locate libcef_sandbox.dylib from {}: {error}",
                        executable.display()
                    ))
                })?;

            let library = unsafe { libloading::Library::new(&library_path) }.map_err(|error| {
                WeldError::SandboxSetup(format!("cannot load {}: {error}", library_path.display()))
            })?;
            let context = unsafe {
                let initialize = library
                    .get::<unsafe extern "C" fn(
                        std::os::raw::c_int,
                        *mut *mut std::os::raw::c_char,
                    ) -> *mut std::ffi::c_void>(b"cef_sandbox_initialize")
                    .map_err(|error| {
                        WeldError::SandboxSetup(format!(
                            "libcef_sandbox.dylib lacks cef_sandbox_initialize: {error}"
                        ))
                    })?;
                std::ptr::NonNull::new(initialize(args.argc, args.argv)).ok_or_else(|| {
                    WeldError::SandboxSetup("cef_sandbox_initialize returned null".into())
                })?
            };

            Ok(Some(Self { library, context }))
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for MacSandbox {
        fn drop(&mut self) {
            unsafe {
                match self
                    .library
                    .get::<unsafe extern "C" fn(*mut std::ffi::c_void)>(b"cef_sandbox_destroy")
                {
                    Ok(destroy) => destroy(self.context.as_ptr()),
                    Err(error) => eprintln!(
                        "welding: libcef_sandbox.dylib lacks cef_sandbox_destroy: {error}"
                    ),
                }
            }
        }
    }

    fn maybe_load_library(cef_path: &std::path::Path) -> Result<(), WeldError> {
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;

            const FRAMEWORK: &str =
                "Chromium Embedded Framework.framework/Chromium Embedded Framework";
            let lib_path = cef_path.join(FRAMEWORK);
            let c_path = std::ffi::CString::new(lib_path.as_os_str().as_bytes()).map_err(|_| {
                WeldError::CefLoadFailed {
                    path: lib_path.display().to_string(),
                }
            })?;
            let ok = unsafe { cef::load_library(Some(&*c_path.as_ptr().cast())) };
            if ok != 1 {
                return Err(WeldError::CefLoadFailed {
                    path: lib_path.display().to_string(),
                });
            }
        }
        #[cfg(target_os = "windows")]
        {
            use windows::Win32::System::LibraryLoader::SetDllDirectoryW;
            use windows::core::HSTRING;
            let wide = HSTRING::from(cef_path.as_os_str());
            unsafe {
                let _ = SetDllDirectoryW(&wide);
            }
        }
        let _ = cef_path;
        Ok(())
    }
}

#[cfg(feature = "cef-runtime")]
pub use cef_backed::CefRuntime;
#[cfg(all(feature = "cef-runtime", target_os = "windows"))]
pub use cef_backed::CefWindowsSandboxContext;

#[cfg(not(feature = "cef-runtime"))]
mod stub {
    use super::*;

    pub struct CefRuntime {
        pub(super) config: CefRuntimeConfig,
    }

    impl CefRuntime {
        pub fn execute_process_from(
            _cef_path: &std::path::Path,
            _sandbox: CefSandboxMode,
        ) -> Result<Option<i32>, WeldError> {
            Err(WeldError::FeatureRequired("cef-runtime"))
        }

        pub fn initialize(_config: CefRuntimeConfig) -> Result<Self, WeldError> {
            Err(WeldError::FeatureRequired("cef-runtime"))
        }

        pub fn run_message_loop(&self) {}
        pub fn do_message_loop_work(&self) {}

        pub fn config(&self) -> &CefRuntimeConfig {
            &self.config
        }
    }
}

#[cfg(not(feature = "cef-runtime"))]
pub use stub::CefRuntime;
