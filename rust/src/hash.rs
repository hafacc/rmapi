//! hashing, hex and base64

use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::DecodePaddingMode;
use base64::engine::general_purpose::{GeneralPurpose, NO_PAD, STANDARD};
use sha2::{Digest as _, Sha256};

/// the length of a SHA-256 as hex
pub(crate) const HASH_LEN: usize = 64;

/// `bytes` as lower-case hex
#[cfg(any(test, feature = "client"))]
pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const_hex::encode(bytes)
}

/// decode `hex` into `out`, returning whether every digit was lower-case hex
pub(crate) fn decode_hex(hex: &[u8], out: &mut [u8]) -> bool {
    const_hex::decode_to_slice(hex, out).is_ok() && !hex.iter().any(u8::is_ascii_uppercase)
}

/// the SHA-256 of `bytes`
pub(crate) fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// the SHA-256 of several byte runs end to end
pub(crate) fn sha256_parts<'part>(parts: impl IntoIterator<Item = &'part [u8]>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// standard base64 with padding
pub(crate) fn base64(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// decode url-safe base64, with or without padding
pub(crate) fn base64url_decode(text: &str) -> Option<Vec<u8>> {
    const URL_SAFE_EITHER: GeneralPurpose = GeneralPurpose::new(
        &URL_SAFE,
        NO_PAD.with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    URL_SAFE_EITHER.decode(text).ok()
}

#[cfg(test)]
mod tests {
    use super::{base64, base64url_decode, sha256, sha256_parts, to_hex};

    #[test]
    fn hashes_the_empty_string() {
        assert_eq!(
            to_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        );
    }

    #[test]
    fn hashes_parts_as_their_concatenation() {
        assert_eq!(
            sha256_parts([b"abc".as_slice(), b"def".as_slice()]),
            sha256(b"abcdef"),
        );
    }

    #[test]
    fn round_trips_hex() {
        let mut digest = [0u8; 32];
        assert!(super::decode_hex("ab".repeat(32).as_bytes(), &mut digest));
        assert!(!super::decode_hex("aB".repeat(32).as_bytes(), &mut digest));
        assert!(!super::decode_hex(
            format!("0x{}", "ab".repeat(31)).as_bytes(),
            &mut digest
        ));
    }

    #[test]
    fn encodes_base64_with_padding() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn decodes_url_safe_base64_with_or_without_padding() {
        for text in ["", "f", "fo", "foo", "foobar", "\u{fb}\u{ff}"] {
            let padded = base64(text.as_bytes()).replace('+', "-").replace('/', "_");
            assert_eq!(base64url_decode(&padded).unwrap(), text.as_bytes());
            let bare = padded.trim_end_matches('=');
            assert_eq!(base64url_decode(bare).unwrap(), text.as_bytes());
        }
        assert_eq!(base64url_decode("-_8").unwrap(), [0xfb, 0xff]);
        assert!(
            base64url_decode("+/8").is_none(),
            "not the url-safe alphabet"
        );
        assert!(
            base64url_decode("Zm9vY").is_none(),
            "no encoding is this long"
        );
    }
}
