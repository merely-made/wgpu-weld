use std::sync::Arc;

#[cfg(feature = "cef-runtime")]
mod cef_handler;
#[cfg(feature = "cef-runtime")]
pub(crate) use cef_handler::handler;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[non_exhaustive]
pub enum RequestKind {
    Page,
    Frame,
    Script,
    Style,
    Image,
    Font,
    Media,
    Data,
    Socket,
    Ping,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageRequest {
    pub url: String,
    pub method: String,
    pub kind: RequestKind,
    pub page: Option<String>,
    pub asker: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum RequestDecision {
    #[default]
    Allow,
    Block,
    Redirect(String),
}

type FilterFn = dyn Fn(&PageRequest) -> RequestDecision + Send + Sync;

#[derive(Clone)]
pub struct RequestFilter(Arc<FilterFn>);

impl RequestFilter {
    pub fn new(filter: impl Fn(&PageRequest) -> RequestDecision + Send + Sync + 'static) -> Self {
        Self(Arc::new(filter))
    }

    pub(crate) fn judge(&self, request: &PageRequest) -> RequestDecision {
        (self.0)(request)
    }
}

impl std::fmt::Debug for RequestFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RequestFilter(..)")
    }
}
