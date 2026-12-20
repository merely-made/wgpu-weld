use crate::native_frame::ImportError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum WeldError {
    #[error("welding feature {0} is required for this operation")]
    FeatureRequired(&'static str),

    #[cfg(feature = "cef-runtime")]
    #[error("cef::load_library returned failure for path {path}")]
    CefLoadFailed { path: String },

    #[error("CEF initialization failed (code {code})")]
    InitFailed { code: i32 },

    #[error("CEF sandbox setup failed: {0}")]
    SandboxSetup(String),

    #[error("CEF subprocess exit (code {0}); caller must std::process::exit with this value")]
    SubprocessExit(i32),

    #[error("CEF accelerated OSR unavailable: {reason}")]
    AcceleratedOsrUnavailable { reason: &'static str },

    #[error("CEF surface creation failed: {0}")]
    SurfaceCreation(String),

    #[error("URL scheme configuration: {0}")]
    UrlScheme(String),

    #[error("frame import error: {0}")]
    Import(#[from] ImportError),

    #[error("not supported on this platform: {0}")]
    PlatformUnsupported(&'static str),

    #[error("CEF browser operation failed: {0}")]
    BrowserOp(String),
}
