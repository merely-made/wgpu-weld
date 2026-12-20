```no_run
fn main() {
    let cef_path = std::env::var("CEF_PATH").expect("CEF_PATH required");
    let sandbox = welding::CefSandboxMode::default();
    if let Some(code) = welding::CefRuntime::execute_process_from(cef_path.as_ref(), sandbox)
        .expect("failed to probe CEF subprocess role")
    {
        std::process::exit(code);
    }
    let config = welding::CefRuntimeConfig::new(cef_path, sandbox);
}
```

```rust,no_run
fn main() {
    let cef_path = std::env::var("CEF_PATH").expect("CEF_PATH required");
    let sandbox = welding::CefSandboxMode::default();
    #[cfg(not(windows))]
    if let Some(code) = welding::CefRuntime::execute_process_from(cef_path.as_ref(), sandbox)
        .expect("failed to probe CEF subprocess role")
    {
        std::process::exit(code);
    }
    let config = welding::CefRuntimeConfig::new(cef_path, sandbox);
}
```
