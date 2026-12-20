#[cfg(target_os = "macos")]
fn main() {
    let exe = std::env::current_exe().expect("helper: current_exe failed");

    let loader = cef::library_loader::LibraryLoader::new(&exe, true);
    if !loader.load() {
        eprintln!("helper: failed to load the Chromium Embedded Framework");
        std::process::exit(1);
    }

    let args = cef::args::Args::new();
    let sandbox = match std::env::var("WELD_SANDBOX").as_deref() {
        Ok("unsandboxed") => welding::CefSandboxMode::UnsandboxedTrustedContent,
        Ok("sandboxed") | Err(std::env::VarError::NotPresent) => welding::CefSandboxMode::Sandboxed,
        Ok(value) => {
            eprintln!("helper: WELD_SANDBOX must be 'sandboxed' or 'unsandboxed', got {value:?}");
            std::process::exit(1);
        },
        Err(error) => {
            eprintln!("helper: WELD_SANDBOX is not valid Unicode: {error}");
            std::process::exit(1);
        },
    };
    let code = welding::CefRuntime::try_run_subprocess(&args, sandbox).unwrap_or_else(|error| {
        eprintln!("helper: {error}");
        1
    });
    std::process::exit(code);
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("demo-weld-mac-helper is macOS-only");
    std::process::exit(1);
}
