// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! System printing where the host owns the dialog and the spooler.
//!
//! CEF has no print dialog on Linux. It asks the embedder for the page layout,
//! renders a PDF, and hands that file back to be printed. `welding` carries
//! both questions to the host and never picks a printer itself:
//!
//! 1. [`NavigationEvent::PrintRequested`](crate::NavigationEvent::PrintRequested)
//!    arrives. The host shows its dialog, then calls
//!    [`continue_print`](crate::CefSurfaceProducer::continue_print) or
//!    [`cancel_print`](crate::CefSurfaceProducer::cancel_print).
//! 2. [`NavigationEvent::PrintJobReady`](crate::NavigationEvent::PrintJobReady)
//!    names a PDF. The host spools it, then calls
//!    [`finish_print`](crate::CefSurfaceProducer::finish_print), after which
//!    CEF deletes the file.
//! 3. [`NavigationEvent::PrintEnded`](crate::NavigationEvent::PrintEnded)
//!    closes the print, however it went.
//!
//! The printer, copies, duplex and colour are absent from [`PrintLayout`]
//! because they do not change the PDF: they belong to the spooler the host
//! hands it to.

use std::sync::Mutex;

use crate::error::WeldError;

/// Identifies one print from its request to its end.
pub type PrintId = u32;

const MM_PER_INCH: f64 = 25.4;

/// A sheet, in portrait orientation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrintPaper {
    pub width_mm: f64,
    pub height_mm: f64,
    /// The strip along every edge the printer cannot mark.
    pub unprintable_mm: f64,
}

impl PrintPaper {
    /// US Letter, 8.5 x 11 inches, with a quarter-inch unprintable edge.
    pub const LETTER: Self = Self {
        width_mm: 215.9,
        height_mm: 279.4,
        unprintable_mm: 6.35,
    };
    /// ISO A4, with a quarter-inch unprintable edge.
    pub const A4: Self = Self {
        width_mm: 210.0,
        height_mm: 297.0,
        unprintable_mm: 6.35,
    };
}

/// What the host's print dialog decided about the rendered pages.
#[derive(Clone, Debug, PartialEq)]
pub struct PrintLayout {
    pub paper: PrintPaper,
    pub landscape: bool,
    /// Inclusive page ranges, counted from 1. Empty prints every page.
    pub page_ranges: Vec<(u32, u32)>,
    /// Print the selected part of the page alone.
    pub selection_only: bool,
    /// Resolution for anything Chromium has to rasterize. Text stays vector.
    pub dpi: u32,
}

impl Default for PrintLayout {
    fn default() -> Self {
        Self {
            paper: PrintPaper::LETTER,
            landscape: false,
            page_ranges: Vec::new(),
            selection_only: false,
            dpi: 300,
        }
    }
}

/// A validated [`PrintLayout`] in the units CEF takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeviceLayout {
    pub(crate) dpi: i32,
    pub(crate) sheet: (i32, i32),
    /// x, y, width, height.
    pub(crate) printable: (i32, i32, i32, i32),
    /// Inclusive, counted from 0.
    pub(crate) page_ranges: Vec<(u32, u32)>,
}

impl PrintLayout {
    pub(crate) fn to_device(&self) -> Result<DeviceLayout, WeldError> {
        let bad = |what: &str| Err(WeldError::BrowserOp(format!("print layout: {what}")));
        if !(1..=4800).contains(&self.dpi) {
            return bad("dpi must be between 1 and 4800");
        }
        let units = |mm: f64| {
            let value = (mm / MM_PER_INCH * f64::from(self.dpi)).round();
            // NaN fails both comparisons. The bound keeps the cast exact.
            (value >= 0.0 && value <= 1_000_000.0).then_some(value as i32)
        };
        let (Some(width), Some(height), Some(edge)) = (
            units(self.paper.width_mm),
            units(self.paper.height_mm),
            units(self.paper.unprintable_mm),
        ) else {
            return bad("paper measurements are out of range");
        };
        if width <= 2 * edge || height <= 2 * edge {
            return bad("the paper has no printable area");
        }
        let mut page_ranges = Vec::with_capacity(self.page_ranges.len());
        for &(first, last) in &self.page_ranges {
            if first == 0 || last < first {
                return bad("page ranges count from 1 and must not run backwards");
            }
            page_ranges.push((first - 1, last - 1));
        }
        Ok(DeviceLayout {
            dpi: self.dpi as i32,
            sheet: (width, height),
            printable: (edge, edge, width - 2 * edge, height - 2 * edge),
            page_ranges,
        })
    }
}

/// Add Chromium's out-of-process print drivers to a `disable-features` list.
///
/// CEF 156 turns them on for Linux but never registers a client with the
/// service they need, so rendering a `CefPrintHandler` job aborts the browser
/// process (`PrintBackendServiceManager::GetRemoteIdForQueryWithUiClientId`).
/// In process, the same job works. A repeated switch replaces the earlier one,
/// so whatever the host disabled has to be carried along.
pub(crate) fn without_print_service(disabled: &str) -> String {
    const FEATURE: &str = "EnableOopPrintDrivers";
    if disabled.is_empty() {
        FEATURE.to_owned()
    } else if disabled.split(',').any(|name| name.trim() == FEATURE) {
        disabled.to_owned()
    } else {
        format!("{disabled},{FEATURE}")
    }
}

/// Where the current print stands. `D` answers the dialog, `J` the job.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stage<D, J> {
    /// The host is choosing a layout.
    Dialog(D),
    /// Chromium is rendering; nothing is waiting on the host.
    Rendering,
    /// The host is spooling the PDF.
    Job(J),
    /// Answered for the last time.
    Closing,
}

/// The one print a browser can have in progress, per CEF's contract.
pub(crate) struct Prints<D, J> {
    inner: Mutex<Inner<D, J>>,
}

struct Inner<D, J> {
    next_id: PrintId,
    enabled: bool,
    current: Option<(PrintId, Stage<D, J>)>,
}

impl<D, J> Default for Prints<D, J> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_id: 0,
                enabled: false,
                current: None,
            }),
        }
    }
}

// Callbacks are always handed back to the caller, never run in here: CEF can
// re-enter the print handler from inside one while the lock is held.
impl<D, J> Prints<D, J> {
    pub(crate) fn set_enabled(&self, enabled: bool) {
        crate::callback_lock(&self.inner).enabled = enabled;
    }

    pub(crate) fn is_enabled(&self) -> bool {
        crate::callback_lock(&self.inner).enabled
    }

    /// Name a print request, and hold its dialog callback if the host will
    /// answer. `false` means the request is refused and the id already spent:
    /// answering is off, or another print is still open.
    pub(crate) fn begin(&self, dialog: D) -> (PrintId, bool) {
        let mut inner = crate::callback_lock(&self.inner);
        let id = inner.allocate();
        let held = inner.enabled && inner.current.is_none();
        if held {
            inner.current = Some((id, Stage::Dialog(dialog)));
        }
        (id, held)
    }

    pub(crate) fn take_dialog(&self, id: PrintId, next: Stage<D, J>) -> Result<D, WeldError> {
        let mut inner = crate::callback_lock(&self.inner);
        match inner.current.take() {
            Some((current, Stage::Dialog(dialog))) if current == id => {
                inner.current = Some((id, next));
                Ok(dialog)
            },
            other => {
                inner.current = other;
                Err(WeldError::PlatformUnsupported(
                    "no print dialog is waiting on that id",
                ))
            },
        }
    }

    /// Hold the rendered job. `Err` returns it when no print is rendering.
    pub(crate) fn job_ready(&self, job: J) -> Result<PrintId, J> {
        let mut inner = crate::callback_lock(&self.inner);
        match &mut inner.current {
            Some((id, stage @ Stage::Rendering)) => {
                *stage = Stage::Job(job);
                Ok(*id)
            },
            _ => Err(job),
        }
    }

    pub(crate) fn take_job(&self, id: PrintId) -> Result<J, WeldError> {
        let mut inner = crate::callback_lock(&self.inner);
        match inner.current.take() {
            Some((current, Stage::Job(job))) if current == id => {
                inner.current = Some((id, Stage::Closing));
                Ok(job)
            },
            other => {
                inner.current = other;
                Err(WeldError::PlatformUnsupported(
                    "no print job is waiting on that id",
                ))
            },
        }
    }

    /// Forget the current print and return whatever it was holding.
    pub(crate) fn end(&self) -> Option<(PrintId, Stage<D, J>)> {
        crate::callback_lock(&self.inner).current.take()
    }
}

impl<D, J> Inner<D, J> {
    /// 0 reads like "no print" in host code, so it is never handed out.
    fn allocate(&mut self) -> PrintId {
        self.next_id = self.next_id.checked_add(1).unwrap_or(1);
        self.next_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestPrints = Prints<&'static str, &'static str>;

    fn enabled() -> TestPrints {
        let p = TestPrints::default();
        p.set_enabled(true);
        p
    }

    #[test]
    fn a_print_moves_from_dialog_to_job_to_end() {
        let p = enabled();
        let (id, held) = p.begin("dialog");
        assert!(held);
        assert_ne!(id, 0);
        assert_eq!(p.take_dialog(id, Stage::Rendering).unwrap(), "dialog");
        assert_eq!(p.job_ready("job"), Ok(id));
        assert_eq!(p.take_job(id).unwrap(), "job");
        assert_eq!(p.end(), Some((id, Stage::Closing)));
        assert_eq!(p.end(), None);
    }

    #[test]
    fn each_question_is_answered_once_and_in_order() {
        let p = enabled();
        let (id, _) = p.begin("dialog");
        assert!(p.take_job(id).is_err(), "no job exists yet");
        assert!(p.take_dialog(id + 1, Stage::Rendering).is_err());
        p.take_dialog(id, Stage::Rendering).unwrap();
        assert!(p.take_dialog(id, Stage::Rendering).is_err());
        p.job_ready("job").unwrap();
        p.take_job(id).unwrap();
        assert!(p.take_job(id).is_err());
    }

    #[test]
    fn a_job_without_a_print_is_handed_back() {
        let p = enabled();
        assert_eq!(p.job_ready("stray"), Err("stray"));
        let (id, _) = p.begin("dialog");
        p.take_dialog(id, Stage::Closing).unwrap();
        assert_eq!(p.job_ready("after cancel"), Err("after cancel"));
    }

    #[test]
    fn ending_returns_the_callback_still_held() {
        let p = enabled();
        let (id, _) = p.begin("dialog");
        assert_eq!(p.end(), Some((id, Stage::Dialog("dialog"))));
        assert_ne!(p.begin("next").0, id);
    }

    #[test]
    fn a_second_print_cannot_displace_an_open_one() {
        let p = enabled();
        let (first, _) = p.begin("first");
        let (second, held) = p.begin("second");
        assert!(!held);
        assert_ne!(first, second);
        assert_eq!(p.take_dialog(first, Stage::Rendering).unwrap(), "first");
    }

    #[test]
    fn answering_is_off_until_the_host_asks_for_it() {
        let p = TestPrints::default();
        assert!(!p.begin("dialog").1);
        assert_eq!(p.end(), None);
        p.set_enabled(true);
        assert!(p.begin("dialog").1);
    }

    #[test]
    fn features_the_host_disabled_stay_disabled() {
        assert_eq!(without_print_service(""), "EnableOopPrintDrivers");
        assert_eq!(without_print_service("A,B"), "A,B,EnableOopPrintDrivers");
        let already = "EnableOopPrintDrivers,A";
        assert_eq!(without_print_service(already), already);
    }

    #[test]
    fn letter_converts_to_device_units() {
        let device = PrintLayout::default().to_device().unwrap();
        assert_eq!(device.sheet, (2550, 3300));
        assert_eq!(device.printable, (75, 75, 2400, 3150));
        assert!(device.page_ranges.is_empty());
    }

    #[test]
    fn page_ranges_are_one_based_for_hosts_and_zero_based_for_cef() {
        let layout = PrintLayout {
            page_ranges: vec![(1, 1), (3, 5)],
            ..Default::default()
        };
        assert_eq!(layout.to_device().unwrap().page_ranges, [(0, 0), (2, 4)]);
        for bad in [(0, 1), (3, 2)] {
            let layout = PrintLayout {
                page_ranges: vec![bad],
                ..Default::default()
            };
            assert!(layout.to_device().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn impossible_sheets_are_refused() {
        let paper = |width_mm, height_mm, unprintable_mm| PrintLayout {
            paper: PrintPaper {
                width_mm,
                height_mm,
                unprintable_mm,
            },
            ..Default::default()
        };
        assert!(paper(f64::NAN, 100.0, 0.0).to_device().is_err());
        assert!(paper(f64::INFINITY, 100.0, 0.0).to_device().is_err());
        assert!(paper(-1.0, 100.0, 0.0).to_device().is_err());
        assert!(paper(0.0, 100.0, 0.0).to_device().is_err());
        assert!(paper(100.0, 100.0, 50.0).to_device().is_err());
        assert!(paper(100.0, 100.0, 0.0).to_device().is_ok());
        let dpi = PrintLayout {
            dpi: 0,
            ..Default::default()
        };
        assert!(dpi.to_device().is_err());
    }
}
