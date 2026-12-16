// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Keeps a crashed CEF child from core-dumping.
//!
//! Chromium learns that a renderer died when the kernel closes its sockets,
//! which happens only after any core dump is written. V8 reserves about
//! 1.4 TiB of address space and the sandbox leaves it dumpable, so with a piped
//! `core_pattern` (systemd-coredump, the default on Fedora) the kernel walked
//! it for more than 80 seconds before `OnRenderProcessTerminated` could fire.

use std::ffi::OsStr;

/// Set to `1` to let CEF children dump core, and accept the delay.
const KEEP_CORE_DUMPS: &str = "WELD_CEF_CORE_DUMPS";

/// Call before `cef_execute_process`. Does nothing in the browser process, so
/// the host's own crashes still dump. The zygote's forks inherit the limit.
pub(crate) fn disable_in_cef_child() {
    if !is_cef_child(std::env::args_os().skip(1))
        || std::env::var_os(KEEP_CORE_DUMPS).is_some_and(|value| value == "1")
    {
        return;
    }
    if let Err(error) = disable() {
        eprintln!("welding: could not disable CEF child core dumps: {error}");
    }
}

fn is_cef_child(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> bool {
    args.into_iter()
        .any(|arg| arg.as_ref().as_encoded_bytes().starts_with(b"--type="))
}

fn disable() -> std::io::Result<()> {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid, writable `rlimit` for the whole call.
    if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if limit.rlim_max == 0 {
        // A hard limit of zero cannot be raised, and the kernel ignores zero
        // when core_pattern is a pipe. Leave it no memory to dump instead.
        return std::fs::write("/proc/self/coredump_filter", "0");
    }
    // Exactly one byte is the kernel's "do not dump", piped or not
    // (fs/coredump.c).
    limit.rlim_cur = 1;
    // SAFETY: `limit` is a valid `rlimit`, and lowering a soft limit needs no
    // privilege.
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_cef_child;

    #[test]
    fn only_a_process_cef_started_counts_as_a_child() {
        assert!(is_cef_child(["--type=zygote", "--no-zygote-sandbox"]));
        assert!(is_cef_child(["--lang=en", "--type=renderer"]));
        assert!(!is_cef_child(["--typeface=serif", "page.html"]));
        assert!(!is_cef_child(std::iter::empty::<&str>()));
    }
}
