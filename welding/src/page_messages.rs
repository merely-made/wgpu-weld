// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Page-to-host messages: `window.ipc.postMessage("text")`.
//!
//! The renderer installs the function and the browser process turns each call
//! into [`CefSurfaceEvent::WebMessage`](crate::CefSurfaceEvent::WebMessage).
//! Both ends apply the same policy. The renderer's check decides what a page
//! sees; the browser's check is the one that holds if a renderer is
//! compromised, and the URL it reports comes from CEF's own frame state, never
//! from the message.

/// Process message carrying one page message, renderer to browser.
const WEB_MESSAGE: &str = "weld.message";
/// `extra_info` key telling every renderer of a browser to install `window.ipc`.
const ENABLED_KEY: &str = "weld.page_messages";

const NOT_A_STRING: &str = "window.ipc.postMessage takes one string";
const DETACHED: &str = "window.ipc.postMessage: this document is no longer loaded";

#[cfg(feature = "cef-runtime")]
pub(crate) use cef_backed::{BrowserSet, extra_info, receive};

#[cfg(feature = "cef-runtime")]
mod cef_backed {
    use super::{DETACHED, ENABLED_KEY, NOT_A_STRING, WEB_MESSAGE};
    use crate::surface::CefSurfaceEvent;
    use cef::*;
    use std::{
        collections::HashSet,
        sync::{Arc, Mutex},
    };

    /// Creation-time data CEF hands to each renderer that hosts the browser,
    /// including ones it starts later for a cross-site navigation.
    pub(crate) fn extra_info(enabled: bool) -> Option<cef::DictionaryValue> {
        if !enabled {
            return None;
        }
        let info = cef::dictionary_value_create()?;
        info.set_bool(Some(&ENABLED_KEY.into()), 1);
        Some(info)
    }

    /// Browser side. `None` means the message is not ours; `Some(None)` means
    /// it was ours and refused.
    pub(crate) fn receive(
        enabled: bool,
        frame: Option<&mut cef::Frame>,
        message: &cef::ProcessMessage,
    ) -> Option<Option<CefSurfaceEvent>> {
        if cef::CefString::from(&message.name()).to_string() != WEB_MESSAGE {
            return None;
        }
        let Some(frame) = frame.filter(|frame| enabled && frame.is_main() != 0) else {
            log::warn!("weld: refused a page message the surface does not accept");
            return Some(None);
        };
        Some(
            message
                .argument_list()
                .map(|args| CefSurfaceEvent::WebMessage {
                    message: cef::CefString::from(&args.string(0)).to_string(),
                    url: cef::CefString::from(&frame.url()).to_string(),
                }),
        )
    }

    /// Browsers in this renderer process whose pages may post messages.
    #[derive(Clone, Default)]
    pub(crate) struct BrowserSet(Arc<Mutex<HashSet<i32>>>);

    impl BrowserSet {
        pub(crate) fn created(
            &self,
            browser: Option<&mut cef::Browser>,
            info: Option<&mut cef::DictionaryValue>,
        ) {
            if let (Some(browser), Some(info)) = (browser, info)
                && info.bool(Some(&ENABLED_KEY.into())) != 0
            {
                crate::callback_lock(&self.0).insert(browser.identifier());
            }
        }

        pub(crate) fn destroyed(&self, browser: Option<&mut cef::Browser>) {
            if let Some(browser) = browser {
                crate::callback_lock(&self.0).remove(&browser.identifier());
            }
        }

        /// Define `window.ipc` in a new main-frame context. CEF has already
        /// entered the context, and no page script has run in it yet.
        pub(crate) fn install(
            &self,
            browser: Option<&mut cef::Browser>,
            frame: Option<&mut cef::Frame>,
            context: Option<&mut cef::V8Context>,
        ) {
            let (Some(browser), Some(frame), Some(context)) = (browser, frame, context) else {
                return;
            };
            if frame.is_main() == 0
                || !crate::callback_lock(&self.0).contains(&browser.identifier())
            {
                return;
            }
            let name: cef::CefString = "postMessage".into();
            let mut handler = PostMessageHandler::new();
            let (Some(global), Some(mut ipc), Some(mut post)) = (
                context.global(),
                cef::v8_value_create_object(None, None),
                cef::v8_value_create_function(Some(&name), Some(&mut handler)),
            ) else {
                log::error!("weld: could not create window.ipc");
                return;
            };
            // As fixed as wry's frozen object: a page script cannot swap in
            // its own postMessage and read what other scripts send.
            use cef::sys::cef_v8_propertyattribute_t as Attribute;
            let fixed = Attribute::V8_PROPERTY_ATTRIBUTE_READONLY
                | Attribute::V8_PROPERTY_ATTRIBUTE_DONTDELETE;
            let defined = ipc.set_value_bykey(Some(&name), Some(&mut post), fixed.into()) != 0
                && global.set_value_bykey(Some(&"ipc".into()), Some(&mut ipc), fixed.into()) != 0;
            if !defined {
                log::error!("weld: could not define window.ipc");
            }
        }
    }

    fn post(arguments: Option<&[Option<cef::V8Value>]>) -> Result<(), &'static str> {
        let text = match arguments {
            Some([Some(value), ..]) if value.is_string() != 0 => value.string_value(),
            _ => return Err(NOT_A_STRING),
        };
        // The function's own context, so a same-origin iframe calling
        // `parent.ipc.postMessage` still sends from the main frame.
        let frame = cef::v8_context_get_current_context()
            .and_then(|context| context.frame())
            .filter(|frame| frame.is_valid() != 0)
            .ok_or(DETACHED)?;
        let mut message = cef::process_message_create(Some(&WEB_MESSAGE.into())).ok_or(DETACHED)?;
        let args = message.argument_list().ok_or(DETACHED)?;
        args.set_string(0, Some(&cef::CefString::from(&text)));
        frame.send_process_message(cef::ProcessId::BROWSER, Some(&mut message));
        Ok(())
    }

    cef::wrap_v8_handler! {
        struct PostMessageHandler;

        impl V8Handler {
            fn execute(
                &self,
                _name: Option<&cef::CefString>,
                _object: Option<&mut cef::V8Value>,
                arguments: Option<&[Option<cef::V8Value>]>,
                _retval: Option<&mut Option<cef::V8Value>>,
                exception: Option<&mut cef::CefString>,
            ) -> ::std::os::raw::c_int {
                crate::callback_boundary(|| {
                    if let (Err(reason), Some(exception)) = (post(arguments), exception) {
                        // Assigning would drop CEF's out-pointer and lose the text.
                        exception.try_set(reason);
                    }
                    1
                })
            }
        }
    }
}
