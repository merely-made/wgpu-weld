// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Custom URL schemes: the host serves `app://...` (or a virtual `https` host)
//! from its own code.
//!
//! Two halves, because CEF splits them. A scheme's *name and rules* are
//! process-global and must be identical in every CEF process, so they are
//! declared once on [`CefRuntimeConfig::url_schemes`]; welding forwards them to
//! the subprocesses, which need no extra setup. The *handler* belongs to one
//! surface's request context, so it is a [`CefSurfaceConfig::url_scheme_routes`]
//! entry and two surfaces can serve the same scheme differently.
//!
//! CEF calls a handler on a worker thread, never on its UI thread, so a handler
//! may block or keep its [`UrlSchemeResponder`] and answer later from any
//! thread. That is why this is a callback rather than a polled event.
//!
//! [`CefRuntimeConfig::url_schemes`]: crate::CefRuntimeConfig::url_schemes
//! [`CefSurfaceConfig::url_scheme_routes`]: crate::CefSurfaceConfig::url_scheme_routes

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::error::WeldError;

mod range;

#[cfg(feature = "cef-runtime")]
mod cef_handler;
#[cfg(feature = "cef-runtime")]
pub(crate) use cef_handler::WeldUrlSchemeFactory;

/// Carries the declared schemes to CEF subprocesses.
pub(crate) const SCHEMES_SWITCH: &str = "weld-url-schemes";

/// Schemes Chromium already defines. Declaring one is refused.
const BUILT_IN: &[&str] = &[
    "about",
    "blob",
    "chrome",
    "chrome-extension",
    "chrome-untrusted",
    "data",
    "devtools",
    "file",
    "filesystem",
    "ftp",
    "http",
    "https",
    "javascript",
    "view-source",
    "ws",
    "wss",
];

/// Declares one custom scheme and how Chromium should treat it.
///
/// [`Self::new`] gives the rules most app schemes want: `app://host/path` URLs
/// with a real origin, treated as secure, usable from `fetch` and subject to
/// CORS and CSP. The fields that loosen or tighten that are off.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UrlScheme {
    /// Lowercase scheme name, without `://`.
    pub name: String,
    /// URLs parse as `scheme://host/path` and have a `scheme://host` origin.
    pub standard: bool,
    /// A secure context, like `https`.
    pub secure: bool,
    /// May be the target of CORS requests.
    pub cors_enabled: bool,
    /// Usable with the Fetch API.
    pub fetch_enabled: bool,
    /// The same restrictions as `file:`; ordinary pages cannot link to it.
    pub local: bool,
    /// Only content of the same scheme may link to or embed it.
    pub display_isolated: bool,
    /// Bypasses Content-Security-Policy checks. Leave off unless every page
    /// that can load the scheme is trusted.
    pub csp_bypassing: bool,
}

impl UrlScheme {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            standard: true,
            secure: true,
            cors_enabled: true,
            fetch_enabled: true,
            local: false,
            display_isolated: false,
            csp_bypassing: false,
        }
    }

    /// `cef_scheme_options_t`, read off `include/internal/cef_types.h`.
    pub(crate) fn options(&self) -> i32 {
        [
            self.standard,
            self.local,
            self.display_isolated,
            self.secure,
            self.cors_enabled,
            self.csp_bypassing,
            self.fetch_enabled,
        ]
        .iter()
        .enumerate()
        .map(|(bit, on)| i32::from(*on) << bit)
        .sum()
    }

    fn from_options(name: &str, options: i32) -> Self {
        let on = |bit: i32| options & (1 << bit) != 0;
        Self {
            name: name.to_owned(),
            standard: on(0),
            local: on(1),
            display_isolated: on(2),
            secure: on(3),
            cors_enabled: on(4),
            csp_bypassing: on(5),
            fetch_enabled: on(6),
        }
    }
}

/// RFC 3986 scheme syntax, lowercase only: Chromium canonicalises schemes to
/// lowercase, so an uppercase declaration would never match a request.
fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'.'))
}

/// Check a runtime's declarations before CEF, which only reports a bare false.
pub(crate) fn validate(schemes: &[UrlScheme]) -> Result<(), WeldError> {
    for (index, scheme) in schemes.iter().enumerate() {
        let name = scheme.name.as_str();
        let problem = if !valid_name(name) {
            "is not a lowercase URL scheme name"
        } else if BUILT_IN.contains(&name) {
            "is built into Chromium"
        } else if schemes[..index].iter().any(|s| s.name == name) {
            "is declared twice"
        } else {
            continue;
        };
        return Err(WeldError::UrlScheme(format!("{name:?} {problem}")));
    }
    Ok(())
}

/// `app:89,other:8`. Names cannot contain the separators, see [`valid_name`].
pub(crate) fn to_switch(schemes: &[UrlScheme]) -> String {
    let entries: Vec<_> = schemes
        .iter()
        .map(|s| format!("{}:{}", s.name, s.options()))
        .collect();
    entries.join(",")
}

/// Read the declarations back out of a subprocess's own command line.
pub(crate) fn from_args(args: impl Iterator<Item = String>) -> Vec<UrlScheme> {
    let prefix = format!("--{SCHEMES_SWITCH}=");
    args.filter_map(|arg| arg.strip_prefix(&prefix).map(str::to_owned))
        .flat_map(|value| value.split(',').map(str::to_owned).collect::<Vec<_>>())
        .filter_map(|entry| {
            let (name, options) = entry.split_once(':')?;
            Some(UrlScheme::from_options(name, options.parse().ok()?))
        })
        .collect()
}

/// Sends one surface's requests for a scheme to a handler.
#[derive(Clone, Debug)]
pub struct UrlSchemeRoute {
    /// A scheme declared in [`CefRuntimeConfig::url_schemes`], or `http` /
    /// `https`, which must name a `host`.
    ///
    /// [`CefRuntimeConfig::url_schemes`]: crate::CefRuntimeConfig::url_schemes
    pub scheme: String,
    /// Serve only this host; `None` serves every host under the scheme.
    pub host: Option<String>,
    pub handler: UrlSchemeHandler,
}

impl UrlSchemeRoute {
    /// Serve a whole custom scheme.
    pub fn new(scheme: impl Into<String>, handler: UrlSchemeHandler) -> Self {
        Self {
            scheme: scheme.into(),
            host: None,
            handler,
        }
    }

    /// Serve `https://{host}/...` without touching the network.
    pub fn virtual_host(host: impl Into<String>, handler: UrlSchemeHandler) -> Self {
        Self {
            scheme: "https".into(),
            host: Some(host.into()),
            handler,
        }
    }

    pub(crate) fn validate(&self, declared: &[UrlScheme]) -> Result<(), WeldError> {
        let scheme = self.scheme.as_str();
        let problem = if self.host.as_deref() == Some("") {
            "has an empty host"
        } else if matches!(scheme, "http" | "https") {
            if self.host.is_some() {
                return Ok(());
            }
            "needs a host, or it would replace the whole web"
        } else if declared.iter().any(|s| s.name == scheme) {
            return Ok(());
        } else {
            "is not declared in CefRuntimeConfig::url_schemes"
        };
        Err(WeldError::UrlScheme(format!("route {scheme:?} {problem}")))
    }
}

type HandlerFn = dyn Fn(UrlSchemeRequest, UrlSchemeResponder) + Send + Sync;

/// Host code that answers requests for a route.
///
/// Called on a CEF worker thread, possibly several at once. A handler that
/// panics or drops its responder fails that one request.
#[derive(Clone)]
pub struct UrlSchemeHandler(Arc<HandlerFn>);

impl UrlSchemeHandler {
    /// Answer through the responder, now or later, from any thread.
    pub fn new(
        handler: impl Fn(UrlSchemeRequest, UrlSchemeResponder) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(handler))
    }

    /// Answer by returning the response.
    pub fn from_fn(
        handler: impl Fn(&UrlSchemeRequest) -> UrlSchemeResponse + Send + Sync + 'static,
    ) -> Self {
        Self::new(move |request, responder| responder.respond(handler(&request)))
    }

    pub(crate) fn call(&self, request: UrlSchemeRequest, responder: UrlSchemeResponder) {
        (self.0)(request, responder);
    }
}

impl std::fmt::Debug for UrlSchemeHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UrlSchemeHandler(..)")
    }
}

/// One request for a routed URL.
///
/// Any page the surface loads can request a custom scheme unless it is
/// `display_isolated`. CORS stops a foreign page from *reading* the reply, not
/// from sending the request, so check the `Origin` header before acting on one.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct UrlSchemeRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<UrlSchemeBodyPart>,
}

impl UrlSchemeRequest {
    /// The first header called `name`, ignoring case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// A piece of a request body, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UrlSchemeBodyPart {
    Bytes(Vec<u8>),
    /// A file the page is uploading, which Chromium names rather than reads.
    File(PathBuf),
}

/// The reply to a [`UrlSchemeRequest`].
///
/// A `200` to a request with a single byte `Range` is narrowed to a `206`, so
/// media can seek when a handler only ever returns whole bodies. A handler that
/// answers ranges itself returns its own `206`, which is passed through.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct UrlSchemeResponse {
    pub status: u16,
    /// The content type, with an optional `; charset=`.
    pub mime_type: String,
    /// Extra headers. `Content-Type` and `Content-Length` are set from
    /// `mime_type` and `body`.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl UrlSchemeResponse {
    /// A `200` with this body.
    pub fn new(mime_type: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            mime_type: mime_type.into(),
            headers: Vec::new(),
            body: body.into(),
        }
    }

    /// An empty reply with this status.
    pub fn status(status: u16) -> Self {
        Self::new("text/plain", Vec::new()).with_status(status)
    }

    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// `text/html; charset=utf-8` as CEF wants it, in two pieces.
    fn mime_and_charset(&self) -> (&str, &str) {
        let (mime, parameters) = self
            .mime_type
            .split_once(';')
            .unwrap_or((&self.mime_type, ""));
        let charset = parameters
            .split(';')
            .filter_map(|p| p.split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("charset"))
            .map_or("", |(_, value)| value.trim().trim_matches('"'));
        (mime.trim(), charset)
    }

    /// The headers CEF should send. One with a malformed name is dropped and a
    /// line break in a value becomes a space, so a value taken from a page
    /// cannot add headers of its own.
    fn safe_headers(&self) -> impl Iterator<Item = (&str, String)> {
        self.headers.iter().filter_map(|(name, value)| {
            let valid = !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
            if !valid {
                log::warn!("weld: dropped a scheme response header with an invalid name");
                return None;
            }
            Some((name.as_str(), value.replace(['\r', '\n', '\0'], " ")))
        })
    }
}

/// Answers one request. Dropping it unanswered fails the request, which the
/// page sees as a network error.
#[derive(Debug)]
pub struct UrlSchemeResponder {
    exchange: Arc<Exchange>,
}

impl UrlSchemeResponder {
    /// Send the reply. Ignored if the page has gone away meanwhile.
    pub fn respond(self, response: UrlSchemeResponse) {
        self.exchange.settle(Some(response));
    }

    /// Whether Chromium has given up on the request, for handlers whose work is
    /// worth abandoning.
    pub fn is_cancelled(&self) -> bool {
        crate::callback_lock(&self.exchange.0).cancelled
    }
}

impl Drop for UrlSchemeResponder {
    fn drop(&mut self) {
        // After `respond` this finds the exchange settled and does nothing.
        self.exchange.settle(None);
    }
}

/// Resumes a request CEF is holding; the argument says whether it was answered.
type Wake = Box<dyn FnOnce(bool) + Send>;

/// State shared by a responder and the CEF handler reading from it.
#[derive(Default)]
struct Exchange(Mutex<ExchangeState>);

#[derive(Default)]
struct ExchangeState {
    range: Option<String>,
    /// `Some(None)` is a refusal.
    outcome: Option<Option<UrlSchemeResponse>>,
    waiting: Option<Wake>,
    cancelled: bool,
    sent: usize,
}

impl std::fmt::Debug for Exchange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Exchange(..)")
    }
}

/// What to tell CEF straight after the handler returned.
#[derive(Debug, PartialEq, Eq)]
enum Opened {
    Answered,
    Refused,
    Deferred,
}

impl Exchange {
    /// Remember the requested range, if this is a request one applies to.
    fn begin(&self, request: &UrlSchemeRequest) {
        if request.method.eq_ignore_ascii_case("GET") {
            crate::callback_lock(&self.0).range = request.header("range").map(str::to_owned);
        }
    }

    fn settle(&self, response: Option<UrlSchemeResponse>) {
        let wake = {
            let mut state = crate::callback_lock(&self.0);
            if state.outcome.is_some() || state.cancelled {
                return;
            }
            let range = state.range.take();
            let answered = response.is_some();
            state.outcome = Some(response.map(|r| range::apply(range.as_deref(), r)));
            state.waiting.take().map(|wake| (wake, answered))
        };
        // Outside the lock: CEF may call straight back into the exchange.
        if let Some((wake, answered)) = wake {
            wake(answered);
        }
    }

    /// Take the answer if there already is one, otherwise leave `wake` behind.
    /// One lock covers both, so an answer from another thread cannot fall
    /// between the check and the wait.
    fn open(&self, wake: impl FnOnce() -> Option<Wake>) -> Opened {
        let mut state = crate::callback_lock(&self.0);
        match state.outcome {
            Some(Some(_)) => Opened::Answered,
            Some(None) => Opened::Refused,
            None => match wake() {
                Some(wake) => {
                    state.waiting = Some(wake);
                    Opened::Deferred
                },
                None => Opened::Refused,
            },
        }
    }

    fn cancel(&self) {
        let dropped = {
            let mut state = crate::callback_lock(&self.0);
            state.cancelled = true;
            (state.outcome.take(), state.waiting.take())
        };
        // The wake releases a CEF callback, which must not run under the lock.
        drop(dropped);
    }

    fn with_response<T>(&self, f: impl FnOnce(&UrlSchemeResponse) -> T) -> Option<T> {
        let state = crate::callback_lock(&self.0);
        state.outcome.as_ref()?.as_ref().map(f)
    }

    /// Copy the next part of the body, returning how much. Zero is the end.
    fn read(&self, out: &mut [u8]) -> usize {
        let mut state = crate::callback_lock(&self.0);
        let Some(Some(response)) = &state.outcome else {
            return 0;
        };
        let rest = &response.body[state.sent..];
        let count = rest.len().min(out.len());
        out[..count].copy_from_slice(&rest[..count]);
        state.sent += count;
        count
    }
}

#[cfg(test)]
mod tests;
