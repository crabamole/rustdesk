//! Clipboard text for the api-server's audit export (rustdesk-api docs/design-audit-export.md):
//! the heartbeat says whether to send it and the SIEM payload limit; the clipboard audit call carries it.
#![cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
use base::message_proto::{message, Message};
use hbb_common::compress::decompress;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The api-server's JSON body limit; a call is never larger.
const BODY_LIMIT: usize = 2 * 1024 * 1024;

/// The SIEM payload limit in bytes from the last heartbeat; 0 while off.
static MAX: AtomicUsize = AtomicUsize::new(0);

/// Takes the heartbeat's `audit_content`; a missing or malformed field (older api-server) turns it off.
pub fn set(v: Option<&Value>) {
    MAX.store(parse(v).unwrap_or(0), Ordering::SeqCst);
}

fn parse(v: Option<&Value>) -> Option<usize> {
    let v = v?;
    if !v.get("on")?.as_bool()? {
        return None;
    }
    usize::try_from(v.get("max")?.as_u64()?).ok().filter(|m| *m > 0)
}

fn max() -> Option<usize> {
    Some(MAX.load(Ordering::SeqCst)).filter(|m| *m > 0)
}

/// The text of a reply the device sends a viewer, while content is on; empty otherwise.
pub fn of_reply(msg: &Message) -> Vec<u8> {
    if max().is_none() {
        return Vec::new();
    }
    match &msg.union {
        Some(message::Union::ClipboardReply(r)) if r.clipboard.compress => decompress(&r.clipboard.content),
        Some(message::Union::ClipboardReply(r)) => r.clipboard.content.to_vec(),
        _ => Vec::new(),
    }
}

/// Adds `content` and `content_truncated` to a clipboard audit record while content is on.
pub fn add(record: &mut Value, data: &[u8]) {
    if let Some(max) = max() {
        with_content(record, data, max);
    }
}

/// Adds the text, cut at a character boundary so that the JSON-encoded call fits `max` (the SIEM
/// payload limit, at most 2 MiB; `BODY_LIMIT` guards a larger value); `content_truncated` says whether it was cut.
fn with_content(record: &mut Value, data: &[u8], max: usize) {
    if data.is_empty() {
        return;
    }
    let limit = max.min(BODY_LIMIT);
    let text = String::from_utf8_lossy(data);
    record["content"] = json!("");
    // "false" is one byte longer than "true", so this length holds for both.
    record["content_truncated"] = json!(false);
    let empty = record.to_string().len();
    let fits = |n: usize| empty.saturating_add(json_len(cut(&text, n))).saturating_sub(2) <= limit;
    let mut n = text.len();
    if !fits(n) {
        let (mut lo, mut hi) = (0, n.min(limit));
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            if fits(mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        n = lo;
    }
    let sent = cut(&text, n);
    record["content"] = json!(sent);
    record["content_truncated"] = json!(sent.len() < text.len());
}

/// Bytes of `s` as a JSON string, quotes included.
fn json_len(s: &str) -> usize {
    serde_json::to_string(s).map_or(usize::MAX, |j| j.len())
}

/// The longest prefix of `text` within `max` bytes that ends on a character boundary.
fn cut(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{Clipboard, ClipboardFormat, ClipboardReply};

    #[test]
    fn the_heartbeat_field_turns_content_on_with_its_cap() {
        assert_eq!(parse(Some(&json!({"on": true, "max": 65536}))), Some(65536));
        for off in [json!({"on": false, "max": 65536}), json!({"on": true}), json!({"on": true, "max": 0}), json!("on")] {
            assert_eq!(parse(Some(&off)), None, "{off}");
        }
        assert_eq!(parse(None), None, "a missing field means off");
    }

    #[test]
    fn content_within_the_limit_is_whole_and_a_cut_ends_on_a_character_boundary() {
        let mut rec = json!({"type": 2});
        with_content(&mut rec, b"abc", 1024);
        assert_eq!((rec["content"].as_str(), rec["content_truncated"].as_bool()), (Some("abc"), Some(false)));
        let max = json!({"type": 1, "content": "a", "content_truncated": true}).to_string().len() + 1;
        let mut rec = json!({"type": 1});
        with_content(&mut rec, "aé".as_bytes(), max);
        assert_eq!((rec["content"].as_str(), rec["content_truncated"].as_bool()), (Some("a"), Some(true)));
    }

    #[test]
    fn the_json_call_fits_the_limit_and_content_is_never_dropped() {
        // A control character is 6 bytes as a JSON escape: the encoded size counts, not the text.
        for (data, max) in [
            (vec![1u8; 100_000], 16 * 1024),
            ("é".repeat(600_000).into_bytes(), 1024 * 1024),
            (vec![1u8; 1024 * 1024], 2 * 1024 * 1024),
            // A server that sends more than 2 MiB: the device's own request limit still holds.
            (vec![1u8; 1024 * 1024], 5 * 1024 * 1024),
        ] {
            let limit = max.min(BODY_LIMIT);
            let mut rec = json!({"type": 1, "info": "{}"});
            with_content(&mut rec, &data, max);
            let len = rec.to_string().len();
            assert!(len <= limit && len > limit - 16, "{len} for a limit of {limit}");
            assert_eq!(rec["content_truncated"], true);
            assert!(rec.get("content_dropped").is_none());
        }
    }

    #[test]
    fn the_text_of_a_reply_comes_out_only_while_on() {
        let mut msg = Message::new();
        msg.set_clipboard_reply(ClipboardReply {
            seq: 1,
            clipboard: Some(Clipboard {
                compress: true,
                content: hbb_common::compress::compress(b"hello").into(),
                format: ClipboardFormat::Text.into(),
                ..Default::default()
            })
            .into(),
            ..Default::default()
        });
        set(Some(&json!({"on": false, "max": 10})));
        assert!(of_reply(&msg).is_empty());
        set(Some(&json!({"on": true, "max": 10})));
        assert_eq!(of_reply(&msg), b"hello".to_vec());
        set(None);
        assert!(of_reply(&msg).is_empty());
    }
}
