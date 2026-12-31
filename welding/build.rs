// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

// Under the `cef-runtime` feature, `cef-dll-sys` downloads and links libcef
// from the configured CEF binary distribution. On Linux this build also compiles
// the callback-time EGL/GBM copier. CEF_PATH is exported for tooling.

fn main() {
    #[cfg(feature = "cef-runtime")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let mut build = cc::Build::new();
        for library in ["gbm", "egl", "glesv2"] {
            // EGL/GLES are loaded at runtime so a failed GPU initialization
            // does not take away the GBM CPU mapping path.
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
