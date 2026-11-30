//! Device → viewer clipboard text on request (docs/design-clipboard-device-to-viewer.md): a viewer
//! asks for the device's text when a program on the viewer computer reads its clipboard; the device
//! reads it then and cuts it to `clipboard-text-max-size`.
use crate::clipboard::clipboard_listener;
use base::{
    config::keys,
    message_proto::{message, Clipboard, ClipboardFormat, ClipboardOffer, ClipboardReply, ClipboardRequest, Message},
};
use hbb_common::{
    compress::{compress as compress_func, decompress},
    config::Config,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// The audit `type` of text sent to a viewer (`FileAuditType` has 0 and 1).
pub const AUDIT_TYPE: i8 = 2;

/// The sizes of the text sent for one request, for the audit record.
#[derive(Debug, PartialEq)]
pub struct Sent {
    pub size: usize,
    pub orig_size: usize,
}

/// One clipboard read in flight per connection: the read blocks, and a viewer sends requests at any
/// rate. The flag clears when the guard drops.
pub struct Reading(Arc<AtomicBool>);

impl Reading {
    /// `None` while another read for the same flag runs.
    pub fn start(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).ok()?;
        Some(Self(flag.clone()))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The offer number: it changes with every change of the device clipboard.
fn seq() -> u32 {
    clipboard_listener::current_generation() as u32
}

/// Bytes allowed by `clipboard-text-max-size`; `None` (no limit) when not set, `unlimited` or unknown.
pub fn max_size(value: &str) -> Option<usize> {
    const K: usize = 1024;
    match value {
        "1K" => Some(K),
        "4K" => Some(4 * K),
        "16K" => Some(16 * K),
        "64K" => Some(64 * K),
        "256K" => Some(256 * K),
        "1M" => Some(K * K),
        _ => None,
    }
}

/// The longest prefix of `text` within `max` bytes that ends on a character boundary.
pub fn cut(text: &str, max: Option<usize>) -> &str {
    let Some(mut end) = max.filter(|m| *m < text.len()) else {
        return text;
    };
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The `Text` entry of a clipboard message the service read.
fn text_of(msg: &Message) -> Option<String> {
    let clipboards: Vec<&Clipboard> = match &msg.union {
        Some(message::Union::Clipboard(c)) => vec![c],
        Some(message::Union::MultiClipboards(m)) => m.clipboards.iter().collect(),
        _ => vec![],
    };
    let c = clipboards
        .into_iter()
        .find(|c| c.format.enum_value() == Ok(ClipboardFormat::Text))?;
    let bytes = if c.compress { decompress(&c.content) } else { c.content.to_vec() };
    String::from_utf8(bytes).ok()
}

/// The offer for a clipboard message the service read: `Text` only, without the text. `None` when
/// it holds no text; the owner marker of a viewer's entry already made the read empty.
pub fn offer_for(msg: &Message) -> Option<Message> {
    text_of(msg).filter(|t| !t.is_empty())?;
    let mut offer = Message::new();
    offer.set_clipboard_offer(ClipboardOffer {
        seq: seq(),
        formats: vec![ClipboardFormat::Text.into()],
        ..Default::default()
    });
    Some(offer)
}

/// The reply to a viewer's request. The text goes only when the direction is `open`, the request is
/// for the current offer and the clipboard holds text; otherwise the reply is empty and there is no
/// record. Blocks while it reads the clipboard.
pub fn answer(req: &ClipboardRequest, open: bool) -> (Message, Option<Sent>) {
    hbb_common::throttled_log!(Duration::from_secs(1), info, "clipboard to viewer: request");
    let current = req.seq == seq() && req.format.enum_value() == Ok(ClipboardFormat::Text);
    let text = if open && current { read() } else { None };
    let max = max_size(&Config::get_option(keys::OPTION_CLIPBOARD_TEXT_MAX_SIZE));
    reply(req.seq, text.as_deref().unwrap_or_default(), max)
}

fn read() -> Option<String> {
    let text = crate::server::clipboard_service::read_clipboard_msg().and_then(|m| text_of(&m));
    if text.is_none() {
        hbb_common::throttled_log!(
            Duration::from_secs(60),
            warn,
            "clipboard to viewer: no text to send"
        );
    }
    text
}

fn reply(seq: u32, text: &str, max: Option<usize>) -> (Message, Option<Sent>) {
    let sent = cut(text, max).as_bytes();
    let compressed = compress_func(sent);
    let compress = compressed.len() < sent.len();
    let mut msg = Message::new();
    msg.set_clipboard_reply(ClipboardReply {
        seq,
        clipboard: Some(Clipboard {
            compress,
            content: if compress { compressed } else { sent.to_vec() }.into(),
            format: ClipboardFormat::Text.into(),
            ..Default::default()
        })
        .into(),
        orig_size: text.len() as u64,
        ..Default::default()
    });
    let record = (!sent.is_empty()).then(|| Sent { size: sent.len(), orig_size: text.len() });
    (msg, record)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply_of(msg: &Message) -> &ClipboardReply {
        match &msg.union {
            Some(message::Union::ClipboardReply(r)) => r,
            _ => panic!("not a reply"),
        }
    }

    fn content(r: &ClipboardReply) -> Vec<u8> {
        if r.clipboard.compress {
            decompress(&r.clipboard.content)
        } else {
            r.clipboard.content.to_vec()
        }
    }

    #[test]
    fn the_size_limit_reads_each_value() {
        assert_eq!(max_size("1K"), Some(1024));
        assert_eq!(max_size("4K"), Some(4096));
        assert_eq!(max_size("1M"), Some(1 << 20));
        for v in ["", "unlimited", "2K"] {
            assert_eq!(max_size(v), None, "{v}");
        }
    }

    #[test]
    fn the_cut_ends_on_a_character_boundary() {
        assert_eq!(cut("aé", Some(2)), "a");
        assert_eq!(cut("abcde", Some(4)), "abcd");
        assert_eq!(cut("abc", Some(4)), "abc");
        assert_eq!(cut("abc", None), "abc");
    }

    #[test]
    fn a_cut_reply_carries_the_original_size_and_a_record() {
        let (msg, sent) = reply(7, &"x".repeat(5120), Some(4096));
        let r = reply_of(&msg);
        assert_eq!((r.seq, r.orig_size), (7, 5120));
        assert_eq!(content(r), "x".repeat(4096).into_bytes());
        assert_eq!(sent, Some(Sent { size: 4096, orig_size: 5120 }));
        assert_eq!(reply(7, "hi", None).1, Some(Sent { size: 2, orig_size: 2 }));
    }

    #[test]
    fn a_second_read_on_a_connection_waits_for_the_first_to_end() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = Reading::start(&flag);
        assert!(first.is_some());
        assert!(Reading::start(&flag).is_none());
        drop(first);
        assert!(Reading::start(&flag).is_some());
    }

    #[test]
    fn a_closed_or_stale_request_gets_an_empty_reply_and_no_record() {
        let current = ClipboardRequest { seq: seq(), format: ClipboardFormat::Text.into(), ..Default::default() };
        let stale = ClipboardRequest { seq: seq().wrapping_add(1), ..current.clone() };
        for (req, open) in [(&current, false), (&stale, true)] {
            let (msg, sent) = answer(req, open);
            assert!(reply_of(&msg).clipboard.content.is_empty());
            assert_eq!(sent, None);
        }
    }

    #[test]
    fn an_offer_names_text_only() {
        use base::message_proto::MultiClipboards;
        let text = Clipboard { content: b"abc".to_vec().into(), format: ClipboardFormat::Text.into(), ..Default::default() };
        let image = Clipboard { content: vec![1, 2].into(), format: ClipboardFormat::ImagePng.into(), ..Default::default() };
        let mut msg = Message::new();
        msg.set_multi_clipboards(MultiClipboards { clipboards: vec![text, image.clone()], ..Default::default() });
        let Some(Some(message::Union::ClipboardOffer(offer))) = offer_for(&msg).map(|m| m.union) else {
            panic!("no offer");
        };
        assert_eq!((offer.seq, offer.formats), (seq(), vec![ClipboardFormat::Text.into()]));
        let mut images = Message::new();
        images.set_multi_clipboards(MultiClipboards { clipboards: vec![image], ..Default::default() });
        assert!(offer_for(&images).is_none());
    }
}
