//! The bytes Windows apps expect for each text format.

/// CF_UNICODETEXT: UTF-16LE with a terminating NUL.
pub fn utf16_text(utf8: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(utf8)
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_nul_terminated_utf16() {
        assert_eq!(utf16_text("hé".as_bytes()), vec![0x68, 0, 0xe9, 0, 0, 0]);
    }

}
