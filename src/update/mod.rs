//! Updates: which calzero is the newest release, and how this one gets it.
//!
//! Only an official build looks (one of the packages on calzero's GitHub
//! releases, `tools/dev/package-public.sh`, `package-macos.sh`): it carries
//! the public key the releases are signed with (`CALZERO_UPDATE_PUBKEY`,
//! compiled in like every other key, `docs/development.md`, "Releasing").
//! A build from source tracks its own checkout and never asks.
//!
//! Once a day ([`Pace`]) the window asks GitHub for the latest release
//! ([`check_since`], off the UI thread). What a newer one means depends on
//! how calzero is installed ([`Install`]):
//!
//! - an app on macOS, or the tar.gz unpacked where the user can write,
//!   updates itself ([`apply`]), unasked unless the user turned that off:
//!   the release's `SHA256SUMS` must carry a
//!   valid signature of calzero's key and name that release, the download
//!   must match it, and on macOS the new app must be signed by calzero's
//!   Developer ID team and notarized, before anything is replaced;
//! - a deb, rpm or Arch package is the package manager's to update: the
//!   window says the command, or how to add calzero's repository when the
//!   system does not have it yet.

pub mod apply;
pub mod install;
pub mod verify;

use std::fmt;

use jiff::{SignedDuration, Timestamp};

use crate::version;

pub use install::{Install, Package, Running};

/// The repository the releases are published on.
pub const REPO: &str = "petronijus/calzero";

/// The latest release, as GitHub's API says it (drafts and pre-releases
/// left out).
pub const LATEST_URL: &str = "https://api.github.com/repos/petronijus/calzero/releases/latest";

/// The stored setting: the release the user said "Not now" to.
pub const KEY_DISMISSED: &str = "update.dismissed";

/// How to get updates through a package manager (README, "Install").
pub const REPOSITORY_HELP: &str = "https://github.com/petronijus/calzero#updates";

/// The minisign public key (base64) the releases' `SHA256SUMS` are signed
/// with; only official builds carry it.
pub const PUBLIC_KEY: Option<&str> = option_env!("CALZERO_UPDATE_PUBKEY");

/// The Apple Developer ID team the macOS app is signed by; the macOS build
/// carries it.
pub const SIGN_TEAM: Option<&str> = option_env!("CALZERO_SIGN_TEAM");

/// Whether this build looks for updates at all: an official build, from a
/// known commit.
pub fn enabled() -> bool {
    PUBLIC_KEY.is_some_and(|k| !k.is_empty()) && version::THIS.is_release_build()
}

/// A release version, `MAJOR.MINOR.PATCH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u64, pub u64, pub u64);

impl Version {
    /// `0.16.1`, or a tag `v0.16.1`.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.strip_prefix('v').unwrap_or(s);
        let mut parts = s.split('.').map(|p| p.parse::<u64>().ok());
        let v = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(v)
    }

    /// This build's.
    pub fn this() -> Option<Self> {
        Self::parse(version::THIS.version)
    }

    pub fn tag(self) -> String {
        format!("v{self}")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// A published release: its version, its page and its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// Its page on GitHub, the notes.
    pub page: String,
    pub assets: Vec<Asset>,
}

/// One file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    pub url: String,
}

impl Release {
    /// From GitHub's answer for a release (`releases/latest`).
    pub fn from_github(json: &str) -> Result<Self, Error> {
        #[derive(serde::Deserialize)]
        struct Raw {
            tag_name: String,
            html_url: String,
            #[serde(default)]
            draft: bool,
            #[serde(default)]
            prerelease: bool,
            #[serde(default)]
            assets: Vec<RawAsset>,
        }
        #[derive(serde::Deserialize)]
        struct RawAsset {
            name: String,
            browser_download_url: String,
        }
        let raw: Raw =
            serde_json::from_str(json).map_err(|e| Error::Format(format!("the release: {e}")))?;
        if raw.draft || raw.prerelease {
            return Err(Error::Format(
                "the latest release is not a final one".into(),
            ));
        }
        let version = Version::parse(&raw.tag_name)
            .ok_or_else(|| Error::Format(format!("a release tag {:?}", raw.tag_name)))?;
        // Files come from GitHub's own download host only.
        let trusted =
            |url: &str| url.starts_with(&format!("https://github.com/{REPO}/releases/download/"));
        Ok(Self {
            version,
            page: raw.html_url,
            assets: raw
                .assets
                .into_iter()
                .filter(|a| trusted(&a.browser_download_url))
                .map(|a| Asset {
                    name: a.name,
                    url: a.browser_download_url,
                })
                .collect(),
        })
    }

    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

/// A release newer than this build, and what this install does about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Available {
    pub release: Release,
    pub install: Install,
}

/// What the window offers for an available release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum How {
    /// Download, check and replace calzero, then start the new one.
    Restart,
    /// A command for the terminal: the package manager updates it.
    Command(String),
    /// The system has no calzero repository: the page that says how to
    /// add it (or, without a package manager, where to download).
    Help(String),
}

impl Available {
    pub fn how(&self) -> How {
        match &self.install {
            install
                if install.updates_itself()
                    && self
                        .install
                        .asset_name(self.release.version)
                        .is_some_and(|name| self.release.asset(&name).is_some())
                    && self.release.asset(verify::SUMS).is_some()
                    && self.release.asset(verify::SIGNATURE).is_some() =>
            {
                How::Restart
            }
            Install::Package(p) => match p.command() {
                Some(command) => How::Command(command.to_owned()),
                None => How::Help(REPOSITORY_HELP.to_owned()),
            },
            _ => How::Help(self.release.page.clone()),
        }
    }
}

/// Why looking for or applying an update failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// GitHub could not be reached, or answered with an error.
    Network(String),
    /// An answer or a file was not what a release looks like.
    Format(String),
    /// A signature or a checksum did not match: nothing is installed.
    Untrusted(String),
    /// Writing the new calzero failed.
    Io(String),
    /// A system tool (hdiutil, codesign, tar) failed.
    Tool(String),
    /// Another calzero is installing one now.
    Busy,
    /// This install cannot update itself.
    NotHere,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Network(why) => write!(f, "GitHub could not be reached: {why}"),
            Error::Format(why) => write!(f, "unexpected {why}"),
            Error::Untrusted(why) => write!(f, "not installed, {why}"),
            Error::Io(why) => write!(f, "{why}"),
            Error::Tool(why) => write!(f, "{why}"),
            Error::Busy => f.write_str("another calzero is installing an update"),
            Error::NotHere => f.write_str("this calzero cannot update itself"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e.to_string())
    }
}

/// How often a newer release is looked for.
pub const EVERY: SignedDuration = SignedDuration::from_hours(24);

/// When to look next. Told by the clock, not by a timer, which stands
/// still while the machine sleeps; a clock set back does not put it off.
#[derive(Debug, Default)]
pub struct Pace {
    /// When GitHub last answered; a look that got no answer does not count.
    answered: Option<Timestamp>,
    /// How many downloads in a row broke off that nobody had asked for.
    broken: u32,
}

impl Pace {
    pub fn due(&self, now: Timestamp) -> bool {
        // The whole file each time: an hour later, then two, four, …
        let wait = match self.broken {
            0 => EVERY,
            n => SignedDuration::from_hours(1 << (n - 1).min(5)).min(EVERY),
        };
        self.answered
            .is_none_or(|at| !(SignedDuration::ZERO..wait).contains(&now.duration_since(at)))
    }

    /// The look begun at `at` got an answer.
    pub fn answered(&mut self, at: Timestamp) {
        self.answered = Some(at);
    }

    pub fn download_broke(&mut self) {
        self.broken = self.broken.saturating_add(1);
    }

    /// Nothing is left to download.
    pub fn settled(&mut self) {
        self.broken = 0;
    }
}

/// Asks GitHub for the latest release; `Some` when it is newer than this
/// build, with how this install gets it. Blocking: run it off the UI
/// thread.
pub fn check() -> Result<Option<Available>, Error> {
    check_since(Version::this())
}

/// As [`check`], for one newer than `have`, which may be installed already
/// without running yet.
pub fn check_since(have: Option<Version>) -> Result<Option<Available>, Error> {
    let reply = crate::http::get_blocking(LATEST_URL, "application/vnd.github+json")
        .map_err(|e| Error::Network(e.to_string()))?;
    if reply.status != 200 {
        return Err(Error::Network(format!("HTTP {}", reply.status)));
    }
    let release = Release::from_github(&reply.body)?;
    Ok(newer(release, have, Install::detect))
}

/// `release` when it is newer than `have`, with the install detected.
fn newer(
    release: Release,
    have: Option<Version>,
    detect: impl FnOnce() -> Install,
) -> Option<Available> {
    (Some(release.version) > have).then(|| Available {
        release,
        install: detect(),
    })
}

#[cfg(test)]
mod tests;
