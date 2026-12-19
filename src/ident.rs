//! Identity helpers built on Windows CNG (bcrypt.dll), so no extra crates:
//! - `Sha256`: streaming SHA-256 for duplicate detection of imported files.
//! - `Uuid`: random RFC 9562 version-4 UUIDs for persistent session identity.
//!
//! Both are documented, user-mode Windows APIs. Nothing here touches other
//! processes, the registry or the network.

use std::fmt;

use windows_sys::Win32::Security::Cryptography::{
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGenRandom, BCryptHashData, BCRYPT_HASH_HANDLE,
    BCRYPT_SHA256_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
};

/// NTSTATUS success is any non-negative value; CNG returns 0 (STATUS_SUCCESS).
fn nt_ok(status: i32) -> bool {
    status >= 0
}

// ---------------------------------------------------------------------------
// SHA-256
// ---------------------------------------------------------------------------

/// Streaming SHA-256. Feed bytes with `update`, then `finish` once.
pub struct Sha256 {
    handle: BCRYPT_HASH_HANDLE,
}

// SAFETY: a CNG hash handle may be used from any thread as long as it is not
// used concurrently; `Sha256` is only reachable through `&mut self` / by value.
unsafe impl Send for Sha256 {}

impl Sha256 {
    pub fn new() -> Result<Sha256, String> {
        let mut handle: BCRYPT_HASH_HANDLE = std::ptr::null_mut();
        // SAFETY: the SHA-256 pseudo-handle (Windows 10+) lets CNG allocate the
        // hash object itself, so the object buffer is null/0. `handle` is a
        // valid out-pointer on our stack.
        let st = unsafe {
            BCryptCreateHash(BCRYPT_SHA256_ALG_HANDLE, &mut handle, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0)
        };
        if !nt_ok(st) || handle.is_null() {
            return Err(format!("SHA-256 unavailable (BCryptCreateHash 0x{:08X})", st as u32));
        }
        Ok(Sha256 { handle })
    }

    pub fn update(&mut self, mut data: &[u8]) -> Result<(), String> {
        // BCryptHashData takes a u32 length; feed very large slices in pieces.
        while !data.is_empty() {
            let n = data.len().min(u32::MAX as usize);
            // SAFETY: handle is live (dropped only in Drop); data[..n] is valid.
            let st = unsafe { BCryptHashData(self.handle, data.as_ptr(), n as u32, 0) };
            if !nt_ok(st) {
                return Err(format!("SHA-256 failed (BCryptHashData 0x{:08X})", st as u32));
            }
            data = &data[n..];
        }
        Ok(())
    }

    pub fn finish(self) -> Result<[u8; 32], String> {
        let mut out = [0u8; 32];
        // SAFETY: handle is live; the output buffer is exactly the digest size.
        let st = unsafe { BCryptFinishHash(self.handle, out.as_mut_ptr(), out.len() as u32, 0) };
        // `self` drops here and destroys the handle.
        if !nt_ok(st) {
            return Err(format!("SHA-256 failed (BCryptFinishHash 0x{:08X})", st as u32));
        }
        Ok(out)
    }

    /// One-shot convenience (tests; PresentMon's fingerprint in test builds).
    #[cfg(any(test, feature = "test-instance"))]
    pub fn digest(data: &[u8]) -> Result<[u8; 32], String> {
        let mut h = Sha256::new()?;
        h.update(data)?;
        h.finish()
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        // SAFETY: the handle was created by BCryptCreateHash and is destroyed once.
        unsafe {
            BCryptDestroyHash(self.handle);
        }
    }
}

/// Lowercase hex of a digest.
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

// ---------------------------------------------------------------------------
// UUID v4
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uuid([u8; 16]);

impl Uuid {
    /// A new random version-4 UUID from the system-preferred RNG.
    pub fn new_v4() -> Result<Uuid, String> {
        let mut b = [0u8; 16];
        // SAFETY: valid 16-byte buffer; null algorithm + SYSTEM_PREFERRED_RNG
        // is the documented way to use the default RNG.
        let st = unsafe {
            BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
        };
        if !nt_ok(st) {
            return Err(format!("random number generator unavailable (0x{:08X})", st as u32));
        }
        Ok(Uuid::from_random_bytes(b))
    }

    /// Set the RFC 9562 version (4) and variant (binary 10) bits explicitly.
    pub fn from_random_bytes(mut b: [u8; 16]) -> Uuid {
        b[6] = (b[6] & 0x0F) | 0x40;
        b[8] = (b[8] & 0x3F) | 0x80;
        Uuid(b)
    }

    pub fn version(&self) -> u8 {
        self.0[6] >> 4
    }

    /// True for the RFC 9562 variant (top two bits 10).
    pub fn is_rfc_variant(&self) -> bool {
        self.0[8] & 0xC0 == 0x80
    }

    /// Strict parse of the canonical lowercase/uppercase 8-4-4-4-12 form. Only
    /// version-4 RFC UUIDs are accepted (used to validate file names before
    /// Warden reads or deletes anything named after a session id).
    pub fn parse(s: &str) -> Option<Uuid> {
        let bytes = s.as_bytes();
        if bytes.len() != 36 {
            return None;
        }
        let mut out = [0u8; 16];
        let mut nib = 0usize;
        for (i, &c) in bytes.iter().enumerate() {
            if matches!(i, 8 | 13 | 18 | 23) {
                if c != b'-' {
                    return None;
                }
                continue;
            }
            let v = (c as char).to_digit(16)? as u8;
            out[nib / 2] |= if nib.is_multiple_of(2) { v << 4 } else { v };
            nib += 1;
        }
        let u = Uuid(out);
        (u.version() == 4 && u.is_rfc_variant()).then_some(u)
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = hex(&self.0);
        write!(f, "{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Uuid({self})")
    }
}

impl serde::Serialize for Uuid {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}

impl<'de> serde::Deserialize<'de> for Uuid {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Uuid, D::Error> {
        let s = String::deserialize(d)?;
        Uuid::parse(&s).ok_or_else(|| serde::de::Error::custom("invalid session id"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    // FIPS 180-2 / NIST known answers. Kept permanently (plan section 2.A).
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const TWO_BLOCK: &str = "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1";
    const MILLION_A: &str = "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0";

    #[test]
    fn sha256_known_answers() {
        assert_eq!(hex(&Sha256::digest(b"").unwrap()), EMPTY);
        assert_eq!(hex(&Sha256::digest(b"abc").unwrap()), ABC);
        assert_eq!(
            hex(&Sha256::digest(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").unwrap()),
            TWO_BLOCK
        );
    }

    #[test]
    fn sha256_streaming_uneven_chunks() {
        // One million 'a' fed in irregular chunk sizes (crosses every 64-byte
        // block boundary pattern), must equal the one-shot NIST answer.
        let data = vec![b'a'; 1_000_000];
        let mut h = Sha256::new().unwrap();
        let sizes = [1usize, 63, 64, 65, 127, 4096, 7, 65_537];
        let (mut pos, mut i) = (0, 0);
        while pos < data.len() {
            let n = sizes[i % sizes.len()].min(data.len() - pos);
            h.update(&data[pos..pos + n]).unwrap();
            pos += n;
            i += 1;
        }
        assert_eq!(hex(&h.finish().unwrap()), MILLION_A);
        assert_eq!(hex(&Sha256::digest(&data).unwrap()), MILLION_A);
    }

    #[test]
    fn sha256_empty_updates_are_harmless() {
        let mut h = Sha256::new().unwrap();
        h.update(b"").unwrap();
        h.update(b"abc").unwrap();
        h.update(b"").unwrap();
        assert_eq!(hex(&h.finish().unwrap()), ABC);
    }

    #[test]
    fn uuid_bits_are_set_for_any_input() {
        for b in [[0u8; 16], [0xFF; 16], [0x5A; 16]] {
            let u = Uuid::from_random_bytes(b);
            assert_eq!(u.version(), 4);
            assert!(u.is_rfc_variant());
        }
        let u = Uuid::from_random_bytes([0xFF; 16]);
        assert_eq!(u.to_string(), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let u = Uuid::from_random_bytes([0; 16]);
        assert_eq!(u.to_string(), "00000000-0000-4000-8000-000000000000");
    }

    #[test]
    fn uuid_v4_generation() {
        let mut seen = HashSet::new();
        for _ in 0..10_000 {
            let u = Uuid::new_v4().unwrap();
            assert_eq!(u.version(), 4);
            assert!(u.is_rfc_variant());
            let s = u.to_string();
            assert_eq!(s.len(), 36);
            assert_eq!(s.chars().nth(14), Some('4'));
            assert!(matches!(s.chars().nth(19), Some('8' | '9' | 'a' | 'b')));
            assert_eq!(Uuid::parse(&s), Some(u), "round trip");
            assert!(seen.insert(u), "duplicate UUID");
        }
    }

    #[test]
    fn uuid_parse_is_strict() {
        assert!(Uuid::parse("00000000-0000-4000-8000-000000000000").is_some());
        assert!(Uuid::parse("ABCDEF01-2345-4678-9ABC-DEF012345678").is_some());
        for bad in [
            "",
            "00000000-0000-1000-8000-000000000000", // version 1
            "00000000-0000-4000-c000-000000000000", // wrong variant
            "00000000000040008000000000000000",     // no dashes
            "00000000-0000-4000-8000-00000000000g", // not hex
            "..\\..\\x-0000-4000-8000-000000000000",
            "00000000-0000-4000-8000-0000000000000", // too long
        ] {
            assert!(Uuid::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn uuid_serde_round_trip() {
        let u = Uuid::new_v4().unwrap();
        let j = serde_json::to_string(&u).unwrap();
        assert_eq!(serde_json::from_str::<Uuid>(&j).unwrap(), u);
        assert!(serde_json::from_str::<Uuid>("\"not-a-uuid\"").is_err());
    }
}
