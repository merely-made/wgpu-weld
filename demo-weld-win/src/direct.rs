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

fn main() {
    std::process::exit(main_app::run_direct());
}
