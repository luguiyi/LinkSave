//! Small, audited-crypto wrappers used by LAN pairing and TLS pinning.
//!
//! No cryptographic primitive is implemented here: SHA-256/HMAC/HKDF come from
//! `sha2`/`hmac`/`hkdf`, AEAD and OS randomness come from `ring`, SPAKE2 comes
//! from the `spake2` crate, and X.509 SPKI extraction uses `x509-parser`.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use crate::error::{ErrorKind, LinkError, Result};

type HmacSha256 = Hmac<Sha256>;

pub fn random_bytes(count: usize) -> Result<Vec<u8>> {
    let rng = ring::rand::SystemRandom::new();
    let mut out = vec![0u8; count];
    ring::rand::SecureRandom::fill(&rng, &mut out)
        .map_err(|_| LinkError::new(ErrorKind::Fs, "系统随机数生成失败"))?;
    Ok(out)
}

pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

pub fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

pub fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let raw = input.trim().trim_end_matches('=');
    let mut values = Vec::with_capacity(raw.len());
    for byte in raw.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        values.push(value);
    }
    if values.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(values.len() * 3 / 4);
    for chunk in values.chunks(4) {
        let a = chunk[0] as u32;
        let b = *chunk.get(1).unwrap_or(&0) as u32;
        let c = *chunk.get(2).unwrap_or(&0) as u32;
        let d = *chunk.get(3).unwrap_or(&0) as u32;
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push(((n >> 16) & 0xff) as u8);
        if chunk.len() > 2 {
            // Reject non-zero padding bits so each byte string has one encoding.
            if (c & 0x03) != 0 && chunk.len() == 2 {
                return None;
            }
            out.push(((n >> 8) & 0xff) as u8);
        } else if chunk.len() == 2 && (b & 0x0f) != 0 {
            return None;
        }
        if chunk.len() > 3 {
            if (d & 0x03) != 0 && chunk.len() == 3 {
                return None;
            }
            out.push((n & 0xff) as u8);
        } else if chunk.len() == 3 && (c & 0x03) != 0 {
            return None;
        }
    }
    Some(out)
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&sha256(bytes))
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    left.len() == right.len() && bool::from(left.ct_eq(right))
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

fn hkdf32(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let hkdf = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut out = [0u8; 32];
    hkdf.expand(info, &mut out)
        .expect("32-byte HKDF output is always valid");
    out
}

#[derive(Clone)]
pub struct PairKeys {
    pub confirm: [u8; 32],
    pub aead: [u8; 32],
}

impl std::fmt::Debug for PairKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairKeys([redacted])")
    }
}

/// Derive independent confirmation and AEAD keys from the SPAKE2 shared
/// secret and a transcript that binds host/hub/pairing ids and both PAKE
/// messages (and therefore the pairing code's exchange).
pub fn derive_pair_keys(shared: &[u8], transcript: &[u8]) -> PairKeys {
    let salt = sha256(transcript);
    let pair_key = hkdf32(shared, &salt, b"linksave-lan/v1/pair-key");
    PairKeys {
        confirm: hkdf32(&pair_key, b"", b"linksave-lan/v1/confirm-key"),
        aead: hkdf32(&pair_key, b"", b"linksave-lan/v1/aead-key"),
    }
}

pub fn confirm_mac(key: &[u8; 32], role: &str, transcript: &[u8]) -> [u8; 32] {
    let mut data = Vec::with_capacity(role.len() + 1 + transcript.len());
    data.extend_from_slice(role.as_bytes());
    data.push(0);
    data.extend_from_slice(transcript);
    hmac_sha256(key, &data)
}

pub fn aead_seal(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    let unbound = ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, key)
        .map_err(|_| LinkError::new(ErrorKind::Fs, "AEAD 密钥初始化失败"))?;
    let key = ring::aead::LessSafeKey::new(unbound);
    let mut in_out = plaintext.to_vec();
    key.seal_in_place_append_tag(
        ring::aead::Nonce::assume_unique_for_key(*nonce),
        ring::aead::Aad::from(aad),
        &mut in_out,
    )
    .map_err(|_| LinkError::new(ErrorKind::Fs, "AEAD 加密失败"))?;
    Ok(in_out)
}

pub fn aead_open(
    key: &[u8; 32],
    nonce: &[u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
) -> Option<Vec<u8>> {
    let unbound = ring::aead::UnboundKey::new(&ring::aead::CHACHA20_POLY1305, key).ok()?;
    let key = ring::aead::LessSafeKey::new(unbound);
    let mut in_out = ciphertext.to_vec();
    let plaintext = key
        .open_in_place(
            ring::aead::Nonce::assume_unique_for_key(*nonce),
            ring::aead::Aad::from(aad),
            &mut in_out,
        )
        .ok()?;
    Some(plaintext.to_vec())
}

/// Extract SubjectPublicKeyInfo DER from an end-entity X.509 certificate.
pub fn spki_der_from_cert(cert_der: &[u8]) -> Result<Vec<u8>> {
    let (rest, cert) = x509_parser::parse_x509_certificate(cert_der)
        .map_err(|_| LinkError::new(ErrorKind::Cert, "无法解析主机证书"))?;
    if !rest.is_empty() {
        return Err(LinkError::new(ErrorKind::Cert, "主机证书包含多余数据"));
    }
    Ok(cert.tbs_certificate.subject_pki.raw.to_vec())
}

pub fn spki_sha256_from_cert(cert_der: &[u8]) -> Result<[u8; 32]> {
    Ok(sha256(&spki_der_from_cert(cert_der)?))
}

pub fn spki_sha256_hex_from_cert(cert_der: &[u8]) -> Result<String> {
    Ok(hex_encode(&spki_sha256_from_cert(cert_der)?))
}

pub fn parse_pin_hex(pin: &str) -> Result<[u8; 32]> {
    let bytes = hex_decode(pin.trim())
        .ok_or_else(|| LinkError::config("lan_spki_sha256 不是有效的 hex"))?;
    bytes
        .try_into()
        .map_err(|_| LinkError::config("lan_spki_sha256 长度必须是 32 字节"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_roundtrips_without_padding() {
        for sample in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            b"\0\xff\x80",
            &[7u8; 32],
        ] {
            let encoded = base64url_encode(sample);
            assert!(!encoded.contains('='));
            assert_eq!(base64url_decode(&encoded).unwrap(), sample);
        }
        assert_eq!(base64url_encode(b"\xfb\xff"), "-_8");
    }

    #[test]
    fn aead_roundtrip_and_tamper_rejection() {
        let key = [7u8; 32];
        let nonce = [3u8; 12];
        let sealed = aead_seal(&key, &nonce, b"aad", b"secret").unwrap();
        assert_eq!(aead_open(&key, &nonce, b"aad", &sealed).unwrap(), b"secret");
        assert!(aead_open(&key, &nonce, b"other", &sealed).is_none());
        let mut bad = sealed.clone();
        bad[0] ^= 1;
        assert!(aead_open(&key, &nonce, b"aad", &bad).is_none());
    }
}
