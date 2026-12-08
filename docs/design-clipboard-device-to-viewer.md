# Design: Device → Viewer Clipboard Text on Request

**Status: implemented locally (clients and rustdesk-api); not released.**

## Goal

An administrator can allow viewers to copy text from the device to the viewer computer, for
example an error message to search for. The direction stays closed by default. When it is open,
text leaves the device only when someone pastes it on the viewer computer, the size can be
limited, and each transfer is in the audit log.

This is the reverse of [design-clipboard-on-request.md](design-clipboard-on-request.md)
(viewer → device) and uses the same messages and providers. The audit is
[design-clipboard-monitoring.md](design-clipboard-monitoring.md).

## Today

- `one-way-clipboard-redirection` is an upstream option (RustDesk, 2024-09). It is in
  `KEYS_BUILDIN_SETTINGS`, so only a signed `custom.txt` can set it, and `override-settings` and
  `default-settings` both go to `BUILTIN_SETTINGS`. A strategy push or `RustDesk2.toml` does not
  set it ([design-clipboard-direction.md](design-clipboard-direction.md)).
- Our `res/custom/rustdesk.json` sets it to `Y` in `override-settings`: the device never sends
  its clipboard.
- With `N` (stock builds), the device's clipboard service pushes each change to every viewer
  (`can_sub_clipboard_service`, `connection.rs`).
- The console policy ([rustdesk-api](https://github.com/crabamole/rustdesk-api) `policy.rs`) is
  global and pushes listed keys in the heartbeat. A key that is missing is not managed; `""`
  resets the device to its default; other values come from a fixed list per key. The device
  stores a pushed value as a normal option (`hbbs_http/sync.rs`).
- A normal option resolves in this order (`get_or`, `config.rs`): `override-settings` >
  the device's own options (where a pushed value goes) > `default-settings`.

## Design

### Policy

Two keys, both normal options (`KEYS_SETTINGS` in `libs/base`), both in the console policy:

| Key | Values | Not set |
|---|---|---|
| `one-way-clipboard-redirection` | `Y`, `N` | the installer's value; upstream default `N` |
| `clipboard-text-max-size` | `1K`, `4K`, `16K`, `64K`, `256K`, `1M`, `unlimited` | no limit, as upstream |

`clipboard-text-max-size` limits both directions: the viewer → device cut is in `docs/design-clipboard-on-request.md` (Rules).

- `one-way-clipboard-redirection` moves from `KEYS_BUILDIN_SETTINGS` to `KEYS_SETTINGS`, so it
  resolves in the normal order above. A pushed value replaces the installer default. An
  installer that keeps the key in `override-settings` wins over the server, as for every key.
- Our DC installer (`res/custom/rustdesk.json`, signed into `rustdesk.txt` with the custom-client
  key and checked with `verify.sh`) does not set the key, so both directions are open unless a
  policy or the device's own options close it. A device that stored `Y` before keeps it.
- The DC installer fixes `clipboard-text-max-size` = `4K` in `override-settings`: enough for an
  error message and its stack trace, about one function of source code per copy. A policy value
  has no effect on DC devices. The limit counts each copy; the clipboard audit rows show many
  cut copies in a row.
- Closing applies at once: the device stops sending offers, and it checks both keys at each
  request and gives an empty reply when the direction is closed. Opening applies to sessions that start after the change: the
  device decides at session start whether the session gets offers, as it decides the clipboard
  subscription today.
- The limit applies to both directions (see above).

### Flow with `N`

The device does not push. It uses the messages of viewer → device in the reverse direction:

1. The device's clipboard service sees a text change and sends `ClipboardOffer { seq,
   formats: [Text] }` to each viewer that may receive it. No text goes with the offer.
2. The native viewer places a lazy entry in its OS clipboard with the existing providers.
3. A program on the viewer computer reads the clipboard (a paste). The viewer sends
   `ClipboardRequest { seq, format: Text }`.
4. The device checks the policy and `seq`, reads its clipboard text at that moment, cuts it to
   the limit, and sends `ClipboardReply` with the original size in the new field
   `uint64 orig_size = 3`. A stale `seq` or a closed direction gives an empty
   reply.
5. The viewer writes the text to the waiting program.

Rules:

- Text only. RTF, HTML, images and files are not offered. The reasons are in `docs/design-clipboard-on-request.md` (Why the clipboard is plain text).
- The device does not offer text that came from a viewer (its own lazy entry, with the owner
  marker).
- The gates do not change: clipboard on, the connection's clipboard permission, keyboard
  permission.
- The cut is at a UTF-8 character boundary at or below the limit. Nothing is added to the text.

### Device

- `can_sub_clipboard_service` reads `one-way-clipboard-redirection` through `Config::get_option`
  instead of `get_builtin_option`.
- With `N`, the clipboard service sends offers instead of `Clipboard` messages. It reads the text
  where it reads it today (in `--server`, or through `--cm` on an installed Windows device).
- A new function in `src/server/lazy_clipboard/` answers requests: `seq`, policy, read, cut,
  reply. `connection.rs` gets a thin hook.

### Viewer

- **Native** (Windows, macOS, Linux X11): a viewer-side owner of the lazy entry, built on the
  providers in `src/server/lazy_clipboard/` (place the entry, call back on a read). The X11 and
  macOS providers call the device hub directly today, and the Windows provider can start once per
  process; a small change passes the read callback in, as `win.rs` does, so the viewer and the
  device use the same providers. It runs in the
  viewer process, as the user, so the Windows `--cm` path is not needed. The last offer from any
  session wins the viewer clipboard. The request goes to the session that sent it; when it closes,
  the entry goes.
- The viewer's clipboard listener already skips entries with the owner marker, so device text is
  not offered to another device.
- On a reply whose text is shorter than the original size, the session window shows the
  "Clipboard" dialog (type `custom-nook-nocancel-hasclose`), from the new translation key
  `clipboard_text_truncated_tip` followed by the limit: "Clipboard text was cut to the size
  limit: 4 KiB". The reply's `orig_size` tells the viewer.
- **Web**: not changed. It never requests, so it gets no device text.
- **Android, iOS, Wayland viewers**: no provider, no request, no text.

### Audit

The device writes one record per reply with text, `POST /api/audit/clipboard`, as for `type` 1:

| Field | Value |
|---|---|
| `type` | 2: device → viewer |
| `format` | `text` |
| `size` | bytes sent |
| `orig_size` | bytes on the device clipboard before the cut |
| `truncated` | `true` when the text was cut |

The text itself is not stored. The api-server adds the two columns to `audit_clipboard`, and the
console Clipboard tab shows the direction, the size and the truncation.

### api-server

- `policy.rs`: the two keys with their labels and values.
- `audit_clipboard`: `orig_size`, `truncated`; `POST /api/audit/clipboard` accepts `type` 2.
- `docs/audit-api-spec.md`: the new fields.

## Errors

- Timeout or closed session during a request: the viewer program gets empty data, as in
  viewer → device.
- The direction closed between offer and request: empty reply, no record.
- The device cannot read its clipboard: empty reply, a throttled warning in the log, no record.

## Limits

- The web viewer cannot copy text from the device, even with `N`. Use the native viewer.
- Android, iOS and Wayland viewers cannot copy text from the device.
- A viewer older than this release gets no device text with `N`.
- Opening the direction does not reach sessions that are already open; they need a reconnect.
- A pushed `""` (console "reset") is stored by the device because `default-settings` has a value;
  the device reads `""` for `one-way-clipboard-redirection` as the installer value, not as `N`.
- A pushed value stays on the device, also after a restart. When the console sets a key back to
  "not set", devices keep the last value; "reset" (`""`) returns them to the installer value.
- A local administrator on the device can change the options file. This applies to every policy
  key.
- The truncation dialog shows in the session window. When the user pastes in another program,
  they see it only when they return.
- On a macOS viewer, the paste waits on the main thread for the device's reply, up to 2 s. The
  viewer window does not respond during the wait.
- Device text on the viewer cannot be pasted into another device.
- A background clipboard reader on the viewer computer (a clipboard manager) reads the entry at
  once, so the transfer is eager there. The audit records it.
- An Android device build would still push clipboard text with `N`: the Android clipboard service
  is unchanged. We ship no Android device build, and stock Android builds ignore the pushed option.
- A reply that reaches the viewer after its timeout is still in the audit log as sent.

## Regression Surface

- `keys.rs`: the option moves to `KEYS_SETTINGS`. With our installer at `default-settings` = `Y`
  and no server value, the device behaves as today.
- `connection.rs`: the one-way check reads the normal option.
- Clipboard service: with `N`, offers instead of pushes. With `Y`, not changed.
- Viewer: a new lazy entry owner; the viewer → device path does not change.
- Providers (`x11.rs`, `mac.rs`, `win.rs`): the read callback becomes a parameter. The device
  passes the same function it calls today.
- `message.proto`: `ClipboardReply` gets `orig_size`; older peers ignore it.

## Version Pairing

Clients (next release) and rustdesk-api (next release). An older api-server does not list the
keys, so the direction stays as the installer sets it. An older api-server stores `type` 2
records without `orig_size` and `truncated`.

## Testing

- Rust unit: the option order (override > pushed > default); the cut at a character boundary;
  `orig_size` and `truncated`; an empty reply when closed or stale.
- api-server: the keys and values are validated; a `type` 2 record with the new fields is stored
  and listed.
- e2e: the console sets `N`; text copied on the Ubuntu VM is pasted on a native viewer; the device
  logs the request only at paste; the audit gets a `type` 2 record. With `4K` and 5 KiB of text,
  the paste gives 4 KiB, the dialog shows, the record has `truncated`. With "not set", nothing
  reaches the viewer. The native matrix runs it on Windows, Linux and macOS.
