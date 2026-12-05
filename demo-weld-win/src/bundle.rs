// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Build the sandboxed Windows CEF bundle.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{io::Write, path::PathBuf, process::Command};

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_dir = manifest_dir
        .parent()
        .expect("demo package must be inside the weld workspace");
    std::env::set_current_dir(workspace_dir)?;

    let output = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/bundle/demo-weld-win".to_owned()),
    );
    std::fs::create_dir_all(&output)?;

    let release = std::env::args().any(|arg| arg == "--release");
    let mut build = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    build.args(["build", "--package", "demo-weld-win", "--lib"]);
    build.args(["--message-format=json-render-diagnostics"]);
    if release {
        build.arg("--release");
    }
    let build_output = build.output()?;
    std::io::stderr().write_all(&build_output.stderr)?;
    if !build_output.status.success() {
        std::io::stderr().write_all(&build_output.stdout)?;
        return Err("sandbox client DLL build failed".into());
    }

    let mut client_dll = None;
    let mut client_pdb = None;
    for line in String::from_utf8_lossy(&build_output.stdout).lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if message["reason"] != "compiler-artifact"
            || message["target"]["name"] != "demo_weld_win_client"
            || !message["target"]["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "cdylib"))
        {
            continue;
        }
        if let Some(filenames) = message["filenames"].as_array() {
            for filename in filenames.iter().filter_map(serde_json::Value::as_str) {
                let path = PathBuf::from(filename);
                match path.extension().and_then(|extension| extension.to_str()) {
                    Some("dll") => client_dll = Some(path),
                    Some("pdb") => client_pdb = Some(path),
                    _ => {},
                }
            }
        }
    }
    let client_dll = client_dll.ok_or("Cargo did not report the sandbox client DLL artifact")?;
    let client_pdb = client_pdb.ok_or("Cargo did not report the sandbox client PDB artifact")?;
    println!("sandbox client DLL artifact: {}", client_dll.display());
    println!("sandbox client PDB artifact: {}", client_pdb.display());
    let stage =
        std::env::temp_dir().join(format!("demo-weld-win-bundle-stage-{}", std::process::id()));
    std::fs::create_dir_all(&stage)?;
    std::fs::copy(client_dll, stage.join("demo-weld-win.dll"))?;
    std::fs::copy(client_pdb, stage.join("demo-weld-win.pdb"))?;

    let executable = cef::build_util::win::bundle(&output, &stage, "demo-weld-win")?;
    std::fs::remove_dir_all(&stage)?;
    println!("bundled: {}", executable.display());
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("bundle-demo-weld-win is Windows-only");
    std::process::exit(1);
}
