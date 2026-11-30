//! The viewer's side of device → viewer clipboard text on request
//! (docs/design-clipboard-device-to-viewer.md): a device's offer places a lazy entry on the local
//! clipboard; a local read requests the text from the session that offered last.
use crate::{
    client::Data,
    server::lazy_clipboard::{start_viewer_provider, Provider},
};
use base::message_proto::{ClipboardFormat, ClipboardOffer, ClipboardReply, ClipboardRequest, Message};
use hbb_common::{compress::decompress, tokio::sync::mpsc::UnboundedSender};
use std::{
    sync::{mpsc, Arc, Mutex, OnceLock},
    time::Duration,
};

/// How long a program on the viewer computer waits for the device's text.
#[cfg(not(target_os = "macos"))]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// macOS asks for the data on the viewer's main thread.
#[cfg(target_os = "macos")]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(2);

type SessionTx = UnboundedSender<Data>;

struct Offer {
    seq: u32,
    session: SessionTx,
}

struct Waiter {
    id: u64,
    seq: u32,
    session: SessionTx,
    tx: mpsc::Sender<Vec<u8>>,
}

struct Pending {
    id: u64,
    rx: mpsc::Receiver<Vec<u8>>,
    session: SessionTx,
    msg: Message,
}

struct Hub {
    provider: Box<dyn Provider>,
    offer: Option<Offer>,
    waiters: Vec<Waiter>,
    next_id: u64,
}

impl Hub {
    fn new(provider: Box<dyn Provider>) -> Self {
        Self { provider, offer: None, waiters: Vec::new(), next_id: 0 }
    }

    fn offer(&mut self, session: &SessionTx, offer: ClipboardOffer) {
        if !offer.formats.iter().any(|f| f.enum_value() == Ok(ClipboardFormat::Text)) {
            self.clear_if_owner(session);
            return;
        }
        match self.provider.place(&[ClipboardFormat::Text]) {
            Ok(()) => self.offer = Some(Offer { seq: offer.seq, session: session.clone() }),
            Err(e) => {
                hbb_common::throttled_log!(
                    Duration::from_secs(60),
                    error,
                    "viewer clipboard: failed to place the entry: {}",
                    e
                );
                self.offer = None;
            }
        }
    }

    fn clear_if_owner(&mut self, session: &SessionTx) {
        if self.offer.as_ref().map_or(false, |o| o.session.same_channel(session)) {
            self.offer = None;
            self.provider.clear();
        }
    }

    fn request(&mut self) -> Option<Pending> {
        let offer = self.offer.as_ref()?;
        self.next_id += 1;
        let (tx, rx) = mpsc::channel();
        self.waiters.push(Waiter { id: self.next_id, seq: offer.seq, session: offer.session.clone(), tx });
        let mut msg = Message::new();
        msg.set_clipboard_request(ClipboardRequest {
            seq: offer.seq,
            format: ClipboardFormat::Text.into(),
            ..Default::default()
        });
        Some(Pending { id: self.next_id, rx, session: offer.session.clone(), msg })
    }

    /// Hands the text to the waiting reader; `Some(bytes)` when the device cut it.
    fn reply(&mut self, session: &SessionTx, reply: ClipboardReply) -> Option<usize> {
        let i = self
            .waiters
            .iter()
            .position(|w| w.seq == reply.seq && w.session.same_channel(session))?;
        let waiter = self.waiters.remove(i);
        let clipboard = reply.clipboard.unwrap_or_default();
        let text = if clipboard.compress {
            decompress(&clipboard.content)
        } else {
            clipboard.content.to_vec()
        };
        let size = text.len();
        waiter.tx.send(text).ok();
        (size > 0 && reply.orig_size > size as u64).then_some(size)
    }

    fn forget(&mut self, id: u64) {
        self.waiters.retain(|w| w.id != id);
    }

    fn close(&mut self, session: &SessionTx) {
        self.waiters.retain(|w| !w.session.same_channel(session));
        self.clear_if_owner(session);
    }
}

/// Started at the first offer, so a viewer that never gets one starts no provider.
static HUB: OnceLock<Mutex<Option<Hub>>> = OnceLock::new();

pub fn on_offer(session: &SessionTx, offer: ClipboardOffer) {
    let hub = HUB.get_or_init(|| Mutex::new(start_viewer_provider(Arc::new(fetch)).map(Hub::new)));
    if let Some(hub) = hub.lock().unwrap().as_mut() {
        hub.offer(session, offer);
    }
}

/// `Some(bytes)` when the reply's text was cut by the device's size limit.
pub fn on_reply(session: &SessionTx, reply: ClipboardReply) -> Option<usize> {
    HUB.get()?.lock().unwrap().as_mut()?.reply(session, reply)
}

pub fn on_close(session: &SessionTx) {
    if let Some(hub) = HUB.get() {
        if let Some(hub) = hub.lock().unwrap().as_mut() {
            hub.close(session);
        }
    }
}

/// The msgbox text for text cut to `size` bytes; the client joins the translated tip and the rest.
pub fn truncated_tip(size: usize) -> String {
    format!("clipboard_text_truncated_tip {} KiB", (size + 1023) / 1024)
}

/// The device's text, requested when a program on this computer reads the entry. Blocks for up to
/// `REQUEST_TIMEOUT`; `None` without an offer, on a timeout or on an empty reply.
fn fetch(format: ClipboardFormat) -> Option<Vec<u8>> {
    if format != ClipboardFormat::Text {
        return None;
    }
    let pending = HUB.get()?.lock().unwrap().as_mut()?.request()?;
    if pending.session.send(Data::Message(pending.msg)).is_err() {
        forget(pending.id);
        return None;
    }
    match pending.rx.recv_timeout(REQUEST_TIMEOUT) {
        Ok(text) => (!text.is_empty()).then_some(text),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            hbb_common::throttled_log!(
                Duration::from_secs(60),
                warn,
                "viewer clipboard: no reply within {:?}",
                REQUEST_TIMEOUT
            );
            forget(pending.id);
            None
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => None,
    }
}

fn forget(id: u64) {
    if let Some(hub) = HUB.get() {
        if let Some(hub) = hub.lock().unwrap().as_mut() {
            hub.forget(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{message, Clipboard};
    use hbb_common::{protobuf::MessageField, tokio::sync::mpsc::unbounded_channel};

    struct Fake(Arc<Mutex<usize>>);

    impl Provider for Fake {
        fn place(&mut self, _: &[ClipboardFormat]) -> hbb_common::ResultType<()> {
            Ok(())
        }
        fn clear(&mut self) {
            *self.0.lock().unwrap() += 1;
        }
    }

    fn fake_hub() -> (Hub, Arc<Mutex<usize>>) {
        let cleared = Arc::new(Mutex::new(0));
        (Hub::new(Box::new(Fake(cleared.clone()))), cleared)
    }

    fn text_offer(seq: u32) -> ClipboardOffer {
        ClipboardOffer { seq, formats: vec![ClipboardFormat::Text.into()], ..Default::default() }
    }

    fn text_reply(seq: u32, text: &[u8], orig_size: u64) -> ClipboardReply {
        ClipboardReply {
            seq,
            clipboard: MessageField::some(Clipboard {
                content: text.to_vec().into(),
                format: ClipboardFormat::Text.into(),
                ..Default::default()
            }),
            orig_size,
            ..Default::default()
        }
    }

    #[test]
    fn the_last_offer_from_any_session_gets_the_request() {
        let (mut hub, _) = fake_hub();
        let (a, _a_rx) = unbounded_channel();
        let (b, _b_rx) = unbounded_channel();
        hub.offer(&a, text_offer(1));
        hub.offer(&b, text_offer(2));
        let pending = hub.request().unwrap();
        assert!(pending.session.same_channel(&b));
        assert!(matches!(pending.msg.union, Some(message::Union::ClipboardRequest(ref r)) if r.seq == 2));
    }

    #[test]
    fn the_reply_reaches_the_reader_and_reports_a_cut() {
        let (mut hub, _) = fake_hub();
        let (s, _rx) = unbounded_channel();
        hub.offer(&s, text_offer(3));
        let cut = hub.request().unwrap();
        assert_eq!(hub.reply(&s, text_reply(3, &[b'x'; 4096], 5120)), Some(4096));
        assert_eq!(cut.rx.try_recv().unwrap().len(), 4096);
        let whole = hub.request().unwrap();
        assert_eq!(hub.reply(&s, text_reply(3, b"hi", 2)), None);
        assert_eq!(whole.rx.try_recv().unwrap(), b"hi".to_vec());
    }

    #[test]
    fn a_reply_from_another_session_or_offer_is_dropped() {
        let (mut hub, _) = fake_hub();
        let (s, _rx) = unbounded_channel();
        let (other, _other_rx) = unbounded_channel();
        hub.offer(&s, text_offer(4));
        let pending = hub.request().unwrap();
        assert_eq!(hub.reply(&other, text_reply(4, &[b'x'; 10], 20)), None);
        assert_eq!(hub.reply(&s, text_reply(5, &[b'x'; 10], 20)), None);
        assert!(pending.rx.try_recv().is_err());
    }

    #[test]
    fn closing_the_offering_session_clears_the_entry() {
        let (mut hub, cleared) = fake_hub();
        let (a, _a_rx) = unbounded_channel();
        let (b, _b_rx) = unbounded_channel();
        hub.offer(&a, text_offer(1));
        hub.close(&b);
        assert_eq!(*cleared.lock().unwrap(), 0);
        let pending = hub.request().unwrap();
        hub.close(&a);
        assert_eq!(*cleared.lock().unwrap(), 1);
        assert!(hub.request().is_none());
        assert!(matches!(pending.rx.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
    }

    #[test]
    fn the_truncation_tip_names_the_limit_in_kib() {
        assert_eq!(truncated_tip(4093), "clipboard_text_truncated_tip 4 KiB");
        assert_eq!(truncated_tip(4096), "clipboard_text_truncated_tip 4 KiB");
        assert_eq!(truncated_tip(1 << 20), "clipboard_text_truncated_tip 1024 KiB");
    }
}
