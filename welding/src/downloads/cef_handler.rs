// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! One CEF download handler for all three windowless producers.

use std::sync::Arc;
use std::time::Instant;

use cef::*;

use super::{DownloadOp, Downloads, Outcome, Update};
use crate::surface::WebEventQueue;

cef::wrap_download_handler! {
    pub(crate) struct WeldDownloadHandler {
        events: Arc<WebEventQueue>,
        downloads: Arc<Downloads>,
    }

    impl DownloadHandler {
        fn can_download(
            &self,
            _browser: Option<&mut cef::Browser>,
            _url: Option<&cef::CefString>,
            _request_method: Option<&cef::CefString>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| self.downloads.is_enabled() as _)
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut cef::Browser>,
            download_item: Option<&mut cef::DownloadItem>,
            suggested_name: Option<&cef::CefString>,
            callback: Option<&mut cef::BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary_or(1, || {
                let (Some(item), Some(callback)) = (download_item, callback) else {
                    return 0;
                };
                if item.is_valid() == 0 {
                    return 0;
                }
                let Some(destination) = self.downloads.accept(
                    &self.events,
                    item.id(),
                    cef::CefString::from(&item.url()).to_string(),
                    suggested_name.map(ToString::to_string).unwrap_or_default(),
                    item.total_bytes(),
                ) else {
                    return 0;
                };
                // Publish the start before continuing: CEF may re-enter us.
                let path: cef::CefString = destination.to_string_lossy().as_ref().into();
                callback.cont(Some(&path), 0);
                1
            })
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut cef::Browser>,
            download_item: Option<&mut cef::DownloadItem>,
            callback: Option<&mut cef::DownloadItemCallback>,
        ) {
            crate::callback_boundary(|| {
                let Some(item) = download_item else { return };
                if item.is_valid() == 0 {
                    return;
                }
                let id = item.id();
                let outcome = Outcome::from_cef(
                    item.is_canceled() != 0,
                    (item.is_interrupted() != 0).then(|| *item.interrupt_reason().as_ref() as i32),
                    item.is_complete() != 0,
                );
                let update = Update {
                    id,
                    received: item.received_bytes(),
                    total: item.total_bytes(),
                    terminal: outcome.map(|end| {
                        let path = cef::CefString::from(&item.full_path()).to_string();
                        (end, path.into())
                    }),
                };
                self.downloads.update(&self.events, update, Instant::now());

                // All item reads and bookkeeping precede foreign calls. A
                // terminal update already retired any pending operation.
                if let Some(callback) = callback
                    && let Some(op) = self.downloads.take_pending(id)
                {
                    match op {
                        DownloadOp::Cancel => callback.cancel(),
                        DownloadOp::Pause => callback.pause(),
                        DownloadOp::Resume => callback.resume(),
                    }
                }
            })
        }
    }
}

impl WeldDownloadHandler {
    pub(crate) fn build(
        events: Arc<WebEventQueue>,
        downloads: Arc<Downloads>,
    ) -> cef::DownloadHandler {
        Self::new(events, downloads)
    }
}
