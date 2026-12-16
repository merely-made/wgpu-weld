// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! The CEF side of a route: one factory per route, one resource per request.

use std::sync::Arc;

use cef::*;

use super::{
    Exchange, Opened, UrlSchemeBodyPart, UrlSchemeHandler, UrlSchemeRequest, UrlSchemeResponder,
    Wake,
};

cef::wrap_scheme_handler_factory! {
    pub(crate) struct WeldUrlSchemeFactory {
        handler: UrlSchemeHandler,
    }

    impl SchemeHandlerFactory {
        fn create(
            &self,
            _browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            _scheme_name: Option<&cef::CefString>,
            _request: Option<&mut cef::Request>,
        ) -> Option<cef::ResourceHandler> {
            crate::callback_boundary(|| {
                Some(WeldUrlSchemeResource::new(
                    self.handler.clone(),
                    Arc::new(Exchange::default()),
                ))
            })
        }
    }
}

impl WeldUrlSchemeFactory {
    pub(crate) fn build(handler: UrlSchemeHandler) -> cef::SchemeHandlerFactory {
        Self::new(handler)
    }
}

cef::wrap_resource_handler! {
    struct WeldUrlSchemeResource {
        handler: UrlSchemeHandler,
        exchange: Arc<Exchange>,
    }

    impl ResourceHandler {
        // Returning 0 with `handle_request` set cancels the request.
        fn open(
            &self,
            request: Option<&mut cef::Request>,
            handle_request: Option<&mut ::std::os::raw::c_int>,
            callback: Option<&mut cef::Callback>,
        ) -> ::std::os::raw::c_int {
            let Some(handle_request) = handle_request else { return 0 };
            *handle_request = 1;
            crate::callback_boundary(|| {
                let Some(request) = request else { return 0 };
                let request = read_request(request);
                self.exchange.begin(&request);
                let responder = UrlSchemeResponder { exchange: self.exchange.clone() };
                self.handler.call(request, responder);
                let opened = self.exchange.open(|| {
                    let callback = callback.map(|callback| callback.clone())?;
                    Some(Box::new(move |answered| {
                        if answered { callback.cont() } else { callback.cancel() }
                    }) as Wake)
                });
                match opened {
                    Opened::Answered => 1,
                    Opened::Refused => 0,
                    Opened::Deferred => {
                        *handle_request = 0;
                        1
                    }
                }
            })
        }

        fn response_headers(
            &self,
            response: Option<&mut cef::Response>,
            response_length: Option<&mut i64>,
            _redirect_url: Option<&mut cef::CefString>,
        ) {
            crate::callback_boundary(|| {
                let Some(response) = response else { return };
                self.exchange.with_response(|reply| {
                    let (mime, charset) = reply.mime_and_charset();
                    response.set_status(reply.status.into());
                    response.set_mime_type(Some(&mime.into()));
                    if !charset.is_empty() {
                        response.set_charset(Some(&charset.into()));
                    }
                    let mut headers = cef::CefStringMultimap::new();
                    for (name, value) in reply.safe_headers() {
                        headers.append(name, &value);
                    }
                    response.set_header_map(Some(&mut headers));
                    if let Some(length) = response_length {
                        *length = reply.body.len() as i64;
                    }
                });
            })
        }

        // CEF skips to the start of a requested range. The body has already
        // been narrowed to it, so there is nothing left to pass over.
        fn skip(
            &self,
            bytes_to_skip: i64,
            bytes_skipped: Option<&mut i64>,
            _callback: Option<&mut cef::ResourceSkipCallback>,
        ) -> ::std::os::raw::c_int {
            if let Some(skipped) = bytes_skipped {
                *skipped = bytes_to_skip;
            }
            1
        }

        fn read(
            &self,
            data_out: *mut u8,
            bytes_to_read: ::std::os::raw::c_int,
            bytes_read: Option<&mut ::std::os::raw::c_int>,
            _callback: Option<&mut cef::ResourceReadCallback>,
        ) -> ::std::os::raw::c_int {
            crate::callback_boundary(|| {
                let Some(bytes_read) = bytes_read else { return 0 };
                *bytes_read = 0;
                let Ok(capacity) = usize::try_from(bytes_to_read) else { return 0 };
                if data_out.is_null() || capacity == 0 {
                    return 0;
                }
                // SAFETY: CEF passes a writable buffer of `bytes_to_read`
                // bytes that stays valid until this call returns. It is zeroed
                // first so the slice never covers uninitialised memory.
                let out = unsafe {
                    data_out.write_bytes(0, capacity);
                    std::slice::from_raw_parts_mut(data_out, capacity)
                };
                let count = self.exchange.read(out);
                // At most `capacity`, which came from a c_int.
                *bytes_read = count as _;
                i32::from(count > 0)
            })
        }

        fn cancel(&self) {
            crate::callback_boundary(|| self.exchange.cancel())
        }
    }
}

fn read_request(request: &cef::Request) -> UrlSchemeRequest {
    let mut map = cef::CefStringMultimap::new();
    request.header_map(Some(&mut map));
    let mut headers: Vec<_> = map
        .into_iter()
        .flat_map(|(name, values)| values.into_iter().map(move |value| (name.clone(), value)))
        .collect();
    // Chromium keeps the referrer out of the header map.
    let referrer = cef::CefString::from(&request.referrer_url()).to_string();
    if !referrer.is_empty() {
        headers.push(("Referer".into(), referrer));
    }
    UrlSchemeRequest {
        url: cef::CefString::from(&request.url()).to_string(),
        method: cef::CefString::from(&request.method()).to_string(),
        headers,
        body: request
            .post_data()
            .map(|data| read_body(&data))
            .unwrap_or_default(),
    }
}

fn read_body(data: &cef::PostData) -> Vec<UrlSchemeBodyPart> {
    let mut elements = vec![None; data.element_count()];
    data.elements(Some(&mut elements));
    elements
        .into_iter()
        .flatten()
        .filter_map(|element| {
            let kind = element.get_type();
            if kind == cef::PostdataelementType::BYTES {
                let mut bytes = vec![0; element.bytes_count()];
                let count = element.bytes(bytes.len(), bytes.as_mut_ptr());
                bytes.truncate(count);
                Some(UrlSchemeBodyPart::Bytes(bytes))
            } else if kind == cef::PostdataelementType::FILE {
                let path = cef::CefString::from(&element.file()).to_string();
                Some(UrlSchemeBodyPart::File(path.into()))
            } else {
                None
            }
        })
        .collect()
}
