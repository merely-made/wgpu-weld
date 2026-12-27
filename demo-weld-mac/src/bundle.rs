#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use cef::build_util::mac::{BundleInfo, build_bundle};

    std::env::set_current_dir(env!("CARGO_MANIFEST_DIR"))?;

    let output = std::path::PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "../target/bundle".to_owned()),
    );
    std::fs::create_dir_all(&output)?;

    let bundle_path = build_bundle(
        &output,
        "demo-weld-mac",
        BundleInfo {
            name: "demo-weld-mac".to_owned(),
            identifier: "made.merely.wgpu-weld.demo".to_owned(),
            display_name: "welding demo".to_owned(),
            development_region: "English".to_owned(),
            version: semver::Version::new(0, 1, 0),
        },
    )?;

    println!("bundled: {}", bundle_path.display());
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("bundle-demo-weld-mac is macOS-only");
    std::process::exit(1);
}
