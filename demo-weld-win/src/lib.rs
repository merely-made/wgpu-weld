#[path = "blit.rs"]
mod blit;
#[path = "../../demo-shared/host_surfaces.rs"]
mod host_surfaces;
#[path = "keys.rs"]
mod keys;
#[path = "main.rs"]
mod main_app;
#[path = "probe.rs"]
mod probe;
#[path = "scripted.rs"]
mod scripted;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn RunWinMain(
    instance: cef::sys::HINSTANCE,
    _command_line: *const u8,
    _command_show: i32,
    sandbox_info: *mut u8,
) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        unsafe { main_app::run_bootstrap(instance.0.cast(), sandbox_info) }
    }))
    .unwrap_or_else(|_| {
        eprintln!("weld demo: panic escaped the sandboxed browser entry point");
        199
    })
}
