//! APK signing keys and the v2 signature scheme.
//!
//! - Debug builds use an RSA-2048 key + self-signed certificate generated in
//!   pure Rust on first use and cached in `<out>/debug-signing/`.
//! - Release builds read the PKCS#12 keystore described by a Gradle-style
//!   `keystore.properties` (`storeFile`, `storePassword`, `keyAlias`,
//!   `keyPassword`). Passwords are only held in memory (and zeroized after
//!   use); they are never printed or written anywhere.

pub mod pkcs12;
pub mod v2;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::{DecodePrivateKey, EncodePrivateKey, EncodePublicKey};
use rsa::signature::{SignatureEncoding, Signer};
use rsa::RsaPrivateKey;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::der;

pub use v2::KeyAndCerts;

/// Env var overriding the release `keystore.properties` path.
pub const PROPERTIES_ENV: &str = "COVERTURE_KEYSTORE_PROPERTIES";

/// The DER SubjectPublicKeyInfo of an X.509 certificate.
pub fn cert_public_key_der(cert: &[u8]) -> Result<Vec<u8>> {
    let c = der::parse(cert)?.expect(der::SEQUENCE)?;
    let tbs = c.children()?.first().copied().context("empty certificate")?.expect(der::SEQUENCE)?;
    let f = tbs.children()?;
    let idx = if f.first().map(|t| t.tag) == Some(0xa0) { 6 } else { 5 };
    let spki = f.get(idx).context("certificate too short")?.expect(der::SEQUENCE)?;
    Ok(spki.raw.to_vec())
}

// ---------------------------------------------------------------- debug key

const OID_SHA256_RSA: &str = "1.2.840.113549.1.1.11";

/// Builds a self-signed X.509 v3 certificate for `key`.
fn self_signed_cert(key: &RsaPrivateKey, common_name: &str, valid_years: u64) -> Result<Vec<u8>> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs();
    let spki = key.to_public_key().to_public_key_der()?;
    let name = der::seq(&[
        der::set(&[der::seq(&[der::oid("2.5.4.6"), der::tlv(der::PRINTABLE_STRING, b"US")])]),
        der::set(&[der::seq(&[der::oid("2.5.4.10"), der::tlv(der::UTF8_STRING, b"Android")])]),
        der::set(&[der::seq(&[der::oid("2.5.4.3"), der::tlv(der::UTF8_STRING, common_name.as_bytes())])]),
    ]);
    let alg = der::seq(&[der::oid(OID_SHA256_RSA), der::null()]);
    let mut serial = [0u8; 8];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut serial);
    serial[0] &= 0x7f;
    let tbs = der::seq(&[
        der::explicit(0, &der::uint(&[2])),
        der::uint(&serial),
        alg.clone(),
        name.clone(),
        der::seq(&[der::time(now - 86400), der::time(now + valid_years * 365 * 86400)]),
        name,
        spki.as_bytes().to_vec(),
    ]);
    let sig = SigningKey::<Sha256>::new(key.clone()).sign(&tbs).to_vec();
    Ok(der::seq(&[tbs, alg, der::bit_string(&sig)]))
}

/// Loads the cached debug key, generating it on first use.
pub fn debug_key(out_dir: &Path) -> Result<KeyAndCerts> {
    let dir = out_dir.join("debug-signing");
    let key_path = dir.join("debug-key.pk8");
    let cert_path = dir.join("debug-cert.der");
    if key_path.is_file() && cert_path.is_file() {
        let key = RsaPrivateKey::from_pkcs8_der(&std::fs::read(&key_path)?).context("reading cached debug key")?;
        let cert = std::fs::read(&cert_path)?;
        return Ok(KeyAndCerts { key, certs: vec![cert] });
    }
    eprintln!("apkbuild: generating debug signing key in {}", dir.display());
    std::fs::create_dir_all(&dir)?;
    let key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048)?;
    let cert = self_signed_cert(&key, "Coverture Debug", 30)?;
    std::fs::write(&key_path, key.to_pkcs8_der()?.as_bytes())?;
    std::fs::write(&cert_path, &cert)?;
    Ok(KeyAndCerts { key, certs: vec![cert] })
}

// -------------------------------------------------------------- release key

/// Parses a Java `.properties` file (`key=value` / `key: value`, `#`/`!`
/// comments, backslash escapes and line continuations).
pub fn parse_properties(text: &str) -> Vec<(String, Zeroizing<String>)> {
    let mut out = Vec::new();
    let mut logical = String::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if logical.is_empty() && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!')) {
            continue;
        }
        // A line ending in an odd number of backslashes continues.
        let trailing = trimmed.chars().rev().take_while(|&c| c == '\\').count();
        if trailing % 2 == 1 && lines.peek().is_some() {
            logical.push_str(&trimmed[..trimmed.len() - 1]);
            continue;
        }
        logical.push_str(trimmed);
        let raw = std::mem::take(&mut logical);
        // Split at the first unescaped '=', ':' or whitespace.
        let mut key = String::new();
        let mut chars = raw.chars().peekable();
        let mut value = Zeroizing::new(String::new());
        while let Some(c) = chars.next() {
            match c {
                '\\' => key.push(unescape(&mut chars)),
                '=' | ':' => break,
                c if c.is_whitespace() => {
                    while chars.peek().is_some_and(|c| c.is_whitespace()) {
                        chars.next();
                    }
                    if matches!(chars.peek(), Some('=') | Some(':')) {
                        chars.next();
                    }
                    break;
                }
                c => key.push(c),
            }
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        while let Some(c) = chars.next() {
            if c == '\\' { value.push(unescape(&mut chars)) } else { value.push(c) }
        }
        out.push((key, value));
    }
    out
}

fn unescape(chars: &mut std::iter::Peekable<std::str::Chars>) -> char {
    match chars.next() {
        Some('t') => '\t',
        Some('n') => '\n',
        Some('r') => '\r',
        Some('f') => '\x0c',
        Some('u') => {
            let hex: String = (0..4).filter_map(|_| chars.next()).collect();
            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}')
        }
        Some(c) => c,
        None => '\\',
    }
}

/// Where the release `keystore.properties` is looked for, in order.
pub fn properties_candidates(workspace: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(p) = std::env::var_os(PROPERTIES_ENV) {
        v.push(PathBuf::from(p));
        return v;
    }
    v.push(workspace.join("keystore.properties"));
    if let Some(parent) = workspace.parent() {
        v.push(parent.join("Coverture Signing Key (backup 2026-11-26)").join("keystore.properties"));
    }
    v
}

/// Loads the release key from `keystore.properties`.
pub fn release_key(workspace: &Path) -> Result<(KeyAndCerts, PathBuf)> {
    let candidates = properties_candidates(workspace);
    let Some(props_path) = candidates.iter().find(|p| p.is_file()).cloned() else {
        bail!(
            "no keystore.properties for release signing (looked at: {}). Set {PROPERTIES_ENV} to its path.",
            candidates.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
        );
    };
    let text = Zeroizing::new(std::fs::read_to_string(&props_path).with_context(|| format!("reading {}", props_path.display()))?);
    let props = parse_properties(&text);
    let get = |k: &str| -> Result<&Zeroizing<String>> {
        props.iter().find(|(key, _)| key == k).map(|(_, v)| v).with_context(|| format!("{} lacks `{k}`", props_path.display()))
    };
    let store_file = PathBuf::from(get("storeFile")?.as_str());
    let store_password = get("storePassword")?;
    let alias = get("keyAlias")?;
    let key_password = get("keyPassword")?;

    // storeFile: absolute, or relative to the properties file; if it doesn't
    // exist, a file of the same name next to the properties file (backups).
    let dir = props_path.parent().unwrap_or(Path::new("."));
    let mut options = vec![];
    if store_file.is_absolute() {
        options.push(store_file.clone());
    } else {
        options.push(dir.join(&store_file));
    }
    if let Some(name) = store_file.file_name() {
        options.push(dir.join(name));
    }
    let Some(store_path) = options.into_iter().find(|p| p.is_file()) else {
        bail!("keystore file named in {} not found", props_path.display());
    };
    let data = std::fs::read(&store_path).with_context(|| format!("reading {}", store_path.display()))?;
    let (key_der, certs) = pkcs12::load(&data, store_password, alias, key_password)
        .with_context(|| format!("opening keystore {}", store_path.display()))?;
    let key = RsaPrivateKey::from_pkcs8_der(&key_der).context("the keystore's private key is not an RSA PKCS#8 key")?;
    // Signer certificate: the one matching the private key, first.
    let public = key.to_public_key().to_public_key_der()?;
    let mut certs = certs;
    let pos = certs
        .iter()
        .position(|c| cert_public_key_der(c).map(|p| p == public.as_bytes()).unwrap_or(false))
        .context("no certificate in the keystore matches the private key")?;
    let leaf = certs.remove(pos);
    certs.insert(0, leaf);
    Ok((KeyAndCerts { key, certs }, store_path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties() {
        let p = parse_properties("# c\n storeFile = C\\:/a b/k.jks\nkeyAlias:alias\nx\\\n  y=1\\u0041\nempty=\n");
        let get = |k: &str| p.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str().to_string());
        assert_eq!(get("storeFile").as_deref(), Some("C:/a b/k.jks"));
        assert_eq!(get("keyAlias").as_deref(), Some("alias"));
        assert_eq!(get("xy").as_deref(), Some("1A"));
        assert_eq!(get("empty").as_deref(), Some(""));
    }

    #[test]
    fn self_signed_roundtrip_and_v2() {
        // A small key keeps the test fast; production keys are 2048-bit.
        let key = RsaPrivateKey::new(&mut rand::rngs::OsRng, 1024).unwrap();
        let cert = self_signed_cert(&key, "Test", 1).unwrap();
        assert_eq!(cert_public_key_der(&cert).unwrap(), key.to_public_key().to_public_key_der().unwrap().as_bytes());
        let signer = KeyAndCerts { key, certs: vec![cert] };

        let mut w = crate::zip::Writer::new();
        w.add("AndroidManifest.xml", &[1u8; 5000], crate::zip::Store::Deflate).unwrap();
        w.add("big", &vec![7u8; 3 * 1024 * 1024 + 5], crate::zip::Store::Aligned(4)).unwrap();
        let (zip, _) = w.finish().unwrap();
        let signed = v2::sign(&zip, &signer).unwrap();
        let v = v2::verify(&signed).unwrap();
        assert_eq!(v.cert_sha256.len(), 1);
        // Still a valid zip with intact entries.
        assert_eq!(crate::zip::read_all(&signed).unwrap().len(), 2);
        // Any modification is detected.
        let mut bad = signed.clone();
        bad[100] ^= 1;
        assert!(v2::verify(&bad).is_err());
        assert!(v2::verify(&zip).is_err());
    }
}
