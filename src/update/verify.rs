//! Whether a release's files are calzero's own: `SHA256SUMS`, signed with
//! calzero's minisign key, lists every file's SHA-256; its trusted comment
//! names the release (`calzero v0.17.0`), so an older release's signed list
//! cannot pass for a newer one.

use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use super::{Error, Version};

/// The checksums of every file of a release.
pub const SUMS: &str = "SHA256SUMS";
/// Their signature.
pub const SIGNATURE: &str = "SHA256SUMS.minisig";

/// What the signature's trusted comment says for `version`.
pub fn trusted_comment(version: Version) -> String {
    format!("calzero {}", version.tag())
}

/// A release's checksums, from a list whose signature was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sums(Vec<(String, [u8; 32])>);

impl Sums {
    /// `sums` (the `SHA256SUMS` text) when `signature` is a valid
    /// signature of it by `public_key` naming `version`.
    pub fn verified(
        sums: &[u8],
        signature: &str,
        public_key: &str,
        version: Version,
    ) -> Result<Self, Error> {
        let key = minisign_verify::PublicKey::from_base64(public_key.trim())
            .map_err(|e| Error::Untrusted(format!("calzero's update key is unreadable ({e})")))?;
        let signature = minisign_verify::Signature::decode(signature)
            .map_err(|e| Error::Untrusted(format!("its signature is unreadable ({e})")))?;
        key.verify(sums, &signature, false).map_err(|_| {
            Error::Untrusted("its checksums are not signed by calzero's key".into())
        })?;
        if signature.trusted_comment().trim() != trusted_comment(version) {
            return Err(Error::Untrusted(format!(
                "its signature is for another release ({:?})",
                signature.trusted_comment()
            )));
        }
        let text =
            std::str::from_utf8(sums).map_err(|_| Error::Format("checksums (not text)".into()))?;
        Self::parse(text)
    }

    /// `sha256sum` lines: 64 hex digits, two spaces (or a space and `*`),
    /// the file name.
    fn parse(text: &str) -> Result<Self, Error> {
        let mut out = Vec::new();
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let (hex, name) = line
                .split_once(' ')
                .ok_or_else(|| Error::Format(format!("checksum line {line:?}")))?;
            let name = name.trim_start_matches([' ', '*']);
            let digest =
                decode_hex(hex).ok_or_else(|| Error::Format(format!("checksum line {line:?}")))?;
            out.push((name.to_owned(), digest));
        }
        Ok(Self(out))
    }

    /// The checksum of the file `name`.
    pub fn of(&self, name: &str) -> Option<[u8; 32]> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, d)| *d)
    }

    /// Checks the downloaded file `path` against the checksum of `name`.
    pub fn check(&self, name: &str, path: &Path) -> Result<(), Error> {
        let want = self
            .of(name)
            .ok_or_else(|| Error::Untrusted(format!("{name} is not in the signed checksums")))?;
        if sha256_of(path)? != want {
            return Err(Error::Untrusted(format!(
                "{name} does not match its signed checksum"
            )));
        }
        Ok(())
    }
}

/// The SHA-256 of the file at `path`.
pub fn sha256_of(path: &Path) -> Result<[u8; 32], Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().into())
}

fn decode_hex(hex: &str) -> Option<[u8; 32]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, pair) in bytes.chunks(2).enumerate() {
        let digit = |c: u8| (c as char).to_digit(16);
        out[i] = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(out)
}
