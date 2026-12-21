//! PKCS#12 (RFC 7292) keystore reader: what Java's `keytool` (and OpenSSL)
//! write. Supports
//! - PBES2 (PBKDF2 with HMAC-SHA1/224/256/384/512, AES-128/192/256-CBC or
//!   DES-EDE3-CBC) — `keytool` since JDK 12;
//! - legacy PKCS#12 PBE: SHA1 with 3-key/2-key 3DES and 128/40-bit RC2 —
//!   older `keytool` / OpenSSL 1.x;
//! - MAC verification with the PKCS#12 KDF (SHA-1/SHA-2) or PBMAC1.
//!
//! Secrets (passwords, derived keys, decrypted key bags) live in
//! `Zeroizing` buffers and never appear in errors or logs.

use anyhow::{anyhow, bail, ensure, Context, Result};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, InnerIvInit, KeyIvInit};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};
use zeroize::Zeroizing;

use crate::der::{self, Tlv};

const OID_DATA: &str = "1.2.840.113549.1.7.1";
const OID_ENCRYPTED_DATA: &str = "1.2.840.113549.1.7.6";
const OID_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.1";
const OID_SHROUDED_KEY_BAG: &str = "1.2.840.113549.1.12.10.1.2";
const OID_CERT_BAG: &str = "1.2.840.113549.1.12.10.1.3";
const OID_SAFE_CONTENTS_BAG: &str = "1.2.840.113549.1.12.10.1.6";
const OID_X509_CERT: &str = "1.2.840.113549.1.9.22.1";
const OID_FRIENDLY_NAME: &str = "1.2.840.113549.1.9.20";
const OID_PBES2: &str = "1.2.840.113549.1.5.13";
const OID_PBKDF2: &str = "1.2.840.113549.1.5.12";
const OID_PBMAC1: &str = "1.2.840.113549.1.5.14";

type Secret = Zeroizing<Vec<u8>>;

#[derive(Clone, Copy, Debug)]
enum Hash {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    fn from_digest_oid(oid: &str) -> Result<Hash> {
        Ok(match oid {
            "1.3.14.3.2.26" => Hash::Sha1,
            "2.16.840.1.101.3.4.2.4" => Hash::Sha224,
            "2.16.840.1.101.3.4.2.1" => Hash::Sha256,
            "2.16.840.1.101.3.4.2.2" => Hash::Sha384,
            "2.16.840.1.101.3.4.2.3" => Hash::Sha512,
            o => bail!("unsupported digest algorithm {o}"),
        })
    }

    fn from_hmac_oid(oid: &str) -> Result<Hash> {
        Ok(match oid {
            "1.2.840.113549.2.7" => Hash::Sha1,
            "1.2.840.113549.2.8" => Hash::Sha224,
            "1.2.840.113549.2.9" => Hash::Sha256,
            "1.2.840.113549.2.10" => Hash::Sha384,
            "1.2.840.113549.2.11" => Hash::Sha512,
            o => bail!("unsupported HMAC algorithm {o}"),
        })
    }

    fn output_len(self) -> usize {
        match self {
            Hash::Sha1 => 20,
            Hash::Sha224 => 28,
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }

    fn block_len(self) -> usize {
        match self {
            Hash::Sha384 | Hash::Sha512 => 128,
            _ => 64,
        }
    }

    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Hash::Sha1 => Sha1::digest(data).to_vec(),
            Hash::Sha224 => Sha224::digest(data).to_vec(),
            Hash::Sha256 => Sha256::digest(data).to_vec(),
            Hash::Sha384 => Sha384::digest(data).to_vec(),
            Hash::Sha512 => Sha512::digest(data).to_vec(),
        }
    }

    fn hmac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        macro_rules! go {
            ($d:ty) => {{
                let mut m = <Hmac<$d> as Mac>::new_from_slice(key).expect("HMAC takes any key length");
                m.update(data);
                m.finalize().into_bytes().to_vec()
            }};
        }
        match self {
            Hash::Sha1 => go!(Sha1),
            Hash::Sha224 => go!(Sha224),
            Hash::Sha256 => go!(Sha256),
            Hash::Sha384 => go!(Sha384),
            Hash::Sha512 => go!(Sha512),
        }
    }

    fn pbkdf2(self, password: &[u8], salt: &[u8], rounds: u32, out: &mut [u8]) {
        match self {
            Hash::Sha1 => pbkdf2::pbkdf2_hmac::<Sha1>(password, salt, rounds, out),
            Hash::Sha224 => pbkdf2::pbkdf2_hmac::<Sha224>(password, salt, rounds, out),
            Hash::Sha256 => pbkdf2::pbkdf2_hmac::<Sha256>(password, salt, rounds, out),
            Hash::Sha384 => pbkdf2::pbkdf2_hmac::<Sha384>(password, salt, rounds, out),
            Hash::Sha512 => pbkdf2::pbkdf2_hmac::<Sha512>(password, salt, rounds, out),
        }
    }
}

/// The password as a NUL-terminated big-endian BMPString (RFC 7292 B.1).
fn bmp_password(password: &str) -> Zeroizing<Vec<u8>> {
    let mut v = Zeroizing::new(Vec::with_capacity(password.len() * 2 + 2));
    for u in password.encode_utf16() {
        v.extend_from_slice(&u.to_be_bytes());
    }
    v.extend_from_slice(&[0, 0]);
    v
}

/// The PKCS#12 key derivation function (RFC 7292 appendix B.2).
fn pkcs12_kdf(hash: Hash, password: &[u8], salt: &[u8], id: u8, rounds: u32, n: usize) -> Zeroizing<Vec<u8>> {
    let (u, v) = (hash.output_len(), hash.block_len());
    let fill = |src: &[u8]| -> Vec<u8> {
        if src.is_empty() {
            return vec![];
        }
        let len = v * src.len().div_ceil(v);
        src.iter().cycle().take(len).copied().collect()
    };
    let d = vec![id; v];
    let mut i = Zeroizing::new([fill(salt), fill(password)].concat());
    let mut out = Zeroizing::new(Vec::with_capacity(n + u));
    while out.len() < n {
        let mut a = hash.digest(&[d.as_slice(), &i].concat());
        for _ in 1..rounds.max(1) {
            a = hash.digest(&a);
        }
        out.extend_from_slice(&a);
        if out.len() >= n {
            break;
        }
        let b: Vec<u8> = a.iter().cycle().take(v).copied().collect();
        for block in i.chunks_mut(v) {
            // block = (block + b + 1) mod 2^(8v)
            let mut carry = 1u16;
            for k in (0..v).rev() {
                let s = block[k] as u16 + b[k] as u16 + carry;
                block[k] = s as u8;
                carry = s >> 8;
            }
        }
    }
    out.truncate(n);
    out
}

fn cbc_decrypt<C>(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>>
where
    cbc::Decryptor<C>: KeyIvInit + BlockDecryptMut,
    C: cbc::cipher::BlockDecryptMut + cbc::cipher::BlockCipher,
{
    let d = cbc::Decryptor::<C>::new_from_slices(key, iv).map_err(|_| anyhow!("bad key/IV length"))?;
    Ok(Zeroizing::new(d.decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| anyhow!("wrong password (or corrupt keystore)"))?))
}

fn rc2_decrypt(key: &[u8], eff_bits: usize, iv: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let cipher = rc2::Rc2::new_with_eff_key_len(key, eff_bits);
    let d = cbc::Decryptor::<rc2::Rc2>::inner_iv_slice_init(cipher, iv).map_err(|_| anyhow!("bad IV length"))?;
    Ok(Zeroizing::new(d.decrypt_padded_vec_mut::<Pkcs7>(data).map_err(|_| anyhow!("wrong password (or corrupt keystore)"))?))
}

/// Decrypts `data` encrypted with the PBE `AlgorithmIdentifier` `alg`.
fn decrypt(alg: Tlv, data: &[u8], password: &str) -> Result<Zeroizing<Vec<u8>>> {
    let parts = alg.expect(der::SEQUENCE)?.children()?;
    let oid = parts.first().context("empty AlgorithmIdentifier")?.as_oid()?;
    let params = parts.get(1).copied();
    let legacy = |key_len: usize| -> Result<(Secret, Secret)> {
        let p = params.context("missing PBE parameters")?.children()?;
        let salt = p.first().context("missing salt")?.octets()?;
        let rounds = p.get(1).context("missing iterations")?.as_u64()? as u32;
        let pw = bmp_password(password);
        Ok((pkcs12_kdf(Hash::Sha1, &pw, &salt, 1, rounds, key_len), pkcs12_kdf(Hash::Sha1, &pw, &salt, 2, rounds, 8)))
    };
    match oid.as_str() {
        "1.2.840.113549.1.12.1.3" => {
            let (k, iv) = legacy(24)?;
            cbc_decrypt::<des::TdesEde3>(&k, &iv, data)
        }
        "1.2.840.113549.1.12.1.4" => {
            let (k, iv) = legacy(16)?;
            cbc_decrypt::<des::TdesEde2>(&k, &iv, data)
        }
        "1.2.840.113549.1.12.1.5" => {
            let (k, iv) = legacy(16)?;
            rc2_decrypt(&k, 128, &iv, data)
        }
        "1.2.840.113549.1.12.1.6" => {
            let (k, iv) = legacy(5)?;
            rc2_decrypt(&k, 40, &iv, data)
        }
        OID_PBES2 => {
            let p = params.context("missing PBES2 parameters")?.children()?;
            let kdf = p.first().context("missing PBES2 KDF")?.children()?;
            let enc = p.get(1).context("missing PBES2 scheme")?.children()?;
            let enc_oid = enc.first().context("missing scheme OID")?.as_oid()?;
            let iv = enc.get(1).context("missing IV")?.octets()?;
            let key_len = match enc_oid.as_str() {
                "2.16.840.1.101.3.4.1.2" => 16,
                "2.16.840.1.101.3.4.1.22" => 24,
                "2.16.840.1.101.3.4.1.42" => 32,
                "1.2.840.113549.3.7" => 24,
                o => bail!("unsupported PBES2 encryption scheme {o}"),
            };
            let key = pbkdf2_from_params(&kdf, password.as_bytes(), Some(key_len))?;
            match key_len {
                _ if enc_oid == "1.2.840.113549.3.7" => cbc_decrypt::<des::TdesEde3>(&key, &iv, data),
                16 => cbc_decrypt::<aes::Aes128>(&key, &iv, data),
                24 => cbc_decrypt::<aes::Aes192>(&key, &iv, data),
                _ => cbc_decrypt::<aes::Aes256>(&key, &iv, data),
            }
        }
        o => bail!("unsupported encryption algorithm {o}"),
    }
}

/// Runs PBKDF2 as described by a `[OID pbkdf2, PBKDF2-params]` pair.
fn pbkdf2_from_params(kdf: &[Tlv], password: &[u8], key_len: Option<usize>) -> Result<Zeroizing<Vec<u8>>> {
    let kdf_oid = kdf.first().context("missing KDF OID")?.as_oid()?;
    ensure!(kdf_oid == OID_PBKDF2, "unsupported key derivation {kdf_oid}");
    let kp = kdf.get(1).context("missing PBKDF2 parameters")?.children()?;
    let salt = kp.first().context("missing salt")?.octets()?;
    let rounds = kp.get(1).context("missing iterations")?.as_u64()? as u32;
    let mut explicit_len = None;
    let mut prf = Hash::Sha1;
    for extra in &kp[2..] {
        if extra.tag == der::INTEGER {
            explicit_len = Some(extra.as_u64()? as usize);
        } else if extra.tag == der::SEQUENCE {
            prf = Hash::from_hmac_oid(&extra.children()?.first().context("empty PRF")?.as_oid()?)?;
        }
    }
    let len = key_len.or(explicit_len).context("PBKDF2 key length unknown")?;
    if let (Some(a), Some(b)) = (key_len, explicit_len) {
        ensure!(a == b, "PBKDF2 key length mismatch");
    }
    let mut out = Zeroizing::new(vec![0u8; len]);
    prf.pbkdf2(password, &salt, rounds, &mut out);
    Ok(out)
}

fn verify_mac(mac_data: Tlv, auth_safe: &[u8], password: &str) -> Result<()> {
    let m = mac_data.children()?;
    let digest_info = m.first().context("missing DigestInfo")?.children()?;
    let alg = digest_info.first().context("missing digest algorithm")?.children()?;
    let expected = digest_info.get(1).context("missing MAC value")?.octets()?;
    let alg_oid = alg.first().context("missing digest OID")?.as_oid()?;
    let actual = if alg_oid == OID_PBMAC1 {
        // RFC 9579: PBMAC1 with PBKDF2 over the UTF-8 password.
        let p = alg.get(1).context("missing PBMAC1 parameters")?.children()?;
        let kdf = p.first().context("missing PBMAC1 KDF")?.children()?;
        let scheme = p.get(1).context("missing PBMAC1 scheme")?.children()?;
        let hash = Hash::from_hmac_oid(&scheme.first().context("missing MAC OID")?.as_oid()?)?;
        let key = pbkdf2_from_params(&kdf, password.as_bytes(), None)?;
        hash.hmac(&key, auth_safe)
    } else {
        let hash = Hash::from_digest_oid(&alg_oid)?;
        let salt = m.get(1).context("missing MAC salt")?.octets()?;
        let rounds = match m.get(2) {
            Some(t) => t.as_u64()? as u32,
            None => 1,
        };
        let key = pkcs12_kdf(hash, &bmp_password(password), &salt, 3, rounds, hash.output_len());
        hash.hmac(&key, auth_safe)
    };
    ensure!(actual == expected, "keystore MAC check failed: wrong store password (or corrupt keystore)");
    Ok(())
}

struct KeyEntry {
    name: Option<String>,
    der: Zeroizing<Vec<u8>>,
}

fn friendly_name(attrs: Option<&Tlv>) -> Result<Option<String>> {
    let Some(attrs) = attrs else { return Ok(None) };
    for attr in attrs.children()? {
        let a = attr.children()?;
        if a.first().map(|o| o.as_oid().ok()) == Some(Some(OID_FRIENDLY_NAME.to_string())) {
            let values = a.get(1).context("empty attribute")?.children()?;
            let v = values.first().context("empty friendlyName")?.expect(der::BMP_STRING)?;
            let units: Vec<u16> = v.value.chunks(2).map(|c| u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])).collect();
            return Ok(Some(String::from_utf16_lossy(&units)));
        }
    }
    Ok(None)
}

fn walk_safe_contents(
    data: &[u8],
    key_password: &str,
    store_password: &str,
    keys: &mut Vec<KeyEntry>,
    certs: &mut Vec<Vec<u8>>,
) -> Result<()> {
    for bag in der::parse(data)?.expect(der::SEQUENCE)?.children()? {
        let b = bag.children()?;
        let id = b.first().context("empty SafeBag")?.as_oid()?;
        let value = b.get(1).context("SafeBag without value")?.expect(0xa0)?.children()?;
        let value = *value.first().context("empty bag value")?;
        let name = friendly_name(b.get(2))?;
        match id.as_str() {
            OID_KEY_BAG => keys.push(KeyEntry { name, der: Zeroizing::new(value.raw.to_vec()) }),
            OID_SHROUDED_KEY_BAG => {
                let epki = value.children()?;
                let alg = *epki.first().context("missing key encryption algorithm")?;
                let ct = epki.get(1).context("missing encrypted key")?.octets()?;
                let der = match decrypt(alg, &ct, key_password) {
                    Ok(d) => d,
                    // keytool uses one password for both unless told otherwise.
                    Err(_) if key_password != store_password => decrypt(alg, &ct, store_password)
                        .map_err(|_| anyhow!("cannot decrypt the private key: wrong key password"))?,
                    Err(e) => return Err(e.context("decrypting the private key")),
                };
                keys.push(KeyEntry { name, der });
            }
            OID_CERT_BAG => {
                let cb = value.children()?;
                if cb.first().context("empty CertBag")?.as_oid()? == OID_X509_CERT {
                    let cert = cb.get(1).context("CertBag without value")?.expect(0xa0)?.children()?;
                    certs.push(cert.first().context("empty certificate")?.octets()?);
                }
            }
            OID_SAFE_CONTENTS_BAG => walk_safe_contents(value.raw, key_password, store_password, keys, certs)?,
            _ => {} // CRLs, secrets: ignored.
        }
    }
    Ok(())
}

/// Opens a PKCS#12 file. Returns the PKCS#8 DER of the key named `alias`
/// (case-insensitive, as keytool treats aliases; the only key if there is
/// just one) and every certificate in the file.
pub fn load(data: &[u8], store_password: &str, alias: &str, key_password: &str) -> Result<(Secret, Vec<Vec<u8>>)> {
    let pfx = der::parse(data).context("not a DER file")?.expect(der::SEQUENCE)?.children()?;
    if pfx.first().and_then(|v| v.as_u64().ok()) != Some(3) {
        bail!("not a PKCS#12 keystore (a JKS keystore? convert it with keytool -importkeystore -deststoretype pkcs12)");
    }
    let auth = pfx.get(1).context("missing authSafe")?.children()?;
    ensure!(auth.first().context("empty authSafe")?.as_oid()? == OID_DATA, "unsupported authSafe type (public-key integrity mode)");
    let auth_bytes = auth.get(1).context("missing authSafe content")?.expect(0xa0)?.children()?
        .first().context("empty authSafe content")?.octets()?;
    if let Some(mac) = pfx.get(2) {
        verify_mac(*mac, &auth_bytes, store_password)?;
    }

    let mut keys = Vec::new();
    let mut certs = Vec::new();
    for ci in der::parse(&auth_bytes)?.expect(der::SEQUENCE)?.children()? {
        let c = ci.children()?;
        let ty = c.first().context("empty ContentInfo")?.as_oid()?;
        let content = c.get(1).context("ContentInfo without content")?.expect(0xa0)?.children()?;
        let content = *content.first().context("empty content")?;
        match ty.as_str() {
            OID_DATA => walk_safe_contents(&content.octets()?, key_password, store_password, &mut keys, &mut certs)?,
            OID_ENCRYPTED_DATA => {
                let ed = content.children()?;
                let eci = ed.get(1).context("missing EncryptedContentInfo")?.children()?;
                let alg = *eci.get(1).context("missing content encryption algorithm")?;
                let enc = eci.get(2).context("missing encrypted content")?;
                // [0] IMPLICIT OCTET STRING: primitive (0x80) or constructed (0xa0).
                let ct = match enc.tag {
                    0x80 => enc.value.to_vec(),
                    0xa0 => {
                        let mut v = Vec::new();
                        for seg in enc.children()? {
                            v.extend(seg.octets()?);
                        }
                        v
                    }
                    t => bail!("unexpected encrypted content tag {t:#04x}"),
                };
                let plain = decrypt(alg, &ct, store_password).context("decrypting certificates")?;
                walk_safe_contents(&plain, key_password, store_password, &mut keys, &mut certs)?;
            }
            _ => bail!("unsupported ContentInfo type {ty}"),
        }
    }

    ensure!(!keys.is_empty(), "the keystore contains no private key");
    let idx = keys
        .iter()
        .position(|k| k.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(alias)))
        .or(if keys.len() == 1 && keys[0].name.is_none() { Some(0) } else { None });
    let Some(idx) = idx else {
        let names: Vec<String> = keys.iter().map(|k| k.name.clone().unwrap_or_else(|| "<unnamed>".into())).collect();
        bail!("no key with alias `{alias}` (aliases: {})", names.join(", "));
    };
    Ok((keys.swap_remove(idx).der, certs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kdf_vectors() {
        // Test vectors from the BouncyCastle PKCS12 KDF tests
        // (password "smeg", SHA-1).
        let pw = bmp_password("smeg");
        let salt = [0x0a, 0x58, 0xcf, 0x64, 0x53, 0x0d, 0x82, 0x3f];
        let key = pkcs12_kdf(Hash::Sha1, &pw, &salt, 1, 1, 24);
        assert_eq!(
            key.as_slice(),
            &[
                0x8a, 0xaa, 0xe6, 0x29, 0x7b, 0x6c, 0xb0, 0x46, 0x42, 0xab, 0x5b, 0x07, 0x78, 0x51, 0x28, 0x4e, 0xb7, 0x12,
                0x8f, 0x1a, 0x2a, 0x7f, 0xbc, 0xa3
            ]
        );
        let iv = pkcs12_kdf(Hash::Sha1, &pw, &salt, 2, 1, 8);
        assert_eq!(iv.as_slice(), &[0x79, 0x99, 0x3d, 0xfe, 0x04, 0x8d, 0x3b, 0x76]);
        let salt2 = [0x64, 0x2b, 0x99, 0xab, 0x44, 0xfb, 0x4b, 0x1f];
        let key = pkcs12_kdf(Hash::Sha1, &pw, &salt2, 1, 1, 24);
        assert_eq!(
            key.as_slice(),
            &[
                0xf3, 0xa9, 0x5f, 0xec, 0x48, 0xd7, 0x71, 0x1e, 0x98, 0x5c, 0xfe, 0x67, 0x90, 0x8c, 0x5a, 0xb7, 0x9f, 0xa3,
                0xd7, 0xc5, 0xca, 0xa5, 0xd9, 0x66
            ]
        );
    }
}
