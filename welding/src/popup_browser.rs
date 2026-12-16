// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Popup *browsers*: `window.open` and `target=_blank`. (Popup *widgets*, such
//! as `<select>` dropdowns, are [`crate::popup`].)
//!
//! CEF wants the decision inside `OnBeforePopup`, on its UI thread, which on
//! Linux and macOS is the host's own thread. A host cannot be asked through the
//! event queue there, so the decision is policy on
//! [`CefSurfaceConfig::popup_policy`](crate::CefSurfaceConfig::popup_policy):
//! fixed, or a function welding calls on the spot.

use std::sync::Arc;

#[cfg(feature = "cef-runtime")]
mod cef_host;
#[cfg(feature = "cef-runtime")]
pub(crate) use cef_host::{CreatedHook, Finish, PopupArgs, PopupBrowsers, Wired};

/// Identifies a popup surface waiting to be taken from its opener.
pub type PopupBrowserId = u32;

/// What to do when a page opens a window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PopupAction {
    /// Cancel it and report `NavigationEvent::NewWindowRequested`. The host
    /// decides what to do with the URL; the page's `window.open` returns null.
    #[default]
    Report,
    /// Cancel it without telling the host.
    Block,
    /// Cancel it and load the URL in the surface that asked.
    ///
    /// Only for `http`, `https` and URLs of the requesting page's own scheme.
    /// Anything else is reported instead, because a load the host starts skips
    /// the checks Chromium applies to one a page starts.
    OpenInPlace,
    /// Create it as another welding surface, sharing the opener's profile and
    /// keeping `window.opener`, which sign-in flows often depend on.
    ///
    /// Arrives as `NavigationEvent::PopupBrowserOpened`; collect it with the
    /// producer's `take_popup_browser`. It inherits the opener's configuration
    /// and is no larger than the opener until the host resizes it. At most
    /// [`MAX_UNCLAIMED`] may wait to be taken; further ones are reported. One
    /// whose page closes it first may be gone when the host comes to take it.
    OpenSurface,
}

/// How many popup surfaces may wait to be taken before more are refused, so a
/// host that never takes them cannot be made to accumulate browsers.
pub const MAX_UNCLAIMED: usize = 8;

/// How a surface answers a page that opens a window.
#[derive(Clone)]
#[non_exhaustive]
pub enum PopupPolicy {
    /// The same answer every time.
    Always(PopupAction),
    /// Decide each one. Called on CEF's UI thread while the page waits, so it
    /// must return promptly and must not call into the producer.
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

/// How the page asked for the window to appear.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PopupDisposition {
    ForegroundTab,
    BackgroundTab,
    /// `window.open` with window features.
    Popup,
    Window,
    #[default]
    Other,
}

/// A window a page wants to open.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PopupRequest {
    pub url: String,
    /// The frame that asked, which may be an embedded third party.
    pub frame_url: String,
    /// The `window.open` or `target` name, empty when there is none.
    pub name: String,
    pub user_gesture: bool,
    pub disposition: PopupDisposition,
    /// Width and height the page asked for, in CSS pixels.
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

    /// The popup's first size in physical pixels: what the page asked for,
    /// bounded by the opener so a page cannot demand an enormous texture.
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
