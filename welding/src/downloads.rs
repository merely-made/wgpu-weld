use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::surface::{CefSurfaceEvent, NavigationEvent, WebEventQueue};

#[cfg(feature = "cef-runtime")]
mod cef_handler;
#[cfg(feature = "cef-runtime")]
pub(crate) use cef_handler::WeldDownloadHandler;

pub type DownloadId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadOp {
    Cancel,
    Pause,
    Resume,
}

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct Downloads {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    dir: Option<PathBuf>,
    active: HashMap<DownloadId, Transfer>,
}

struct Transfer {
    destination: PathBuf,
    pending: Option<DownloadOp>,
    last_progress: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Cancelled,
    Interrupted(i32),
    Complete,
}

impl Outcome {
    fn from_cef(cancelled: bool, interrupted: Option<i32>, complete: bool) -> Option<Self> {
        if cancelled {
            Some(Self::Cancelled)
        } else if let Some(reason) = interrupted {
            Some(Self::Interrupted(reason))
        } else {
            complete.then_some(Self::Complete)
        }
    }
}

struct Update {
    id: DownloadId,
    received: i64,
    total: i64,
    terminal: Option<(Outcome, PathBuf)>,
}

fn expected_bytes(total: i64) -> Option<u64> {
    (total > 0).then_some(total as u64)
}

impl Downloads {
    pub(crate) fn set_dir(&self, dir: Option<PathBuf>) {
        crate::callback_lock(&self.inner).dir = dir;
    }

    pub(crate) fn destination_for(&self, suggested_name: &str) -> Option<PathBuf> {
        let dir = crate::callback_lock(&self.inner).dir.clone()?;
        Some(native_path(dir.join(safe_file_name(suggested_name))))
    }

    pub(crate) fn is_enabled(&self) -> bool {
        crate::callback_lock(&self.inner).dir.is_some()
    }

    pub(crate) fn request(&self, id: DownloadId, op: DownloadOp) {
        if let Some(transfer) = crate::callback_lock(&self.inner).active.get_mut(&id) {
            transfer.pending = Some(op);
        }
    }

    pub(crate) fn take_pending(&self, id: DownloadId) -> Option<DownloadOp> {
        crate::callback_lock(&self.inner)
            .active
            .get_mut(&id)?
            .pending
            .take()
    }

    fn accept(
        &self,
        events: &WebEventQueue,
        id: DownloadId,
        url: String,
        suggested_filename: String,
        total: i64,
    ) -> Option<PathBuf> {
        let destination = self.destination_for(&suggested_filename)?;
        let mut inner = crate::callback_lock(&self.inner);
        let transfer = inner.active.entry(id).or_insert_with(|| {
            events.push(CefSurfaceEvent::Navigation(
                NavigationEvent::DownloadStarted {
                    id,
                    url,
                    suggested_filename,
                    destination_path: destination.clone(),
                    total_bytes_expected: expected_bytes(total),
                },
            ));
            Transfer {
                destination,
                pending: None,
                last_progress: None,
            }
        });
        Some(transfer.destination.clone())
    }

    fn update(&self, events: &WebEventQueue, update: Update, now: Instant) {
        let Update {
            id,
            received,
            total,
            terminal,
        } = update;
        let mut inner = crate::callback_lock(&self.inner);
        let Some(transfer) = inner.active.get_mut(&id) else {
            return;
        };
        if terminal.is_none()
            && transfer
                .last_progress
                .is_some_and(|last| now.duration_since(last) < PROGRESS_INTERVAL)
        {
            return;
        }
        transfer.last_progress = Some(now);
        events.push(CefSurfaceEvent::Navigation(
            NavigationEvent::DownloadProgress {
                id,
                bytes_received: received.max(0) as u64,
                total_bytes_expected: expected_bytes(total),
            },
        ));
        let Some((outcome, destination_path)) = terminal else {
            return;
        };
        let event = match outcome {
            Outcome::Cancelled => NavigationEvent::DownloadCancelled {
                id,
                destination_path,
            },
            Outcome::Interrupted(reason) => NavigationEvent::DownloadFinished {
                id,
                destination_path,
                error: Some(format!("interrupted: {reason}")),
            },
            Outcome::Complete => NavigationEvent::DownloadFinished {
                id,
                destination_path,
                error: None,
            },
        };
        events.push(CefSurfaceEvent::Navigation(event));
        inner.active.remove(&id);
    }
}

fn safe_file_name(name: &str) -> String {
    let last = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim()
        .trim_matches('.');
    let candidate = Path::new(last)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if candidate.is_empty() {
        "download".to_owned()
    } else {
        candidate.to_owned()
    }
}

#[cfg(windows)]
fn native_path(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if s.contains('/') {
        PathBuf::from(s.replace('/', "\\"))
    } else {
        path
    }
}

#[cfg(not(windows))]
fn native_path(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_suggested_name_cannot_escape_the_download_directory() {
        let d = Downloads::default();
        d.set_dir(Some(PathBuf::from("/downloads")));
        for hostile in [
            "../../.bashrc",
            "../.bashrc",
            "/etc/passwd",
            "..\\..\\evil.dll",
            "C:\\Windows\\evil.dll",
        ] {
            let path = d.destination_for(hostile).expect("dir is set");
            assert_eq!(
                path.parent(),
                Some(Path::new("/downloads")),
                "{hostile} escaped to {path:?}"
            );
        }
    }

    #[test]
    fn an_unusable_name_still_produces_a_path() {
        let d = Downloads::default();
        d.set_dir(Some(PathBuf::from("/downloads")));
        for empty in ["", "   ", "..", "/", "\\"] {
            assert_eq!(
                d.destination_for(empty).unwrap(),
                Path::new("/downloads/download"),
                "{empty:?} produced no usable name"
            );
        }
    }

    #[test]
    fn an_ordinary_name_is_left_alone() {
        let d = Downloads::default();
        d.set_dir(Some(PathBuf::from("/downloads")));
        assert_eq!(
            d.destination_for("report.pdf").unwrap(),
            Path::new("/downloads/report.pdf")
        );
    }

    #[test]
    fn no_directory_means_no_destination() {
        let d = Downloads::default();
        assert!(!d.is_enabled());
        assert_eq!(d.destination_for("report.pdf"), None);
    }

    #[derive(Default)]
    struct Fixture {
        downloads: Downloads,
        events: WebEventQueue,
    }

    impl Fixture {
        fn start(&self, id: DownloadId) {
            self.downloads.set_dir(Some("out".into()));
            self.downloads
                .accept(
                    &self.events,
                    id,
                    "https://example.org".into(),
                    "report.pdf".into(),
                    120,
                )
                .unwrap();
            assert!(
                matches!(self.next(), NavigationEvent::DownloadStarted {id: seen, ..} if seen == id)
            );
        }

        fn update(&self, id: DownloadId, received: i64, outcome: Option<Outcome>, now: Instant) {
            self.downloads.update(
                &self.events,
                Update {
                    id,
                    received,
                    total: 120,
                    terminal: outcome.map(|end| (end, "engine-reported-path".into())),
                },
                now,
            )
        }

        fn next(&self) -> NavigationEvent {
            let Some(CefSurfaceEvent::Navigation(event)) = self.events.poll() else {
                panic!("missing navigation event");
            };
            event
        }

        fn progress(&self, id: DownloadId, bytes: u64) {
            assert!(matches!(self.next(), NavigationEvent::DownloadProgress {
                id: seen,
                bytes_received,
                total_bytes_expected: Some(120),
            } if seen == id && bytes_received == bytes));
        }
    }

    #[test]
    fn duplicate_offer_keeps_destination_and_pending_control_once() {
        let f = Fixture::default();
        f.start(7);
        f.downloads.request(7, DownloadOp::Pause);
        let destination = f
            .downloads
            .accept(&f.events, 7, String::new(), "other.pdf".into(), 120);
        assert_eq!(destination.as_deref(), Some(Path::new("out/report.pdf")));
        assert!(f.events.poll().is_none());
        assert_eq!(f.downloads.take_pending(7), Some(DownloadOp::Pause));
        assert_eq!(f.downloads.take_pending(7), None);
    }

    #[test]
    fn premature_progress_and_controls_are_ignored() {
        let f = Fixture::default();
        f.update(1, 6, None, Instant::now());
        f.downloads.request(1, DownloadOp::Cancel);
        assert!(f.events.poll().is_none());
        f.start(1);
        assert_eq!(f.downloads.take_pending(1), None);
    }

    #[test]
    fn progress_is_throttled_per_transfer() {
        let f = Fixture::default();
        f.start(1);
        f.start(2);
        let now = Instant::now();
        f.update(1, 4, None, now);
        f.update(1, 8, None, now + Duration::from_millis(10));
        f.update(2, 9, None, now + Duration::from_millis(10));
        f.update(1, 11, None, now + PROGRESS_INTERVAL);
        f.progress(1, 4);
        f.progress(2, 9);
        f.progress(1, 11);
        assert!(f.events.poll().is_none());
    }

    #[test]
    fn interruption_without_completion_flushes_bytes_then_reason_and_retires() {
        let f = Fixture::default();
        f.start(3);
        let now = Instant::now();
        f.update(3, 17, None, now);
        f.downloads.request(3, DownloadOp::Cancel);
        f.update(3, 65, Outcome::from_cef(false, Some(21), false), now);
        f.progress(3, 17);
        f.progress(3, 65);
        assert!(matches!(
            f.next(),
            NavigationEvent::DownloadFinished {id: 3, destination_path, error: Some(reason)}
                if destination_path == Path::new("engine-reported-path") && reason == "interrupted: 21"
        ));
        assert_eq!(f.downloads.take_pending(3), None);
        f.downloads.request(3, DownloadOp::Resume);
        f.update(3, 65, Some(Outcome::Interrupted(21)), now);
        f.update(3, 120, Some(Outcome::Complete), now);
        f.update(3, 72, None, now + PROGRESS_INTERVAL);
        assert!(f.events.poll().is_none());
        f.start(3);
        assert_eq!(f.downloads.take_pending(3), None);
        f.update(3, 0, None, now);
        f.progress(3, 0);
    }

    #[test]
    fn cancellation_and_success_keep_distinct_terminal_events() {
        let f = Fixture::default();
        let now = Instant::now();
        f.start(4);
        f.start(5);
        f.update(4, 19, None, now);
        f.update(5, 80, None, now);
        f.update(4, 25, Outcome::from_cef(true, Some(40), false), now);
        f.update(5, 120, Outcome::from_cef(false, None, true), now);
        f.progress(4, 19);
        f.progress(5, 80);
        f.progress(4, 25);
        assert!(matches!(
            f.next(),
            NavigationEvent::DownloadCancelled { id: 4, .. }
        ));
        f.progress(5, 120);
        assert!(matches!(
            f.next(),
            NavigationEvent::DownloadFinished {
                id: 5,
                error: None,
                ..
            }
        ));
        assert!(f.events.poll().is_none());
        assert_eq!(Outcome::from_cef(false, None, false), None);
        assert_eq!(
            Outcome::from_cef(false, Some(21), true),
            Some(Outcome::Interrupted(21))
        );
    }
}
