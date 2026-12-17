// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! `CefPrintHandler`: carries CEF's print questions to the host. See
//! [`crate::print`] for the sequence. CEF calls all of this on its UI thread,
//! which on Linux is the thread that pumps the message loop.

use std::sync::Arc;

use cef::*;

use crate::{
    CefSurfaceEvent, NavigationEvent, PrintId, PrintLayout, WeldError,
    print::{DeviceLayout, Prints, Stage},
    surface::WebEventQueue,
};

pub(super) type LinuxPrints = Prints<cef::PrintDialogCallback, cef::PrintJobCallback>;

fn push(events: &WebEventQueue, event: NavigationEvent) {
    events.push(CefSurfaceEvent::Navigation(event));
}

fn apply(settings: &cef::PrintSettings, layout: &PrintLayout, device: &DeviceLayout) {
    let (width, height) = device.sheet;
    let (x, y, printable_width, printable_height) = device.printable;
    settings.set_dpi(device.dpi);
    settings.set_orientation(layout.landscape.into());
    settings.set_printer_printable_area(
        Some(&cef::Size { width, height }),
        Some(&cef::Rect {
            x,
            y,
            width: printable_width,
            height: printable_height,
        }),
        // The sheet is always described in portrait.
        1,
    );
    settings.set_selection_only(layout.selection_only.into());
    let ranges: Vec<_> = device
        .page_ranges
        .iter()
        .map(|&(from, to)| cef::Range { from, to })
        .collect();
    settings.set_page_ranges(Some(&ranges));
}

cef::wrap_print_handler! {
    pub(super) struct WeldPrintHandler {
        events: Arc<WebEventQueue>,
        prints: Arc<LinuxPrints>,
    }

    impl PrintHandler {
        fn on_print_settings(
            &self,
            _browser: Option<&mut cef::Browser>,
            settings: Option<&mut cef::PrintSettings>,
            get_defaults: ::std::os::raw::c_int,
        ) {
            crate::callback_boundary(|| {
                let layout = PrintLayout::default();
                if let (Some(settings), Ok(device)) = (settings, layout.to_device())
                    && get_defaults != 0
                {
                    apply(settings, &layout, &device);
                }
            })
        }

        fn on_print_dialog(
            &self,
            _browser: Option<&mut cef::Browser>,
            has_selection: ::std::os::raw::c_int,
            callback: Option<&mut cef::PrintDialogCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                let Some(callback) = callback else { return 0 };
                let (id, held) = self.prints.begin(callback.clone());
                push(&self.events, NavigationEvent::PrintRequested {
                    id,
                    has_selection: has_selection != 0,
                });
                // 0 cancels at once. A host that never answers would otherwise
                // leave a page blocked inside window.print().
                held.into()
            })
        }

        fn on_print_job(
            &self,
            _browser: Option<&mut cef::Browser>,
            document_name: Option<&cef::CefString>,
            pdf_file_path: Option<&cef::CefString>,
            callback: Option<&mut cef::PrintJobCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                let (Some(path), Some(callback)) = (pdf_file_path, callback) else { return 0 };
                let Ok(id) = self.prints.job_ready(callback.clone()) else { return 0 };
                push(&self.events, NavigationEvent::PrintJobReady {
                    id,
                    title: document_name.map(|s| s.to_string()).unwrap_or_default(),
                    pdf: path.to_string().into(),
                });
                1
            })
        }

        fn on_print_reset(&self, _browser: Option<&mut cef::Browser>) {
            crate::callback_boundary(|| end(&self.prints, &self.events))
        }

        fn pdf_paper_size(
            &self,
            _browser: Option<&mut cef::Browser>,
            device_units_per_inch: ::std::os::raw::c_int,
        ) -> cef::Size {
            crate::callback_boundary(|| {
                let layout = PrintLayout {
                    dpi: device_units_per_inch.max(1) as u32,
                    ..Default::default()
                };
                layout
                    .to_device()
                    .map(|device| cef::Size { width: device.sheet.0, height: device.sheet.1 })
                    .unwrap_or_default()
            })
        }
    }
}

impl WeldPrintHandler {
    pub fn build(events: Arc<WebEventQueue>, prints: Arc<LinuxPrints>) -> cef::PrintHandler {
        Self::new(events, prints)
    }
}

pub(super) fn proceed(
    prints: &LinuxPrints,
    id: PrintId,
    layout: &PrintLayout,
) -> Result<(), WeldError> {
    // Everything that can fail comes first, so the host may answer again.
    let device = layout.to_device()?;
    let mut settings = cef::print_settings_create()
        .ok_or_else(|| WeldError::BrowserOp("cef_print_settings_create returned null".into()))?;
    apply(&settings, layout, &device);
    prints
        .take_dialog(id, Stage::Rendering)?
        .cont(Some(&mut settings));
    Ok(())
}

pub(super) fn cancel(prints: &LinuxPrints, id: PrintId) -> Result<(), WeldError> {
    if let Ok(job) = prints.take_job(id) {
        job.cont();
        return Ok(());
    }
    prints.take_dialog(id, Stage::Closing)?.cancel();
    Ok(())
}

pub(super) fn finish(prints: &LinuxPrints, id: PrintId) -> Result<(), WeldError> {
    prints.take_job(id)?.cont();
    Ok(())
}

/// Close the current print, releasing any callback the host never answered.
pub(super) fn end(prints: &LinuxPrints, events: &WebEventQueue) {
    let Some((id, stage)) = prints.end() else {
        return;
    };
    match stage {
        Stage::Dialog(dialog) => dialog.cancel(),
        Stage::Job(job) => job.cont(),
        Stage::Rendering | Stage::Closing => {},
    }
    push(events, NavigationEvent::PrintEnded { id });
}
