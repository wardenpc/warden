//! Catalogue integrity: SHA-256 of shard files and the ECDSA P-256 signature
//! over index.json, both through Windows CNG (bcrypt.dll), so no extra crates.
//! Nothing here reads files or talks to the network.

use windows_sys::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptVerifySignature, BCRYPT_ALG_HANDLE, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALGORITHM, BCRYPT_KEY_HANDLE,
};

/// The production catalogue key: a CNG `BCRYPT_ECCPUBLIC_BLOB` (ECS1, P-256),
/// base64. Its private half is kept by the maintainer (DPAPI-protected, never in
/// the repo); `tools/catalogue/build-index.ps1` signs with it. Test keys are
/// generated inside tests and are never accepted by this key.
pub const PRODUCTION_KEY_B64: &str =
    "RUNTMSAAAACtlR2+h+Lxs2/VBcDaAxlb2XwdrwK00SnVVaSOhSWg4mByML3OhOBq4Pgty9OGnY8MXqD01gn4XHPrjPEuLJ2i";

/// An ECDSA P-256 signature: r and s, 32 bytes each (IEEE P1363).
pub const SIGNATURE_LEN: usize = 64;

/// Standard base64 (RFC 4648, with padding). Whitespace is ignored, so a
/// signature file with a trailing newline reads the same.
pub fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(clean.len() / 4 * 3);
    let chunks = clean.chunks(4).count();
    for (n, chunk) in clean.chunks(4).enumerate() {
        let pad = chunk.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 || (pad > 0 && n + 1 != chunks) {
            return None;
        }
        let mut acc = 0u32;
        for &c in &chunk[..4 - pad] {
            acc = acc << 6 | val(c)?;
        }
        acc <<= 6 * pad as u32;
        let bytes = [(acc >> 16) as u8, (acc >> 8) as u8, acc as u8];
        out.extend_from_slice(&bytes[..3 - pad]);
    }
    Some(out)
}

/// SHA-256 as lowercase hex.
pub fn sha256_hex(data: &[u8]) -> Result<String, String> {
    let mut h = crate::ident::Sha256::new()?;
    h.update(data)?;
    Ok(h.finish()?.iter().map(|b| format!("{b:02x}")).collect())
}

fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    let mut h = crate::ident::Sha256::new()?;
    h.update(data)?;
    h.finish()
}

struct Alg(BCRYPT_ALG_HANDLE);
impl Drop for Alg {
    fn drop(&mut self) {
        // SAFETY: opened by BCryptOpenAlgorithmProvider and closed once.
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

struct Key(BCRYPT_KEY_HANDLE);
impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: imported by BCryptImportKeyPair and destroyed once.
        unsafe { BCryptDestroyKey(self.0) };
    }
}

/// True only when `signature` (64 bytes, r||s) is a valid ECDSA P-256
/// signature by `public_blob` (a `BCRYPT_ECCPUBLIC_BLOB`) over SHA-256 of
/// `message`. Any malformed input is simply "not valid".
pub fn verify(public_blob: &[u8], message: &[u8], signature: &[u8]) -> bool {
    // ECS1 magic, key length 32, then X and Y.
    if public_blob.len() != 8 + 64 || &public_blob[..8] != b"ECS1\x20\0\0\0" || signature.len() != SIGNATURE_LEN {
        return false;
    }
    let Ok(digest) = sha256(message) else { return false };
    let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
    // SAFETY: valid out-pointer; the algorithm id is a static wide string.
    if unsafe { BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDSA_P256_ALGORITHM, std::ptr::null(), 0) } < 0 {
        return false;
    }
    let alg = Alg(alg);
    let mut key: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
    // SAFETY: the blob buffer is valid for its length; `key` is an out-pointer.
    let st = unsafe {
        BCryptImportKeyPair(
            alg.0,
            std::ptr::null_mut(),
            BCRYPT_ECCPUBLIC_BLOB,
            &mut key,
            public_blob.as_ptr(),
            public_blob.len() as u32,
            0,
        )
    };
    if st < 0 {
        return false;
    }
    let key = Key(key);
    // SAFETY: digest and signature buffers are valid for the lengths given.
    let st = unsafe {
        BCryptVerifySignature(
            key.0,
            std::ptr::null(),
            digest.as_ptr(),
            digest.len() as u32,
            signature.as_ptr(),
            signature.len() as u32,
            0,
        )
    };
    st == 0
}

/// The most signatures a signature file may hold.
pub const MAX_SIGNATURES: usize = 4;

/// `verify` with the production key and a signature file: one base64
/// signature per line (blank lines ignored, at most [`MAX_SIGNATURES`]). The
/// index is valid when any line is a valid signature of it. A published
/// `index.sig` holds the new release's signature and the previous one's while
/// a release goes live, so a CDN that briefly serves the previous
/// `index.json` with the new `index.sig` still gives a verifiable pair
/// (docs/design/v0.8-knowledge-catalogue.md, "Production hosting on
/// Cloudflare R2"). Every line is checked against the same key, so extra
/// lines never widen what is accepted.
pub fn verify_index(public_key_b64: &str, index: &[u8], sig_file: &[u8]) -> bool {
    let (Some(key), Ok(text)) = (base64_decode(public_key_b64), std::str::from_utf8(sig_file)) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() || lines.len() > MAX_SIGNATURES {
        return false;
    }
    lines.iter().any(|l| base64_decode(l).is_some_and(|sig| verify(&key, index, &sig)))
}

/// Throwaway signing keys for tests only: generated in memory with CNG,
/// never written anywhere, never the production key.
#[cfg(test)]
pub mod test_key {
    use super::*;
    use windows_sys::Win32::Security::Cryptography::{
        BCryptExportKey, BCryptFinalizeKeyPair, BCryptGenerateKeyPair, BCryptSignHash,
    };

    pub struct TestKey {
        _alg: Alg,
        key: Key,
    }

    impl TestKey {
        pub fn generate() -> TestKey {
            let mut alg: BCRYPT_ALG_HANDLE = std::ptr::null_mut();
            let mut key: BCRYPT_KEY_HANDLE = std::ptr::null_mut();
            // SAFETY: out-pointers are valid; handles are wrapped for cleanup.
            unsafe {
                assert!(BCryptOpenAlgorithmProvider(&mut alg, BCRYPT_ECDSA_P256_ALGORITHM, std::ptr::null(), 0) >= 0);
                let alg = Alg(alg);
                assert!(BCryptGenerateKeyPair(alg.0, &mut key, 256, 0) >= 0);
                assert!(BCryptFinalizeKeyPair(key, 0) >= 0);
                TestKey { _alg: alg, key: Key(key) }
            }
        }

        /// The public half as base64, like `PRODUCTION_KEY_B64`.
        pub fn public_b64(&self) -> String {
            let mut buf = [0u8; 72];
            let mut len = 0u32;
            // SAFETY: buffer is large enough for a P-256 public blob.
            let st = unsafe {
                BCryptExportKey(
                    self.key.0,
                    std::ptr::null_mut(),
                    BCRYPT_ECCPUBLIC_BLOB,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut len,
                    0,
                )
            };
            assert!(st >= 0 && len == 72);
            base64_encode(&buf)
        }

        /// A signature file (base64 of r||s) over `message`.
        pub fn sign(&self, message: &[u8]) -> Vec<u8> {
            let digest = sha256(message).unwrap();
            let mut sig = [0u8; 64];
            let mut len = 0u32;
            // SAFETY: buffers are valid for the lengths given.
            let st = unsafe {
                BCryptSignHash(self.key.0, std::ptr::null(), digest.as_ptr(), 32, sig.as_mut_ptr(), 64, &mut len, 0)
            };
            assert!(st >= 0 && len == 64);
            format!("{}\n", base64_encode(&sig)).into_bytes()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_key::TestKey;
    use super::*;

    #[test]
    fn base64_round_trips_and_rejects_garbage() {
        for s in ["", "f", "fo", "foo", "foob", "fooba", "foobar"] {
            assert_eq!(base64_decode(&base64_encode(s.as_bytes())).unwrap(), s.as_bytes());
        }
        assert_eq!(base64_decode("Zm9v\r\n").unwrap(), b"foo");
        for bad in ["Zm9", "Zm9v!", "Z===", "Zg==Zm9v", "Zm9v=", "===="] {
            assert!(base64_decode(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_production_key_is_a_p256_public_blob() {
        let blob = base64_decode(PRODUCTION_KEY_B64).unwrap();
        assert_eq!(blob.len(), 72);
        assert_eq!(&blob[..8], b"ECS1\x20\0\0\0");
    }

    #[test]
    fn signatures_verify_only_with_their_key_and_message() {
        let k = TestKey::generate();
        let msg = br#"{"schema":1,"version":2}"#;
        let sig = k.sign(msg);
        assert!(verify_index(&k.public_b64(), msg, &sig));
        assert!(!verify_index(&k.public_b64(), b"{\"schema\":1,\"version\":3}", &sig), "other message");
        assert!(!verify_index(&TestKey::generate().public_b64(), msg, &sig), "other key");
        assert!(!verify_index(PRODUCTION_KEY_B64, msg, &sig), "the production key never accepts a test signature");
        assert!(!verify_index(&k.public_b64(), msg, b"not base64"));
        assert!(!verify_index(&k.public_b64(), msg, b""));
        let mut flipped = base64_decode(std::str::from_utf8(&sig).unwrap()).unwrap();
        flipped[10] ^= 1;
        let flipped = base64_encode(&flipped);
        assert!(!verify_index(&k.public_b64(), msg, flipped.as_bytes()));
    }

    #[test]
    fn a_signature_file_may_carry_the_previous_release_signature_too() {
        let k = TestKey::generate();
        let (old, new) = (br#"{"version":2}"#, br#"{"version":3}"#);
        let both = [k.sign(new), k.sign(old)].concat();
        assert!(verify_index(&k.public_b64(), new, &both));
        assert!(verify_index(&k.public_b64(), old, &both), "a CDN still serving the old index");
        assert!(!verify_index(&k.public_b64(), br#"{"version":4}"#, &both));
        // Another key's line never helps, in any position.
        let other = TestKey::generate();
        let mixed = [other.sign(br#"{"version":9}"#), k.sign(new)].concat();
        assert!(!verify_index(&k.public_b64(), br#"{"version":9}"#, &mixed));
        assert!(verify_index(&k.public_b64(), new, &mixed));
        // Blank lines and CRLF are fine; more than MAX_SIGNATURES lines is not.
        let crlf = format!("\r\n{}\r\n\r\n", String::from_utf8(k.sign(new)).unwrap().trim());
        assert!(verify_index(&k.public_b64(), new, crlf.as_bytes()));
        let many = std::iter::repeat_n(k.sign(new), MAX_SIGNATURES + 1).collect::<Vec<_>>().concat();
        assert!(!verify_index(&k.public_b64(), new, &many));
        assert!(!verify_index(&k.public_b64(), new, b"\n\n"));
    }

    #[test]
    fn sha256_hex_matches_the_known_answer() {
        assert_eq!(sha256_hex(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

/// Standard base64 with padding (tests: signature files and public keys).
#[cfg(test)]
pub fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Property tests (security review before 1.0): the signature envelope
/// accepts exactly the signed bytes and never panics on anything else.
#[cfg(test)]
mod proptests {
    use super::test_key::TestKey;
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        #[test]
        fn base64_round_trips(data in proptest::collection::vec(any::<u8>(), 0..200)) {
            prop_assert_eq!(base64_decode(&base64_encode(&data)).unwrap(), data);
        }

        #[test]
        fn any_text_decodes_or_is_refused(text in "(?s).{0,200}") {
            if let Some(d) = base64_decode(&text) {
                prop_assert_eq!(base64_encode(&d).len(), text.bytes().filter(|b| !b.is_ascii_whitespace()).count());
            }
        }

        /// Random signature files never verify with the production key.
        #[test]
        fn random_signature_files_are_refused(
            index in proptest::collection::vec(any::<u8>(), 0..128),
            sig in prop_oneof![
                proptest::collection::vec(any::<u8>(), 0..300),
                proptest::collection::vec(any::<u8>(), 64).prop_map(|s| base64_encode(&s).into_bytes()),
            ],
        ) {
            prop_assert!(!verify_index(PRODUCTION_KEY_B64, &index, &sig));
        }

        #[test]
        fn random_keys_and_blobs_never_verify(
            key in "(?s).{0,120}",
            blob in proptest::collection::vec(any::<u8>(), 0..100),
            sig in proptest::collection::vec(any::<u8>(), 0..100),
        ) {
            prop_assert!(!verify(&blob, b"m", &sig));
            prop_assert!(!verify_index(&key, b"m", &sig));
        }
    }

    proptest! {
        // Each case makes a key pair: fewer cases.
        #![proptest_config(crate::util::proptest_config(32))]

        /// A signed index verifies, with junk lines around its signature; one
        /// changed byte in the index or the signature never does.
        #[test]
        fn only_the_signed_bytes_verify(
            index in proptest::collection::vec(any::<u8>(), 1..256),
            junk in proptest::collection::vec("[ -~]{0,90}", 0..MAX_SIGNATURES),
            pos in any::<proptest::sample::Index>(),
            at in any::<proptest::sample::Index>(),
            flip in 1u8..=255,
        ) {
            let k = TestKey::generate();
            let sig = String::from_utf8(k.sign(&index)).unwrap();
            let mut lines = junk.clone();
            lines.insert(pos.index(lines.len() + 1), sig.trim().to_string());
            let file = lines.join("\n");
            prop_assert!(verify_index(&k.public_b64(), &index, file.as_bytes()));
            let mut changed = index.clone();
            let i = at.index(changed.len());
            changed[i] ^= flip;
            prop_assert!(!verify_index(&k.public_b64(), &changed, file.as_bytes()));
            let mut raw = base64_decode(sig.trim()).unwrap();
            let i = at.index(raw.len());
            raw[i] ^= flip;
            prop_assert!(!verify_index(&k.public_b64(), &index, base64_encode(&raw).as_bytes()));
        }
    }
}
