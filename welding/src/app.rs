// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! welding's `CefApp`: the renderer-side half of the runtime.
//!
//! CEF splits work across processes, and a `CefApp` is the only hook that
//! exists in *both*. Without one, a host is confined to what the browser
//! process can answer on its own, which is why script results were previously
//! impossible rather than merely unwired: JavaScript evaluates in the renderer,
//! and nothing was listening there.
//!
//! The app is constructed identically in the browser process (passed to
//! `cef_initialize`) and in every subprocess (passed to `cef_execute_process`),
//! because CEF hands the same object to both roles and takes the handlers each
//! one needs.

use std::sync::{Arc, Mutex};

use crate::{
    error::WeldError,
    surface::{CefSurfaceEvent, WebEventQueue, WebRequestId},
};

/// Accepted script requests that have not settled yet.
#[derive(Debug)]
pub(crate) struct PendingScripts {
    ids: Mutex<Vec<WebRequestId>>,
    events: Arc<WebEventQueue>,
}

impl PendingScripts {
    pub(crate) fn new(events: Arc<WebEventQueue>) -> Self {
        Self {
            ids: Mutex::new(Vec::new()),
            events,
        }
    }

    pub(crate) fn begin(&self, id: WebRequestId) -> Result<(), WeldError> {
        let mut ids = crate::callback_lock(&self.ids);
        if ids.contains(&id) {
            return Err(WeldError::BrowserOp(
                "that script request id is already in flight".into(),
            ));
        }
        ids.push(id);
        Ok(())
    }

    /// Retract a request when a platform reports synchronous send refusal.
    /// Windows' cef-rs binding exposes this send as unit, while Linux and
    /// macOS preserve CEF's integer acceptance result.
    #[allow(dead_code)]
    pub(crate) fn abort(&self, id: WebRequestId) {
        let mut ids = crate::callback_lock(&self.ids);
        if let Some(index) = ids.iter().position(|pending| *pending == id) {
            ids.remove(index);
        }
    }

    pub(crate) fn complete(&self, id: WebRequestId, result: Result<String, String>) {
        let accepted = {
            let mut ids = crate::callback_lock(&self.ids);
            ids.iter()
                .position(|pending| *pending == id)
                .map(|index| ids.remove(index))
                .is_some()
        };
        if accepted {
            self.events
                .push(CefSurfaceEvent::ScriptCompleted { id, result });
        }
    }

    pub(crate) fn fail_all(&self, reason: &str) {
        let ids = std::mem::take(&mut *crate::callback_lock(&self.ids));
        for id in ids {
            self.events.push(CefSurfaceEvent::ScriptCompleted {
                id,
                result: Err(reason.to_owned()),
            });
        }
    }
}

/// Message names on the browser/renderer channel.
pub(crate) const EVAL_REQUEST: &str = "weld.eval";
pub(crate) const EVAL_RESULT: &str = "weld.eval.result";

/// Wrap the caller's script so the renderer always returns a JSON string.
///
/// The indirection through a function keeps a bare expression working (`2+2`)
/// alongside statements, and `JSON.stringify(undefined)` is itself `undefined`
/// rather than a string, so that case is normalised to JSON `null`.
pub(crate) fn wrap_script(script: &str) -> String {
    format!(
        "(function() {{ var __weld = (function() {{ return ({script}); }})(); \
         return __weld === undefined ? \"null\" : JSON.stringify(__weld); }})()"
    )
}

#[cfg(feature = "cef-runtime")]
mod cef_backed {
    use super::{EVAL_REQUEST, EVAL_RESULT};
    use cef::*;
    use std::sync::Arc;

    cef::wrap_render_process_handler! {
        pub(crate) struct WeldRenderProcessHandler {
            messaging: crate::page_messages::BrowserSet,
        }

        impl RenderProcessHandler {
            fn on_browser_created(
                &self,
                browser: Option<&mut cef::Browser>,
                extra_info: Option<&mut cef::DictionaryValue>,
            ) {
                crate::callback_boundary(|| self.messaging.created(browser, extra_info))
            }

            fn on_browser_destroyed(&self, browser: Option<&mut cef::Browser>) {
                crate::callback_boundary(|| self.messaging.destroyed(browser))
            }

            fn on_context_created(
                &self,
                browser: Option<&mut cef::Browser>,
                frame: Option<&mut cef::Frame>,
                context: Option<&mut cef::V8Context>,
            ) {
                crate::callback_boundary(|| self.messaging.install(browser, frame, context))
            }

            fn on_process_message_received(
                &self,
                _browser: Option<&mut cef::Browser>,
                frame: Option<&mut cef::Frame>,
                _source_process: cef::ProcessId,
                message: Option<&mut cef::ProcessMessage>,
            ) -> ::std::os::raw::c_int {
                crate::callback_boundary(|| {
                    let (Some(frame), Some(message)) = (frame, message) else {
                        return 0;
                    };
                    if cef::CefString::from(&message.name()).to_string() != EVAL_REQUEST {
                        return 0;
                    }
                    let Some(args) = message.argument_list() else {
                        return 0;
                    };
                    let id = cef::CefString::from(&args.string(0)).to_string();
                    let script = cef::CefString::from(&args.string(1)).to_string();

                    // Evaluation has to happen inside the frame's V8 context, and
                    // that context only exists here, in the renderer process.
                    let (ok, payload) = match frame.v8_context() {
                        Some(ctx) => {
                            let code: cef::CefString = super::wrap_script(&script).as_str().into();
                            let url: cef::CefString = "weld://eval".into();
                            let mut retval: Option<cef::V8Value> = None;
                            let mut exception: Option<cef::V8Exception> = None;
                            let ran = ctx.eval(
                                Some(&code),
                                Some(&url),
                                0,
                                Some(&mut retval),
                                Some(&mut exception),
                            );
                            if ran != 0 {
                                let value = retval
                                    .as_ref()
                                    .filter(|v| v.is_string() != 0)
                                    .map(|v| cef::CefString::from(&v.string_value()).to_string())
                                    .unwrap_or_else(|| "null".to_owned());
                                (1, value)
                            } else {
                                let message = exception
                                    .as_ref()
                                    .map(|e| cef::CefString::from(&e.message()).to_string())
                                    .unwrap_or_else(|| "script evaluation failed".to_owned());
                                (0, message)
                            }
                        }
                        None => (0, "frame has no V8 context".to_owned()),
                    };

                    let name: cef::CefString = EVAL_RESULT.into();
                    if let Some(mut reply) = cef::process_message_create(Some(&name)) {
                        if let Some(list) = reply.argument_list() {
                            let id: cef::CefString = id.as_str().into();
                            list.set_string(0, Some(&id));
                            list.set_int(1, ok);
                            let payload: cef::CefString = payload.as_str().into();
                            list.set_string(2, Some(&payload));
                        }
                        frame.send_process_message(cef::ProcessId::BROWSER, Some(&mut reply));
                    }
                    1
                })
            }
        }
    }

    cef::wrap_browser_process_handler! {
        struct WeldBrowserProcessHandler {
            url_schemes: Arc<Vec<crate::UrlScheme>>,
        }

        impl BrowserProcessHandler {
            // Reaches the zygote too, before Linux renderers are forked from it.
            fn on_before_child_process_launch(&self, command_line: Option<&mut cef::CommandLine>) {
                crate::callback_boundary(|| {
                    if let Some(cmd) = command_line && !self.url_schemes.is_empty() {
                        let value = crate::url_scheme::to_switch(&self.url_schemes);
                        cmd.append_switch_with_value(
                            Some(&crate::url_scheme::SCHEMES_SWITCH.into()),
                            Some(&value.as_str().into()),
                        );
                    }
                })
            }
        }
    }

    cef::wrap_app! {
        pub(crate) struct WeldApp {
            switches: Arc<Vec<(String, Option<String>)>>,
            url_schemes: Arc<Vec<crate::UrlScheme>>,
            browser_process_handler: cef::BrowserProcessHandler,
            render_process_handler: cef::RenderProcessHandler,
        }

        impl App {
            fn on_register_custom_schemes(&self, registrar: Option<&mut cef::SchemeRegistrar>) {
                crate::callback_boundary(|| {
                    let Some(registrar) = registrar else { return };
                    for scheme in self.url_schemes.iter() {
                        let name: cef::CefString = scheme.name.as_str().into();
                        if registrar.add_custom_scheme(Some(&name), scheme.options()) == 0 {
                            log::error!("weld: CEF refused URL scheme {:?}", scheme.name);
                        }
                    }
                })
            }

            fn browser_process_handler(&self) -> Option<cef::BrowserProcessHandler> {
                crate::callback_boundary(|| Some(self.browser_process_handler.clone()))
            }

            fn render_process_handler(&self) -> Option<cef::RenderProcessHandler> {
                crate::callback_boundary(|| Some(self.render_process_handler.clone()))
            }

            fn on_before_command_line_processing(
                &self,
                process_type: Option<&cef::CefString>,
                command_line: Option<&mut cef::CommandLine>,
            ) {
                crate::callback_boundary(|| {
                    use cef::ImplCommandLine;
                    let Some(cmd) = command_line else {
                        return;
                    };
                    for (name, value) in self.switches.iter() {
                        let name: cef::CefString = name.as_str().into();
                        match value {
                            Some(value) => {
                                let value: cef::CefString = value.as_str().into();
                                cmd.append_switch_with_value(Some(&name), Some(&value));
                            }
                            None => cmd.append_switch(Some(&name)),
                        }
                    }
                    // Subprocesses are told their features by the browser.
                    let browser = process_type.is_none_or(|t| t.to_string().is_empty());
                    if cfg!(target_os = "linux") && browser {
                        let name: cef::CefString = "disable-features".into();
                        let features = cef::CefString::from(&cmd.switch_value(Some(&name)));
                        let features = crate::print::without_print_service(&features.to_string());
                        let features: cef::CefString = features.as_str().into();
                        cmd.append_switch_with_value(Some(&name), Some(&features));
                    }
                })
            }
        }
    }

    impl WeldApp {
        pub(crate) fn for_browser(config: &crate::CefRuntimeConfig) -> cef::App {
            Self::build(
                config.command_line_switches.clone(),
                config.url_schemes.clone(),
            )
        }

        /// The subprocess has no config, only the command line the browser
        /// process gave it.
        pub(crate) fn for_subprocess() -> cef::App {
            let args = std::env::args_os().map(|arg| arg.to_string_lossy().into_owned());
            Self::build(Vec::new(), crate::url_scheme::from_args(args))
        }

        fn build(
            switches: Vec<(String, Option<String>)>,
            url_schemes: Vec<crate::UrlScheme>,
        ) -> cef::App {
            let url_schemes = Arc::new(url_schemes);
            Self::new(
                Arc::new(switches),
                url_schemes.clone(),
                WeldBrowserProcessHandler::new(url_schemes),
                WeldRenderProcessHandler::new(Default::default()),
            )
        }
    }
}

#[cfg(feature = "cef-runtime")]
pub(crate) use cef_backed::WeldApp;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_expression_survives_wrapping() {
        assert!(wrap_script("2+2").contains("return (2+2)"));
    }

    #[test]
    fn undefined_is_normalised_to_json_null() {
        // JSON.stringify(undefined) is undefined, not a string, so without this
        // the renderer would have nothing to send back.
        assert!(wrap_script("whatever").contains("__weld === undefined"));
    }

    #[test]
    fn accepted_scripts_settle_once_and_duplicate_ids_are_refused() {
        let events = Arc::new(WebEventQueue::default());
        let scripts = PendingScripts::new(events.clone());
        let id = WebRequestId::new(u64::MAX);
        scripts.begin(id).unwrap();
        assert!(scripts.begin(id).is_err());
        scripts.complete(id, Ok("4".into()));
        scripts.complete(id, Ok("duplicate".into()));
        assert!(matches!(
            events.poll(),
            Some(CefSurfaceEvent::ScriptCompleted { id: seen, result: Ok(value) })
                if seen == id && value == "4"
        ));
        assert!(events.poll().is_none());
    }

    #[test]
    fn renderer_loss_fails_pending_scripts_in_acceptance_order() {
        let events = Arc::new(WebEventQueue::default());
        let scripts = PendingScripts::new(events.clone());
        scripts.begin(WebRequestId::new(8)).unwrap();
        scripts.begin(WebRequestId::new(3)).unwrap();
        scripts.fail_all("renderer exited");
        for expected in [8, 3] {
            assert!(matches!(
                events.poll(),
                Some(CefSurfaceEvent::ScriptCompleted { id, result: Err(reason) })
                    if id.get() == expected && reason == "renderer exited"
            ));
        }
        assert!(events.poll().is_none());
    }

    #[test]
    fn synchronous_send_refusal_emits_no_completion() {
        let events = Arc::new(WebEventQueue::default());
        let scripts = PendingScripts::new(events.clone());
        let id = WebRequestId::new(21);
        scripts.begin(id).unwrap();
        scripts.abort(id);
        scripts.fail_all("renderer exited");
        assert!(events.poll().is_none());
        scripts.begin(id).unwrap();
    }
}
