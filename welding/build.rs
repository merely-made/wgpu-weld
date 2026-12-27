fn main() {
    #[cfg(feature = "cef-runtime")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let mut build = cc::Build::new();
        for library in ["gbm", "egl", "glesv2"] {
            let info = pkg_config::Config::new()
                .cargo_metadata(library == "gbm")
                .probe(library)
                .unwrap_or_else(|err| {
                    panic!("Linux CEF frame transfer requires {library} development headers: {err}")
                });
            build.includes(info.include_paths);
        }
        let source = "src/linux_cef/snapshot.c";
        println!("cargo:rerun-if-changed={source}");
        build
            .file(source)
            .define("EGL_NO_X11", None)
            .define("EGL_NO_PLATFORM_SPECIFIC_TYPES", None)
            .compile("weld_frame_snapshot");
        println!("cargo:rustc-link-lib=dl");
    }
    if let Ok(cef_path) = std::env::var("CEF_PATH") {
        println!("cargo:rustc-env=CEF_PATH={cef_path}");
        println!("cargo:rerun-if-env-changed=CEF_PATH");
    }
}
