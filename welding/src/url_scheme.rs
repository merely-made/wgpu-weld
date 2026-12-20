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

pub(crate) const SCHEMES_SWITCH: &str = "weld-url-schemes";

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

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UrlScheme {
    pub name: String,
    pub standard: bool,
    pub secure: bool,
    pub cors_enabled: bool,
    pub fetch_enabled: bool,
    pub local: bool,
    pub display_isolated: bool,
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

fn valid_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'.'))
}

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

pub(crate) fn to_switch(schemes: &[UrlScheme]) -> String {
    let entries: Vec<_> = schemes
        .iter()
        .map(|s| format!("{}:{}", s.name, s.options()))
        .collect();
    entries.join(",")
}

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

#[derive(Clone, Debug)]
pub struct UrlSchemeRoute {
    pub scheme: String,
    pub host: Option<String>,
    pub handler: UrlSchemeHandler,
}

impl UrlSchemeRoute {
    pub fn new(scheme: impl Into<String>, handler: UrlSchemeHandler) -> Self {
        Self {
            scheme: scheme.into(),
            host: None,
            handler,
        }
    }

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

#[derive(Clone)]
pub struct UrlSchemeHandler(Arc<HandlerFn>);

impl UrlSchemeHandler {
    pub fn new(
        handler: impl Fn(UrlSchemeRequest, UrlSchemeResponder) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(handler))
    }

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

#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct UrlSchemeRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<UrlSchemeBodyPart>,
}

impl UrlSchemeRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UrlSchemeBodyPart {
    Bytes(Vec<u8>),
    File(PathBuf),
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct UrlSchemeResponse {
    pub status: u16,
    pub mime_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl UrlSchemeResponse {
    pub fn new(mime_type: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            mime_type: mime_type.into(),
            headers: Vec::new(),
            body: body.into(),
        }
    }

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

#[derive(Debug)]
pub struct UrlSchemeResponder {
    exchange: Arc<Exchange>,
}

impl UrlSchemeResponder {
    pub fn respond(self, response: UrlSchemeResponse) {
        self.exchange.settle(Some(response));
    }

    pub fn is_cancelled(&self) -> bool {
        crate::callback_lock(&self.exchange.0).cancelled
    }
}

impl Drop for UrlSchemeResponder {
    fn drop(&mut self) {
        self.exchange.settle(None);
    }
}

type Wake = Box<dyn FnOnce(bool) + Send>;

#[derive(Default)]
struct Exchange(Mutex<ExchangeState>);

#[derive(Default)]
struct ExchangeState {
    range: Option<String>,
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

#[derive(Debug, PartialEq, Eq)]
enum Opened {
    Answered,
    Refused,
    Deferred,
}

impl Exchange {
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
        if let Some((wake, answered)) = wake {
            wake(answered);
        }
    }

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
        drop(dropped);
    }

    fn with_response<T>(&self, f: impl FnOnce(&UrlSchemeResponse) -> T) -> Option<T> {
        let state = crate::callback_lock(&self.0);
        state.outcome.as_ref()?.as_ref().map(f)
    }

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
