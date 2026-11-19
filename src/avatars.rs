//! Guests' photos on disk, for the event card's avatars.
//!
//! A photo is fetched once from the address a People source gave
//! ([`crate::people::Person::photo`]) and kept in the user's cache
//! directory (`$XDG_CACHE_HOME/calzero/avatars`, else
//! `~/.cache/calzero/avatars`), named by a hash of the address it belongs
//! to; it is fetched again after [`MAX_AGE_DAYS`]. Only Google's photo
//! hosts are fetched from (the address comes from Google, but calzero
//! never fetches whatever a link says), with no credentials, and only an
//! image of a sane size is kept. Blocking: call off the UI thread.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};

/// A cached photo older than this is fetched again.
pub const MAX_AGE_DAYS: u64 = 30;
/// The largest photo kept.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Whether a photo may be fetched from `url`: https on Google's photo
/// hosts (`*.googleusercontent.com`), nothing that could make a client
/// read another host than the one shown.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains(['\\', '@', '%', ':']) {
        return false;
    }
    let host = authority.to_ascii_lowercase();
    host.ends_with(".googleusercontent.com")
}

/// The cache directory, `None` without a home.
pub fn cache_dir() -> Option<PathBuf> {
    Some(cache_home()?.join(APP_DIR).join("avatars"))
}

/// The app's directory under the cache home.
pub(crate) const APP_DIR: &str = "calzero";

/// `$XDG_CACHE_HOME`, falling back to `~/.cache`.
pub(crate) fn cache_home() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
}

/// Where `email`'s photo is kept in `dir`.
pub fn path_in(dir: &Path, email: &str) -> PathBuf {
    let digest = Sha256::digest(email.trim().to_ascii_lowercase().as_bytes());
    let name: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    dir.join(format!("{name}.img"))
}

/// `email`'s photo, when one is kept and is not older than
/// [`MAX_AGE_DAYS`].
pub fn cached(dir: &Path, email: &str) -> Option<PathBuf> {
    let path = path_in(dir, email);
    let age = std::fs::metadata(&path)
        .ok()?
        .modified()
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .unwrap_or_default();
    (age < Duration::from_secs(MAX_AGE_DAYS * 24 * 3600)).then_some(path)
}

/// Fetches `email`'s photo from `url` into `dir` and returns where it is.
pub fn fetch(dir: &Path, email: &str, url: &str) -> Result<PathBuf, String> {
    if !allowed(url) {
        return Err("not a Google photo address".into());
    }
    let mut response = crate::http::agent()
        .get(url)
        .call()
        .map_err(|e| e.to_string())?;
    if response.status().as_u16() != 200 {
        return Err(format!("status {}", response.status().as_u16()));
    }
    let image = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("image/"));
    if !image {
        return Err("not an image".into());
    }
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_BYTES {
        return Err("no image of a sane size".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = path_in(dir, email);
    // Written beside it, then moved over the old copy of this cache's own
    // file: a reader never sees half a photo.
    let partial = path.with_extension("part");
    std::fs::write(&partial, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_google_photo_hosts_are_fetched_from() {
        assert!(allowed("https://lh3.googleusercontent.com/a/ACg8oc=s100"));
        assert!(!allowed("http://lh3.googleusercontent.com/a/x"));
        assert!(!allowed("https://evil.example/lh3.googleusercontent.com"));
        assert!(!allowed("https://lh3.googleusercontent.com@evil.example/x"));
        assert!(!allowed("https://googleusercontent.com.evil.example/x"));
        assert!(!allowed("https://lh3.googleusercontent.com:8080/x"));
    }

    #[test]
    fn a_photo_is_kept_under_a_hash_of_its_address() {
        let dir = Path::new("/cache");
        assert_eq!(
            path_in(dir, "Pat@Example.com"),
            path_in(dir, " pat@example.com")
        );
        let p = path_in(dir, "pat@example.com");
        assert!(p.starts_with(dir) && !p.to_string_lossy().contains("pat"));
    }
}
