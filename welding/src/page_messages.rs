const WEB_MESSAGE: &str = "weld.message";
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

    pub(crate) fn extra_info(enabled: bool) -> Option<cef::DictionaryValue> {
        if !enabled {
            return None;
        }
        let info = cef::dictionary_value_create()?;
        info.set_bool(Some(&ENABLED_KEY.into()), 1);
        Some(info)
    }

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
                        exception.try_set(reason);
                    }
                    1
                })
            }
        }
    }
}
