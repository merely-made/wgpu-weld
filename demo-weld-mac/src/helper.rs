// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! CEF subprocess helper.
//!
//! On macOS CEF does not re-execute the main application binary for its
//! renderer / GPU / utility processes. It launches the helper executables that
//! the bundler stamps into `Contents/Frameworks/<app> Helper*.app`. All five
//! helper bundles run this same binary; CEF tells them apart by the arguments
//! it passes.
//!
//! The only job here is to load the framework relative to the helper's own
//! bundle and hand control to CEF. Anything else, including logging setup,
//! would run once per subprocess.

#[cfg(target_os = "macos")]
fn main() {
    let exe = std::env::current_exe().expect("helper: current_exe failed");

    // `helper: true` resolves the framework up out of
    // `<app>.app/Contents/Frameworks/<app> Helper.app/Contents/MacOS/`.
    let loader = cef::library_loader::LibraryLoader::new(&exe, true);
    if !loader.load() {
        // No logger here, and stderr is the only channel a helper reliably has.
        eprintln!("helper: failed to load the Chromium Embedded Framework");
        std::process::exit(1);
    }

    // Go through welding rather than calling cef::execute_process directly, so
    // this helper hands CEF the same app the browser process does. Without it
    // the renderer has no handlers and script results never answer.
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
