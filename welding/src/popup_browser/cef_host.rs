use std::sync::{Arc, Mutex};

use cef::*;

use super::{MAX_UNCLAIMED, PopupAction, PopupBrowserId, PopupDisposition, PopupRequest};
use crate::{
    error::WeldError,
    surface::{
        CefSurfaceConfig, CefSurfaceEvent, CefSurfaceProducer, NavigationEvent, WebEventQueue,
    },
    view::ViewMetrics,
};

type Created = Box<dyn FnOnce(cef::Browser) + Send>;

#[derive(Default)]
pub(crate) struct CreatedHook(Mutex<Option<Created>>);

impl CreatedHook {
    pub(crate) fn run(&self, browser: &cef::Browser) {
        let hook = crate::callback_lock(&self.0).take();
        if let Some(hook) = hook {
            hook(browser.clone());
        }
    }
}

pub(crate) struct Wired {
    pub(crate) client: cef::Client,
    pub(crate) window_info: cef::WindowInfo,
    pub(crate) settings: cef::BrowserSettings,
    pub(crate) extra_info: Option<cef::DictionaryValue>,
    pub(crate) created: Arc<CreatedHook>,
}

pub(crate) type Finish<P> = Box<dyn FnOnce(cef::Browser) -> P + Send>;

type Wire<P> = Box<dyn Fn(CefSurfaceConfig) -> Result<(Wired, Finish<P>), WeldError> + Send + Sync>;

pub(crate) struct PopupBrowsers<P> {
    config: CefSurfaceConfig,
    metrics: Arc<Mutex<ViewMetrics>>,
    events: Arc<WebEventQueue>,
    wire: Wire<P>,
    state: Mutex<State<P>>,
}

struct State<P> {
    last_id: PopupBrowserId,
    unclaimed: Vec<(PopupBrowserId, P)>,
    closing: bool,
}

pub(crate) struct PopupArgs<'a> {
    pub(crate) browser: Option<&'a mut cef::Browser>,
    pub(crate) frame: Option<&'a mut cef::Frame>,
    pub(crate) url: Option<&'a cef::CefString>,
    pub(crate) name: Option<&'a cef::CefString>,
    pub(crate) disposition: cef::WindowOpenDisposition,
    pub(crate) user_gesture: bool,
    pub(crate) features: Option<&'a cef::PopupFeatures>,
    pub(crate) window_info: Option<&'a mut cef::WindowInfo>,
    pub(crate) client: Option<&'a mut Option<cef::Client>>,
    pub(crate) settings: Option<&'a mut cef::BrowserSettings>,
    pub(crate) extra_info: Option<&'a mut Option<cef::DictionaryValue>>,
}

impl PopupArgs<'_> {
    fn request(&self) -> PopupRequest {
        let text = |s: Option<&cef::CefString>| s.map(ToString::to_string).unwrap_or_default();
        let asked = |set: i32, value: i32| (set != 0).then(|| u32::try_from(value).ok()).flatten();
        PopupRequest {
            url: text(self.url),
            frame_url: self
                .frame
                .as_ref()
                .map(|frame| cef::CefString::from(&frame.url()).to_string())
                .unwrap_or_default(),
            name: text(self.name),
            user_gesture: self.user_gesture,
            disposition: disposition(self.disposition),
            width: self.features.and_then(|f| asked(f.width_set, f.width)),
            height: self.features.and_then(|f| asked(f.height_set, f.height)),
        }
    }
}

fn disposition(value: cef::WindowOpenDisposition) -> PopupDisposition {
    use cef::WindowOpenDisposition as Wod;
    if value == Wod::NEW_FOREGROUND_TAB {
        PopupDisposition::ForegroundTab
    } else if value == Wod::NEW_BACKGROUND_TAB {
        PopupDisposition::BackgroundTab
    } else if value == Wod::NEW_POPUP {
        PopupDisposition::Popup
    } else if value == Wod::NEW_WINDOW {
        PopupDisposition::Window
    } else {
        PopupDisposition::Other
    }
}

impl<P: CefSurfaceProducer + Send + 'static> PopupBrowsers<P> {
    pub(crate) fn new(
        config: CefSurfaceConfig,
        metrics: Arc<Mutex<ViewMetrics>>,
        events: Arc<WebEventQueue>,
        wire: Wire<P>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            metrics,
            events,
            wire,
            state: Mutex::new(State {
                last_id: 0,
                unclaimed: Vec::new(),
                closing: false,
            }),
        })
    }

    pub(crate) fn before_popup(self: &Arc<Self>, args: PopupArgs<'_>) -> i32 {
        let request = args.request();
        match self.config.popup_policy.action(&request) {
            PopupAction::Report => self.report(request),
            PopupAction::Block => {},
            PopupAction::OpenInPlace => {
                if let Some(browser) = args.browser {
                    let mut task = LoadTask::new(browser.clone(), request.url);
                    cef::post_task(cef::ThreadId::UI, Some(&mut task));
                }
            },
            PopupAction::OpenSurface => {
                let (Some(window_info), Some(client), Some(settings)) =
                    (args.window_info, args.client, args.settings)
                else {
                    self.report(request);
                    return 1;
                };
                match self.wire_popup(&request) {
                    Ok(wired) => {
                        *window_info = wired.window_info;
                        *settings = wired.settings;
                        *client = Some(wired.client);
                        if let Some(extra_info) = args.extra_info {
                            *extra_info = wired.extra_info;
                        }
                        return 0;
                    },
                    Err(error) => {
                        log::warn!("weld: popup reported instead of opened: {error}");
                        self.report(request);
                    },
                }
            },
        }
        1
    }

    fn report(&self, request: PopupRequest) {
        self.events.push(CefSurfaceEvent::Navigation(
            NavigationEvent::NewWindowRequested {
                url: request.url,
                user_gesture: request.user_gesture,
            },
        ));
    }

    fn wire_popup(self: &Arc<Self>, request: &PopupRequest) -> Result<Wired, WeldError> {
        let closed: Vec<_> = {
            let mut state = crate::callback_lock(&self.state);
            state
                .unclaimed
                .extract_if(.., |(_, popup)| popup.is_closed())
                .collect()
        };
        drop(closed);
        {
            let state = crate::callback_lock(&self.state);
            if state.closing || state.unclaimed.len() >= MAX_UNCLAIMED {
                return Err(WeldError::BrowserOp(format!(
                    "opener is closing or {MAX_UNCLAIMED} popups are waiting to be taken"
                )));
            }
        }
        let mut config = self.config.clone();
        let metrics = *crate::callback_lock(&self.metrics);
        config.scale_factor = metrics.scale();
        config.initial_size = request.initial_size(metrics.size(), metrics.scale());
        config.initial_url.clone_from(&request.url);
        let size = config.initial_size;

        let (wired, finish) = (self.wire)(config)?;
        let opener = self.clone();
        let (url, user_gesture) = (request.url.clone(), request.user_gesture);
        *crate::callback_lock(&wired.created.0) = Some(Box::new(move |browser| {
            opener.adopt(finish(browser), url, user_gesture, size);
        }));
        Ok(wired)
    }

    fn adopt(&self, mut popup: P, url: String, user_gesture: bool, size: dpi::PhysicalSize<u32>) {
        let mut state = crate::callback_lock(&self.state);
        state.last_id = state.last_id.wrapping_add(1);
        let id = state.last_id;
        if state.closing {
            drop(state);
            let _ = popup.close();
            crate::callback_lock(&self.state)
                .unclaimed
                .push((id, popup));
            return;
        }
        state.unclaimed.push((id, popup));
        drop(state);
        self.events.push(CefSurfaceEvent::Navigation(
            NavigationEvent::PopupBrowserOpened {
                id,
                url,
                user_gesture,
                size,
            },
        ));
    }

    pub(crate) fn take(&self, id: PopupBrowserId) -> Option<P> {
        let mut state = crate::callback_lock(&self.state);
        if state.closing {
            return None;
        }
        let index = state.unclaimed.iter().position(|(have, _)| *have == id)?;
        Some(state.unclaimed.remove(index).1)
    }

    pub(crate) fn close_unclaimed(&self) {
        let mut popups = {
            let mut state = crate::callback_lock(&self.state);
            state.closing = true;
            std::mem::take(&mut state.unclaimed)
        };
        for (_, popup) in &mut popups {
            let _ = popup.close();
        }
        crate::callback_lock(&self.state)
            .unclaimed
            .append(&mut popups);
    }

    pub(crate) fn unclaimed_closed(&self) -> bool {
        crate::callback_lock(&self.state)
            .unclaimed
            .iter()
            .all(|(_, popup)| popup.is_closed())
    }
}

cef::wrap_task! {
    struct LoadTask {
        browser: cef::Browser,
        url: String,
    }

    impl Task {
        fn execute(&self) {
            crate::callback_boundary(|| {
                if let Some(frame) = self.browser.main_frame() {
                    frame.load_url(Some(&self.url.as_str().into()));
                }
            })
        }
    }
}
