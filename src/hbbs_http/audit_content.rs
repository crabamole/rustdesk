//! Clipboard text for the api-server's audit export (rustdesk-api docs/design-audit-export.md):
//! the heartbeat says whether to send it and its cap; the clipboard audit call carries it.
#![cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
use base::message_proto::{message, Message};
use hbb_common::compress::decompress;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The api-server's JSON body limit.
const BODY_LIMIT: usize = 2 * 1024 * 1024;

/// Content cap in bytes from the last heartbeat; 0 while off.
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

fn with_content(record: &mut Value, data: &[u8], max: usize) {
    if data.is_empty() {
        return;
    }
    let text = String::from_utf8_lossy(data);
    let sent = cut(&text, max);
    record["content"] = json!(sent);
    record["content_truncated"] = json!(sent.len() < text.len());
    if record.to_string().len() > BODY_LIMIT {
        if let Some(fields) = record.as_object_mut() {
            fields.remove("content");
            fields.remove("content_truncated");
        }
        record["content_dropped"] = json!(true);
    }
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
    fn content_is_cut_at_a_character_boundary() {
        let mut rec = json!({"type": 1});
        with_content(&mut rec, "aé".as_bytes(), 2);
        assert_eq!((rec["content"].as_str(), rec["content_truncated"].as_bool()), (Some("a"), Some(true)));
        let mut rec = json!({"type": 2});
        with_content(&mut rec, b"abc", 3);
        assert_eq!((rec["content"].as_str(), rec["content_truncated"].as_bool()), (Some("abc"), Some(false)));
    }

    #[test]
    fn content_over_the_request_limit_is_dropped() {
        // 1 MiB of control characters is 6 MiB as JSON escapes.
        let mut rec = json!({"type": 1});
        with_content(&mut rec, &vec![1u8; 1024 * 1024], 1024 * 1024);
        assert!(rec.get("content").is_none() && rec.get("content_truncated").is_none());
        assert_eq!(rec["content_dropped"], true);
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
