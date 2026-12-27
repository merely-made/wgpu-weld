use std::sync::Arc;

#[cfg(feature = "cef-runtime")]
mod cef_host;
#[cfg(feature = "cef-runtime")]
pub(crate) use cef_host::{CreatedHook, Finish, PopupArgs, PopupBrowsers, Wired};

pub type PopupBrowserId = u32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PopupAction {
    #[default]
    Report,
    Block,
    OpenInPlace,
    OpenSurface,
}

pub const MAX_UNCLAIMED: usize = 8;

#[derive(Clone)]
#[non_exhaustive]
pub enum PopupPolicy {
    Always(PopupAction),
    Decide(Arc<dyn Fn(&PopupRequest) -> PopupAction + Send + Sync>),
}

impl PopupPolicy {
    pub fn decide(f: impl Fn(&PopupRequest) -> PopupAction + Send + Sync + 'static) -> Self {
        Self::Decide(Arc::new(f))
    }

    #[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
    fn action(&self, request: &PopupRequest) -> PopupAction {
        let action = match self {
            Self::Always(action) => *action,
            Self::Decide(decide) => decide(request),
        };
        if action == PopupAction::OpenInPlace && !request.may_open_in_place() {
            return PopupAction::Report;
        }
        action
    }
}

impl Default for PopupPolicy {
    fn default() -> Self {
        Self::Always(PopupAction::default())
    }
}

impl std::fmt::Debug for PopupPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Always(action) => f.debug_tuple("Always").field(action).finish(),
            Self::Decide(_) => f.write_str("Decide(..)"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PopupDisposition {
    ForegroundTab,
    BackgroundTab,
    Popup,
    Window,
    #[default]
    Other,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PopupRequest {
    pub url: String,
    pub frame_url: String,
    pub name: String,
    pub user_gesture: bool,
    pub disposition: PopupDisposition,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[cfg_attr(not(feature = "cef-runtime"), allow(dead_code))]
impl PopupRequest {
    fn may_open_in_place(&self) -> bool {
        let scheme = |url: &str| {
            url.split_once(':')
                .map(|(scheme, _)| scheme.to_ascii_lowercase())
        };
        match scheme(&self.url).as_deref() {
            Some("http" | "https") => true,
            None | Some("javascript" | "data" | "blob" | "about") => false,
            target => target == scheme(&self.frame_url).as_deref(),
        }
    }

    fn initial_size(&self, opener: dpi::PhysicalSize<u32>, scale: f32) -> dpi::PhysicalSize<u32> {
        let fit = |asked: Option<u32>, limit: u32| {
            asked
                .filter(|asked| *asked > 0)
                .map_or(limit, |asked| {
                    ((asked as f32 * scale).round() as u32).min(limit)
                })
                .max(1)
        };
        dpi::PhysicalSize::new(
            fit(self.width, opener.width),
            fit(self.height, opener.height),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(url: &str, frame_url: &str) -> PopupRequest {
        PopupRequest {
            url: url.into(),
            frame_url: frame_url.into(),
            ..Default::default()
        }
    }

    #[test]
    fn the_default_cancels_and_reports() {
        let any = request("https://a.test/", "https://b.test/");
        assert_eq!(PopupPolicy::default().action(&any), PopupAction::Report);
    }

    #[test]
    fn a_host_can_decide_each_popup() {
        let policy = PopupPolicy::decide(|r| {
            if r.url.starts_with("https://login.test/") {
                PopupAction::OpenSurface
            } else {
                PopupAction::Block
            }
        });
        let page = "https://a.test/";
        assert_eq!(
            policy.action(&request("https://login.test/x", page)),
            PopupAction::OpenSurface
        );
        assert_eq!(
            policy.action(&request("https://ad.test/", page)),
            PopupAction::Block
        );
    }

    #[test]
    fn opening_in_place_cannot_be_used_to_escalate() {
        let policy = PopupPolicy::Always(PopupAction::OpenInPlace);
        let web = "https://a.test/";
        for (url, frame, expected) in [
            ("https://b.test/", web, PopupAction::OpenInPlace),
            ("app://main/b", "app://main/a", PopupAction::OpenInPlace),
            ("app://main/b", web, PopupAction::Report),
            ("file:///etc/passwd", web, PopupAction::Report),
            ("JavaScript:alert(1)", web, PopupAction::Report),
            ("about:blank", web, PopupAction::Report),
            ("", web, PopupAction::Report),
        ] {
            assert_eq!(policy.action(&request(url, frame)), expected, "{url}");
        }
    }

    #[test]
    fn a_popup_is_never_larger_than_its_opener() {
        let opener = dpi::PhysicalSize::new(1600, 1000);
        let mut popup = request("https://a.test/", "https://a.test/");
        assert_eq!(popup.initial_size(opener, 2.0), opener);
        popup.width = Some(400);
        popup.height = Some(u32::MAX);
        assert_eq!(
            popup.initial_size(opener, 2.0),
            dpi::PhysicalSize::new(800, 1000)
        );
    }
}
