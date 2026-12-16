// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn exchange() -> (Arc<Exchange>, UrlSchemeResponder) {
    let exchange = Arc::new(Exchange::default());
    let responder = UrlSchemeResponder {
        exchange: exchange.clone(),
    };
    (exchange, responder)
}

/// A wake that records what it was told.
fn wake(log: &Arc<Mutex<Vec<bool>>>) -> Option<Wake> {
    let log = log.clone();
    Some(Box::new(move |answered| log.lock().unwrap().push(answered)))
}

#[test]
fn defaults_are_a_secure_fetchable_origin_that_respects_csp() {
    // STANDARD | SECURE | CORS_ENABLED | FETCH_ENABLED in cef_types.h.
    assert_eq!(UrlScheme::new("app").options(), 1 | 8 | 16 | 64);
}

#[test]
fn declarations_survive_the_trip_to_a_subprocess() {
    let mut odd = UrlScheme::new("x-odd.1");
    odd.standard = false;
    odd.local = true;
    odd.display_isolated = true;
    odd.csp_bypassing = true;
    let schemes = vec![UrlScheme::new("app"), odd];
    let args = [
        "host.exe".to_owned(),
        "--type=renderer".to_owned(),
        format!("--{SCHEMES_SWITCH}={}", to_switch(&schemes)),
    ];
    assert_eq!(from_args(args.into_iter()), schemes);
    assert!(from_args(["host.exe".to_owned()].into_iter()).is_empty());
}

#[test]
fn unusable_declarations_are_refused() {
    for name in ["", "App", "1app", "a b", "a:b", "a,b", "https", "file"] {
        assert!(validate(&[UrlScheme::new(name)]).is_err(), "{name:?}");
    }
    assert!(validate(&[UrlScheme::new("app"), UrlScheme::new("app")]).is_err());
    assert!(validate(&[UrlScheme::new("app"), UrlScheme::new("app2")]).is_ok());
}

#[test]
fn routes_need_a_declared_scheme_or_a_virtual_host() {
    let handler = UrlSchemeHandler::from_fn(|_| UrlSchemeResponse::status(204));
    let declared = [UrlScheme::new("app")];
    let custom = UrlSchemeRoute::new("app", handler.clone());
    assert!(custom.validate(&declared).is_ok());
    assert!(custom.validate(&[]).is_err());
    let host = UrlSchemeRoute::virtual_host("app.test", handler.clone());
    assert!(host.validate(&[]).is_ok());
    for route in [
        UrlSchemeRoute::new("https", handler.clone()),
        UrlSchemeRoute::virtual_host("", handler.clone()),
        UrlSchemeRoute::new("file", handler),
    ] {
        assert!(route.validate(&declared).is_err(), "{route:?}");
    }
}

#[test]
fn an_immediate_answer_needs_no_wake() {
    let (exchange, responder) = exchange();
    responder.respond(UrlSchemeResponse::new("text/plain", "hello"));
    assert_eq!(exchange.open(|| unreachable!()), Opened::Answered);
    let mut out = [0; 3];
    assert_eq!(exchange.read(&mut out), 3);
    assert_eq!(&out, b"hel");
    assert_eq!(exchange.read(&mut out), 2);
    assert_eq!(&out[..2], b"lo");
    assert_eq!(exchange.read(&mut out), 0);
}

#[test]
fn a_late_answer_wakes_the_request_once() {
    let (exchange, responder) = exchange();
    let log = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(exchange.open(|| wake(&log)), Opened::Deferred);
    std::thread::spawn(move || responder.respond(UrlSchemeResponse::status(204)))
        .join()
        .unwrap();
    assert_eq!(*log.lock().unwrap(), [true]);
}

#[test]
fn a_dropped_responder_fails_the_request() {
    let (early, responder) = exchange();
    drop(responder);
    assert_eq!(early.open(|| unreachable!()), Opened::Refused);

    let (late, responder) = exchange();
    let log = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(late.open(|| wake(&log)), Opened::Deferred);
    drop(responder);
    assert_eq!(*log.lock().unwrap(), [false]);
}

#[test]
fn a_cancelled_request_ignores_its_answer() {
    let (exchange, responder) = exchange();
    let log = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(exchange.open(|| wake(&log)), Opened::Deferred);
    assert!(!responder.is_cancelled());
    exchange.cancel();
    assert!(responder.is_cancelled());
    responder.respond(UrlSchemeResponse::new("text/plain", "late"));
    assert!(log.lock().unwrap().is_empty());
    assert_eq!(exchange.read(&mut [0; 8]), 0);
}

#[test]
fn a_header_value_cannot_add_headers() {
    let response = UrlSchemeResponse::new("text/html; Charset=\"utf-8\"", "")
        .with_header("X-Note", "a\r\nSet-Cookie: b")
        .with_header("bad name", "c");
    let headers: Vec<_> = response.safe_headers().collect();
    assert_eq!(headers, [("X-Note", "a  Set-Cookie: b".to_owned())]);
    assert_eq!(response.mime_and_charset(), ("text/html", "utf-8"));
}
