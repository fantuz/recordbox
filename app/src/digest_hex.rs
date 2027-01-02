//! Lower-case hexadecimal for digest output. The RustCrypto 0.11 digests (sha2, md-5, hmac) return
//! `hybrid_array::Array`, which no longer implements `LowerHex`, so `format!("{:x}", ...)` is gone.
//! Every stored hash (rekordbox writeback stamps, STEMS cache keys, import cache folders, MIDI CSV
//! identities) keeps exactly the text `{:x}` produced: two lower-case digits per byte, no separator.

use std::fmt::Write as _;

/// `bytes` as lower-case hex, two digits per byte.
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::hex_lower;

    #[test]
    fn matches_the_digest_text_stored_before_the_0_11_digests() {
        // FIPS 180-2 / RFC 1321 test vectors, as `format!("{:x}", ...)` printed them with sha2/md-5 0.10.
        let sha256_abc = [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad,
        ];
        assert_eq!(
            hex_lower(&sha256_abc),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let md5_abc = [
            0x90, 0x01, 0x50, 0x98, 0x3c, 0xd2, 0x4f, 0xb0, 0xd6, 0x96, 0x3f, 0x7d, 0x28, 0xe1,
            0x7f, 0x72,
        ];
        assert_eq!(hex_lower(&md5_abc), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(hex_lower(&[]), "");
        assert_eq!(hex_lower(&[0x00, 0x0f, 0xf0]), "000ff0");
    }
}
