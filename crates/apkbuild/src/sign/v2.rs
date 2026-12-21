//! APK Signature Scheme v2 (https://source.android.com/docs/security/features/apksigning/v2).
//!
//! The signed APK is `[zip entries][APK Signing Block][central directory][EOCD]`.
//! The signature covers SHA-256 digests of 1 MiB chunks of the three zip
//! sections, with the EOCD's central-directory offset treated as pointing at
//! the signing block. v2 is supported from API 24 = our minSdk, so no v1 (JAR)
//! signature is needed.

use anyhow::{bail, ensure, Context, Result};
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::{RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256};

use crate::zip;

const BLOCK_MAGIC: &[u8; 16] = b"APK Sig Block 42";
const V2_BLOCK_ID: u32 = 0x7109_871a;
/// RSASSA-PKCS1-v1_5 with SHA2-256.
const SIG_RSA_PKCS1_SHA256: u32 = 0x0103;
const CHUNK: usize = 1024 * 1024;

/// A private key and its certificate chain (DER, signer certificate first).
pub struct KeyAndCerts {
    pub key: RsaPrivateKey,
    pub certs: Vec<Vec<u8>>,
}

fn lp(data: &[u8]) -> Vec<u8> {
    let mut v = (data.len() as u32).to_le_bytes().to_vec();
    v.extend_from_slice(data);
    v
}

fn lp_seq(items: &[Vec<u8>]) -> Vec<u8> {
    lp(&items.iter().map(|i| lp(i)).collect::<Vec<_>>().concat())
}

/// The v2 content digest of the three sections.
fn content_digest(sections: [&[u8]; 3]) -> Vec<u8> {
    let mut chunk_digests = Vec::new();
    let mut n = 0u32;
    for s in sections {
        for chunk in s.chunks(CHUNK) {
            let mut h = Sha256::new();
            h.update([0xa5]);
            h.update((chunk.len() as u32).to_le_bytes());
            h.update(chunk);
            chunk_digests.extend_from_slice(&h.finalize());
            n += 1;
        }
    }
    let mut h = Sha256::new();
    h.update([0x5a]);
    h.update(n.to_le_bytes());
    h.update(&chunk_digests);
    h.finalize().to_vec()
}

/// Signs an unsigned APK (`zip` with its central directory at `cd_offset`).
pub fn sign(apk: &[u8], signer: &KeyAndCerts) -> Result<Vec<u8>> {
    let eocd = zip::find_eocd(apk)?;
    ensure!(eocd.offset == eocd.cd_offset + eocd.cd_size, "zip: central directory must precede the EOCD");
    let (entries, cd, eocd_bytes) = (&apk[..eocd.cd_offset], &apk[eocd.cd_offset..eocd.offset], &apk[eocd.offset..]);
    // The EOCD's CD offset, as seen by the digest, is the signing block's
    // offset: which equals the current CD offset, so it needs no change.
    let digest = content_digest([entries, cd, eocd_bytes]);

    let public = signer.key.to_public_key().to_public_key_der().context("encoding public key")?;
    ensure!(!signer.certs.is_empty(), "no certificate");
    let cert_pk = crate::sign::cert_public_key_der(&signer.certs[0])?;
    ensure!(cert_pk == public.as_bytes(), "the certificate does not match the private key");

    let mut digest_rec = SIG_RSA_PKCS1_SHA256.to_le_bytes().to_vec();
    digest_rec.extend(lp(&digest));
    let signed_data = [lp_seq(&[digest_rec]), lp_seq(&signer.certs), lp(&[])].concat();
    let signature: Signature = SigningKey::<Sha256>::new(signer.key.clone()).sign(&signed_data);
    let mut sig_rec = SIG_RSA_PKCS1_SHA256.to_le_bytes().to_vec();
    sig_rec.extend(lp(&signature.to_vec()));
    let signer_block = [lp(&signed_data), lp_seq(&[sig_rec]), lp(public.as_bytes())].concat();
    let v2_value = lp_seq(&[signer_block]);

    let mut pairs = Vec::new();
    pairs.extend(((4 + v2_value.len()) as u64).to_le_bytes());
    pairs.extend(V2_BLOCK_ID.to_le_bytes());
    pairs.extend(&v2_value);
    let block_size = (pairs.len() + 8 + 16) as u64;
    let mut block = block_size.to_le_bytes().to_vec();
    block.extend(&pairs);
    block.extend(block_size.to_le_bytes());
    block.extend(BLOCK_MAGIC);

    let mut out = Vec::with_capacity(apk.len() + block.len());
    out.extend_from_slice(entries);
    out.extend_from_slice(&block);
    out.extend_from_slice(cd);
    let mut e = eocd_bytes.to_vec();
    e[16..20].copy_from_slice(&((eocd.cd_offset + block.len()) as u32).to_le_bytes());
    out.extend(e);
    Ok(out)
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn u32(&mut self) -> Result<u32> {
        ensure!(self.0.len() >= 4, "v2: truncated");
        let v = u32::from_le_bytes(self.0[..4].try_into()?);
        self.0 = &self.0[4..];
        Ok(v)
    }
    fn lp(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        ensure!(self.0.len() >= n, "v2: truncated length-prefixed field");
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
}

/// Result of verifying an APK's v2 signature.
#[derive(Debug)]
pub struct Verified {
    /// SHA-256 of each signer's certificate (DER).
    pub cert_sha256: Vec<Vec<u8>>,
}

/// Locates the APK Signing Block; returns `(block_offset, pairs)`.
fn signing_block(apk: &[u8]) -> Result<(usize, &[u8])> {
    let eocd = zip::find_eocd(apk)?;
    let cd = eocd.cd_offset;
    ensure!(cd >= 32 && &apk[cd - 16..cd] == BLOCK_MAGIC, "no APK Signing Block (unsigned APK?)");
    let size = u64::from_le_bytes(apk[cd - 24..cd - 16].try_into()?) as usize;
    ensure!(size + 8 <= cd, "v2: bad block size");
    let start = cd - size - 8;
    ensure!(u64::from_le_bytes(apk[start..start + 8].try_into()?) as usize == size, "v2: block sizes disagree");
    Ok((start, &apk[start + 8..cd - 24]))
}

/// Verifies every v2 signer of `apk` (signature and content digest).
pub fn verify(apk: &[u8]) -> Result<Verified> {
    let eocd = zip::find_eocd(apk)?;
    let (block_start, mut pairs) = signing_block(apk)?;
    let mut v2 = None;
    while !pairs.is_empty() {
        ensure!(pairs.len() >= 12, "v2: truncated pair");
        let len = u64::from_le_bytes(pairs[..8].try_into()?) as usize;
        ensure!(len >= 4 && pairs.len() >= 8 + len, "v2: bad pair length");
        let id = u32::from_le_bytes(pairs[8..12].try_into()?);
        if id == V2_BLOCK_ID {
            v2 = Some(&pairs[12..8 + len]);
        }
        pairs = &pairs[8 + len..];
    }
    let v2 = v2.context("no v2 signature in the signing block")?;

    let mut eocd_bytes = apk[eocd.offset..].to_vec();
    eocd_bytes[16..20].copy_from_slice(&(block_start as u32).to_le_bytes());
    let digest = content_digest([&apk[..block_start], &apk[eocd.cd_offset..eocd.offset], &eocd_bytes]);

    let mut signers = Cursor(Cursor(v2).lp()?);
    let mut out = Verified { cert_sha256: vec![] };
    while !signers.0.is_empty() {
        let mut s = Cursor(signers.lp()?);
        let signed_data = s.lp()?;
        let mut sigs = Cursor(s.lp()?);
        let public = s.lp()?;
        let key = RsaPublicKey::from_public_key_der(public).context("v2: signer key is not RSA")?;
        let mut verified = false;
        while !sigs.0.is_empty() {
            let mut rec = Cursor(sigs.lp()?);
            let alg = rec.u32()?;
            let sig = rec.lp()?;
            if alg == SIG_RSA_PKCS1_SHA256 {
                VerifyingKey::<Sha256>::new(key.clone())
                    .verify(signed_data, &Signature::try_from(sig)?)
                    .context("v2: signature does not verify")?;
                verified = true;
            }
        }
        ensure!(verified, "v2: no supported signature algorithm");
        let mut sd = Cursor(signed_data);
        let mut digests = Cursor(sd.lp()?);
        let mut matched = false;
        while !digests.0.is_empty() {
            let mut rec = Cursor(digests.lp()?);
            if rec.u32()? == SIG_RSA_PKCS1_SHA256 {
                ensure!(rec.lp()? == digest.as_slice(), "v2: content digest mismatch (APK modified after signing)");
                matched = true;
            }
        }
        ensure!(matched, "v2: no SHA-256 content digest");
        let mut certs = Cursor(sd.lp()?);
        let first = certs.lp()?;
        ensure!(
            crate::sign::cert_public_key_der(first)? == public,
            "v2: certificate does not match the signer's public key"
        );
        out.cert_sha256.push(Sha256::digest(first).to_vec());
    }
    if out.cert_sha256.is_empty() {
        bail!("v2: no signers");
    }
    Ok(out)
}
