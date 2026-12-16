// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Custom schemes and popup surfaces, included by all three demos.
//!
//! - `WELD_SCHEME=1` declares `weldapp` and serves it, plus the virtual host
//!   `https://weld.test`, from this file. Load `weldapp://main/scheme` for a
//!   page that checks the route and reports `scheme: PASS` or `scheme: FAIL`
//!   in its title, or `weldapp://main/opener` for one that opens a window when
//!   clicked.
//! - `WELD_POPUPS=report|block|in-place|surface` picks the popup policy.
//! - `WELD_POPUPS_LEAVE=1` never takes the popup surfaces, to check that they
//!   close with their opener.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use welding::{
    CefSurfaceEvent, CefSurfaceProducer, HostWgpuContext, PopupAction, PopupBrowserId, PopupPolicy,
    UrlScheme, UrlSchemeBodyPart, UrlSchemeHandler, UrlSchemeRequest, UrlSchemeResponder,
    UrlSchemeResponse, UrlSchemeRoute,
};

const SCHEME: &str = "weldapp";
const SCHEME_PAGE: &str = include_str!("../testing/weld_scheme_probe.html");
const OPENER_PAGE: &str = include_str!("../testing/weld_popup_opener_probe.html");
const POPUP_PAGE: &str = include_str!("../testing/weld_popup_probe.html");

static SAW_CANCEL: AtomicBool = AtomicBool::new(false);

fn enabled() -> bool {
    std::env::var_os("WELD_SCHEME").is_some()
}

pub fn schemes() -> Vec<UrlScheme> {
    enabled()
        .then(|| UrlScheme::new(SCHEME))
        .into_iter()
        .collect()
}

pub fn routes() -> Vec<UrlSchemeRoute> {
    if !enabled() {
        return Vec::new();
    }
    let handler = UrlSchemeHandler::new(serve);
    vec![
        UrlSchemeRoute::new(SCHEME, handler.clone()),
        UrlSchemeRoute::virtual_host("weld.test", handler),
    ]
}

pub fn popup_policy() -> PopupPolicy {
    PopupPolicy::Always(match std::env::var("WELD_POPUPS").as_deref() {
        Ok("block") => PopupAction::Block,
        Ok("in-place") => PopupAction::OpenInPlace,
        Ok("surface") => PopupAction::OpenSurface,
        Ok("report") | Err(_) => PopupAction::Report,
        Ok(other) => panic!("WELD_POPUPS must be report, block, in-place or surface, not {other}"),
    })
}

fn serve(request: UrlSchemeRequest, responder: UrlSchemeResponder) {
    let path = request
        .url
        .splitn(4, '/')
        .nth(3)
        .unwrap_or_default()
        .to_owned();
    let html = |page: &str| UrlSchemeResponse::new("text/html; charset=utf-8", page);
    let response = match path.as_str() {
        "scheme" => html(SCHEME_PAGE),
        "opener" => html(OPENER_PAGE),
        "popup" => html(POPUP_PAGE),
        "hello" => UrlSchemeResponse::new("text/plain", "hello from the host")
            .with_header("Access-Control-Allow-Origin", "*"),
        "big" => UrlSchemeResponse::new(
            "application/octet-stream",
            (0..3_000_000u32).map(|i| i as u8).collect::<Vec<_>>(),
        ),
        "echo" => {
            let mut reply = format!("{}:", request.method).into_bytes();
            for part in &request.body {
                if let UrlSchemeBodyPart::Bytes(bytes) = part {
                    reply.extend_from_slice(bytes);
                }
            }
            UrlSchemeResponse::new("text/plain", reply)
        },
        // Answered later, from a thread of the host's own.
        "later" => {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                responder.respond(
                    UrlSchemeResponse::new("text/plain", "later")
                        .with_status(202)
                        .with_header("X-Weld", "deferred"),
                );
            });
            return;
        },
        "dropped" => return,
        // Held until the page aborts it, which `was-cancelled` then reports.
        "held" => {
            std::thread::spawn(move || {
                for _ in 0..100 {
                    if responder.is_cancelled() {
                        SAW_CANCEL.store(true, Ordering::SeqCst);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
            return;
        },
        "was-cancelled" => {
            UrlSchemeResponse::new("text/plain", SAW_CANCEL.load(Ordering::SeqCst).to_string())
        },
        _ => UrlSchemeResponse::status(404),
    };
    responder.respond(response);
}

/// The popup surfaces a demo has taken from its producer.
pub struct PopupSurfaces<P>(Vec<Taken<P>>);

struct Taken<P> {
    id: PopupBrowserId,
    producer: P,
    frames: u32,
}

impl<P: CefSurfaceProducer> PopupSurfaces<P> {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    /// Take an announced popup. `take` is the producer's `take_popup_browser`.
    pub fn opened(&mut self, id: PopupBrowserId, take: impl FnOnce(PopupBrowserId) -> Option<P>) {
        if std::env::var_os("WELD_POPUPS_LEAVE").is_some() {
            eprintln!("weld demo: popup surface #{id} left with its opener");
            return;
        }
        match take(id) {
            Some(producer) => {
                eprintln!("weld demo: popup surface #{id} taken");
                self.0.push(Taken {
                    id,
                    producer,
                    frames: 0,
                });
            },
            None => eprintln!("weld demo: popup surface #{id} take failed"),
        }
    }

    /// Import frames, print events, and drop popups that closed themselves.
    pub fn tick(&mut self, host: &HostWgpuContext) {
        self.0.retain_mut(|popup| {
            let id = popup.id;
            match popup.producer.acquire_frame(host) {
                Ok(Some(frame)) => {
                    popup.frames += 1;
                    eprintln!(
                        "weld demo: popup surface #{id} frame {}x{}",
                        frame.size.width, frame.size.height
                    );
                },
                Ok(None) => {},
                Err(error) => eprintln!("weld demo: popup surface #{id} frame failed: {error}"),
            }
            while let Some(event) = popup.producer.poll_web_surface_event() {
                match event {
                    CefSurfaceEvent::Navigation(event) => {
                        eprintln!("weld demo: popup surface #{id} {event:?}");
                    },
                    CefSurfaceEvent::WebMessage { message, url } => {
                        eprintln!(
                            "weld demo: popup surface #{id} web message from {url}: {message:?}"
                        );
                    },
                    _ => {},
                }
            }
            let open = !popup.producer.is_closed();
            if !open {
                eprintln!(
                    "weld demo: popup surface #{id} closed after {} frames",
                    popup.frames
                );
            }
            open
        });
    }

    /// Ask every popup to close, so CEF can shut down.
    pub fn close(&mut self) {
        for popup in &mut self.0 {
            let _ = popup.producer.close();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.0.iter().all(|popup| popup.producer.is_closed())
    }
}
