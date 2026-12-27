use std::ffi::OsStr;

const KEEP_CORE_DUMPS: &str = "WELD_CEF_CORE_DUMPS";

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
    if unsafe { libc::getrlimit(libc::RLIMIT_CORE, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if limit.rlim_max == 0 {
        return std::fs::write("/proc/self/coredump_filter", "0");
    }
    limit.rlim_cur = 1;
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
