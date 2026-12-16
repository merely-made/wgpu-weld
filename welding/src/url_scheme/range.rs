// Copyright 2026 Mark Alan Boykin
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// SPDX-License-Identifier: MPL-2.0

//! Byte ranges over a whole body. CEF would skip to the start of a range but
//! keep the handler's `200`, and it ignores suffix ranges.

use super::UrlSchemeResponse;

/// Narrow a `200` to the requested range (RFC 9110 section 14). A missing,
/// malformed or multi-part range leaves the response whole, as the RFC allows.
pub(super) fn apply(range: Option<&str>, mut response: UrlSchemeResponse) -> UrlSchemeResponse {
    if response.status != 200 {
        return response;
    }
    let total = response.body.len();
    match range.and_then(|range| parse(range, total)) {
        None => response,
        Some(None) => {
            response.status = 416;
            response.body.clear();
            response.with_header("Content-Range", format!("bytes */{total}"))
        },
        Some(Some((first, last))) => {
            response.status = 206;
            response.body.truncate(last + 1);
            response.body.drain(..first);
            response.with_header("Content-Range", format!("bytes {first}-{last}/{total}"))
        },
    }
}

/// `None`: not a range to honour. `Some(None)`: outside the body. Otherwise the
/// first and last byte, inclusive.
fn parse(range: &str, total: usize) -> Option<Option<(usize, usize)>> {
    let spec = range.trim().strip_prefix("bytes=")?;
    let (first, last) = spec.split_once('-')?;
    let (first, last) = (first.trim(), last.trim());
    let end = total.checked_sub(1);
    if first.is_empty() {
        let suffix: usize = last.parse().ok()?;
        return Some(
            end.filter(|_| suffix > 0)
                .map(|end| (total.saturating_sub(suffix), end)),
        );
    }
    let first: usize = first.parse().ok()?;
    let last = if last.is_empty() {
        usize::MAX
    } else {
        last.parse().ok()?
    };
    if last < first {
        return None;
    }
    Some(
        end.filter(|end| first <= *end)
            .map(|end| (first, last.min(end))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(range: &str) -> (u16, String, Option<String>) {
        let got = apply(
            Some(range),
            UrlSchemeResponse::new("text/plain", "0123456789"),
        );
        let content_range = got.headers.first().map(|(_, value)| value.clone());
        (
            got.status,
            String::from_utf8(got.body).unwrap(),
            content_range,
        )
    }

    #[test]
    fn single_ranges_narrow_the_body() {
        let partial = |body: &str, range: &str| (206, body.to_owned(), Some(range.to_owned()));
        assert_eq!(ask("bytes=2-4"), partial("234", "bytes 2-4/10"));
        assert_eq!(ask("bytes=7-"), partial("789", "bytes 7-9/10"));
        assert_eq!(ask("bytes=7-99"), partial("789", "bytes 7-9/10"));
        assert_eq!(ask("bytes=-3"), partial("789", "bytes 7-9/10"));
        assert_eq!(ask("bytes=-99"), partial("0123456789", "bytes 0-9/10"));
    }

    #[test]
    fn a_range_outside_the_body_is_refused() {
        assert_eq!(
            ask("bytes=10-"),
            (416, String::new(), Some("bytes */10".into()))
        );
        assert_eq!(ask("bytes=-0").0, 416);
    }

    #[test]
    fn ranges_not_understood_send_the_whole_body() {
        for range in [
            "bytes=1-2,4-5",
            "bytes=4-2",
            "items=1-2",
            "bytes=x-",
            "bytes",
        ] {
            assert_eq!(ask(range), (200, "0123456789".into(), None), "{range}");
        }
    }

    #[test]
    fn a_handler_that_answered_the_range_is_left_alone() {
        let own = UrlSchemeResponse::new("text/plain", "234").with_status(206);
        let got = apply(Some("bytes=2-4"), own);
        assert_eq!((got.status, got.body.as_slice()), (206, &b"234"[..]));
        assert!(got.headers.is_empty());
    }
}
