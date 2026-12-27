use cef::sys::cef_resource_type_t as Type;
use cef::*;

use super::{PageRequest, RequestDecision, RequestFilter, RequestKind};

cef::wrap_resource_request_handler! {
    struct WeldResourceFilter {
        filter: RequestFilter,
        initiator: Option<String>,
    }

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            browser: Option<&mut cef::Browser>,
            _frame: Option<&mut cef::Frame>,
            request: Option<&mut cef::Request>,
            _callback: Option<&mut cef::Callback>,
        ) -> cef::ReturnValue {
            crate::callback_boundary_or(cef::ReturnValue::CONTINUE, || {
                let Some(request) = request else {
                    return cef::ReturnValue::CONTINUE;
                };
                match self.filter.judge(&asked(browser, request, self.initiator.clone())) {
                    RequestDecision::Allow => cef::ReturnValue::CONTINUE,
                    RequestDecision::Block => cef::ReturnValue::CANCEL,
                    RequestDecision::Redirect(address) => {
                        request.set_url(Some(&address.as_str().into()));
                        cef::ReturnValue::CONTINUE
                    }
                }
            })
        }
    }
}

pub(crate) fn handler(
    filter: Option<&RequestFilter>,
    initiator: Option<&cef::CefString>,
) -> Option<cef::ResourceRequestHandler> {
    let initiator = initiator.map(ToString::to_string);
    let initiator = initiator.filter(|origin| !origin.is_empty() && origin != "null");
    Some(WeldResourceFilter::new(filter?.clone(), initiator))
}

fn asked(
    browser: Option<&mut cef::Browser>,
    request: &cef::Request,
    initiator: Option<String>,
) -> PageRequest {
    let text = |text: cef::CefStringUserfree| {
        let text = cef::CefString::from(&text).to_string();
        Some(text).filter(|text| !text.is_empty())
    };
    let kind = kind(request.resource_type());
    PageRequest {
        url: text(request.url()).unwrap_or_default(),
        method: text(request.method()).unwrap_or_default(),
        kind,
        page: browser
            .filter(|_| kind != RequestKind::Page)
            .and_then(|browser| browser.main_frame())
            .and_then(|frame| text(frame.url())),
        asker: initiator.or_else(|| text(request.referrer_url())),
    }
}

fn kind(kind: cef::ResourceType) -> RequestKind {
    match kind.as_ref() {
        Type::RT_MAIN_FRAME | Type::RT_NAVIGATION_PRELOAD_MAIN_FRAME => RequestKind::Page,
        Type::RT_SUB_FRAME | Type::RT_NAVIGATION_PRELOAD_SUB_FRAME => RequestKind::Frame,
        Type::RT_SCRIPT => RequestKind::Script,
        Type::RT_STYLESHEET => RequestKind::Style,
        Type::RT_IMAGE | Type::RT_FAVICON => RequestKind::Image,
        Type::RT_FONT_RESOURCE => RequestKind::Font,
        Type::RT_MEDIA => RequestKind::Media,
        Type::RT_XHR => RequestKind::Data,
        Type::RT_PING => RequestKind::Ping,
        _ => RequestKind::Other,
    }
}
