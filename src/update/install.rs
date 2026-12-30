//! How this calzero is installed, which decides how it is updated: from
//! where its binary is and which package database, if any, lists it.

use std::fs::Metadata;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::Version;

/// Where calzero's repositories live (README, "Updates").
pub const REPOSITORY_HOST: &str = "petronijus.github.io/calzero-packages";

/// The program this process runs, as it was when it started: an update puts
/// another one in its place, and the system then names the old one
/// `… (deleted)` (Linux) or not at all.
#[derive(Debug)]
pub struct Running {
    exe: Option<PathBuf>,
    /// Which file it is, wherever it is moved to.
    pub(crate) file: Option<FileId>,
}

/// A file, whatever its name: its device and number on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileId(u64, u64);

impl From<Metadata> for FileId {
    fn from(m: Metadata) -> Self {
        FileId(m.dev(), m.ino())
    }
}

impl FileId {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        path.metadata().ok().map(Self::from)
    }
}

impl Running {
    /// Looked up once, the first time it is asked for: a calzero that may
    /// be replaced while it runs asks as it starts.
    pub fn this() -> &'static Self {
        static THIS: OnceLock<Running> = OnceLock::new();
        THIS.get_or_init(|| {
            let exe = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
            let file = exe.as_deref().and_then(FileId::of);
            Running { exe, file }
        })
    }
}

/// How this calzero is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// `calzero.app` on macOS, in a folder the user can write to.
    MacApp { bundle: PathBuf },
    /// The release's tar.gz unpacked into `prefix` (`prefix/bin/calzero`),
    /// which the user can write to: `~/.local`, say.
    Tarball { prefix: PathBuf },
    /// A package the system's package manager owns.
    Package(Package),
    /// Anything else: an app in a folder the user cannot write to, a
    /// binary somewhere else.
    Other,
}

/// The package manager that owns calzero, and whether it gets calzero's
/// updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Package {
    /// A deb; `repo`: the system lists calzero's apt repository.
    Apt { repo: bool },
    /// An rpm; `repo`: the system lists calzero's dnf repository.
    Dnf { repo: bool },
    /// An Arch package; `aur`: calzero-bin from the AUR, else calzero
    /// itself, and `repo`: pacman.conf lists calzero's pacman repository.
    Pacman { aur: bool, repo: bool },
}

impl Package {
    /// The command that updates it, when the system gets calzero's
    /// updates; `None` when it must first be set up to.
    pub fn command(self) -> Option<&'static str> {
        match self {
            Package::Apt { repo: true } => {
                Some("sudo apt update && sudo apt install --only-upgrade calzero")
            }
            Package::Dnf { repo: true } => Some("sudo dnf upgrade --refresh calzero"),
            Package::Pacman { aur: true, .. } => Some("yay -Syu calzero-bin"),
            Package::Pacman { repo: true, .. } => Some("sudo pacman -Syu"),
            Package::Apt { repo: false }
            | Package::Dnf { repo: false }
            | Package::Pacman { repo: false, .. } => None,
        }
    }
}

impl Install {
    /// This calzero's, from where it was started; one that is not there
    /// any more was removed, and is not put back. Blocking (reads the
    /// package databases).
    pub fn detect() -> Self {
        match &Running::this().exe {
            Some(exe) if exe.is_file() => Self::classify(exe, &System),
            _ => Install::Other,
        }
    }

    /// Whether calzero replaces itself here, rather than the system's
    /// package manager or the user.
    pub fn updates_itself(&self) -> bool {
        self.folder().is_some()
    }

    /// Where one that updates itself lays the new calzero out.
    pub(crate) fn folder(&self) -> Option<&Path> {
        match self {
            Install::MacApp { bundle } => bundle.parent(),
            Install::Tarball { prefix } => Some(prefix),
            Install::Package(_) | Install::Other => None,
        }
    }

    /// The file of a release this install updates itself from.
    pub fn asset_name(&self, version: Version) -> Option<String> {
        match self {
            Install::MacApp { .. } => Some(format!("calzero-{version}-macos-universal.dmg")),
            Install::Tarball { .. } => {
                let arch = match std::env::consts::ARCH {
                    "x86_64" => "x86_64",
                    "aarch64" => "aarch64",
                    _ => return None,
                };
                Some(format!("calzero-{version}-linux-{arch}.tar.gz"))
            }
            _ => None,
        }
    }

    pub(crate) fn classify(exe: &Path, probe: &impl Probe) -> Self {
        // …/calzero.app/Contents/MacOS/calzero
        if probe.is_macos() {
            let bundle = exe
                .parent()
                .and_then(Path::parent)
                .and_then(Path::parent)
                .filter(|b| b.extension().is_some_and(|e| e == "app"));
            // The app itself too: one that another user installed can be
            // neither moved aside nor removed.
            let ours =
                |b: &Path| b.parent().is_some_and(|dir| probe.writable(dir)) && probe.may_change(b);
            return match bundle {
                Some(b) if ours(b) => Install::MacApp {
                    bundle: b.to_owned(),
                },
                _ => Install::Other,
            };
        }
        if let Some(package) = probe.package_of(exe) {
            return Install::Package(package);
        }
        // …/prefix/bin/calzero, prefix the user's to write and one the
        // tar.gz was unpacked into (its share/calzero): not any `~/bin`,
        // whose prefix would be the home folder.
        let prefix = exe
            .parent()
            .filter(|bin| bin.file_name().is_some_and(|n| n == "bin"))
            .and_then(Path::parent);
        match prefix {
            Some(p)
                if probe.is_dir(&p.join("share/calzero"))
                    && probe.writable(p)
                    && probe.writable(&p.join("bin")) =>
            {
                Install::Tarball {
                    prefix: p.to_owned(),
                }
            }
            _ => Install::Other,
        }
    }
}

/// What detection asks of the system: an interface so it can be tested
/// without one.
pub(crate) trait Probe {
    fn is_macos(&self) -> bool;
    /// Whether the user can create files in `dir`.
    fn writable(&self, dir: &Path) -> bool;
    /// Whether the user has the right to change `dir`, asked without
    /// touching it: a file made in an app would break its signature.
    fn may_change(&self, dir: &Path) -> bool;
    /// The package that owns `exe`, if a package manager does.
    fn package_of(&self, exe: &Path) -> Option<Package>;
    /// Whether `dir` is a directory.
    fn is_dir(&self, dir: &Path) -> bool;
}

/// The running system.
struct System;

impl Probe for System {
    fn is_macos(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn writable(&self, dir: &Path) -> bool {
        // Created and removed again: the only reliable answer (ACLs,
        // read-only mounts, sandboxes).
        let probe = dir.join(format!(".calzero-write-{}", std::process::id()));
        let made = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe)
            .is_ok();
        if made {
            let _ = std::fs::remove_file(&probe);
        }
        made
    }

    fn may_change(&self, dir: &Path) -> bool {
        rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
    }

    fn is_dir(&self, dir: &Path) -> bool {
        dir.is_dir()
    }

    fn package_of(&self, exe: &Path) -> Option<Package> {
        let exe = exe.to_string_lossy();
        let dpkg = Path::new("/var/lib/dpkg/info");
        let listed = |list: &Path| {
            std::fs::read_to_string(list).is_ok_and(|l| l.lines().any(|line| line == exe))
        };
        if ["calzero.list", "calzero:amd64.list", "calzero:arm64.list"]
            .iter()
            .any(|f| listed(&dpkg.join(f)))
        {
            return Some(Package::Apt {
                repo: lists_repository(
                    Path::new("/etc/apt/sources.list.d"),
                    Some(Path::new("/etc/apt/sources.list")),
                ),
            });
        }
        if let Some(aur) = pacman_owner(Path::new("/var/lib/pacman/local"), &exe) {
            return Some(Package::Pacman {
                aur,
                repo: pacman_lists_repository(
                    Path::new("/etc/pacman.d"),
                    Path::new("/etc/pacman.conf"),
                ),
            });
        }
        if rpm_owns(&exe) {
            return Some(Package::Dnf {
                repo: lists_repository(Path::new("/etc/yum.repos.d"), None),
            });
        }
        None
    }
}

/// Whether a file in `dir` (or `extra`) names calzero's repository.
pub(crate) fn lists_repository(dir: &Path, extra: Option<&Path>) -> bool {
    let names = |path: &Path| {
        std::fs::read_to_string(path).is_ok_and(|text| {
            text.lines()
                .map(str::trim)
                .any(|l| !l.starts_with('#') && l.contains(REPOSITORY_HOST))
        })
    };
    let in_dir = std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.path().is_file() && names(&e.path()))
    });
    in_dir || extra.is_some_and(names)
}

/// Whether pacman.conf (or a file in `dir`, which it may include) has a
/// `[calzero]` repository: calzero's own on GitHub Pages, or somebody's
/// mirror, wherever its server is. Either way `pacman -Syu` brings the
/// update.
pub(crate) fn pacman_lists_repository(dir: &Path, conf: &Path) -> bool {
    let names = |path: &Path| {
        std::fs::read_to_string(path).is_ok_and(|text| {
            text.lines()
                .map(|l| l.split('#').next().unwrap_or_default().trim())
                .any(|l| l == "[calzero]")
        })
    };
    names(conf)
        || std::fs::read_dir(dir).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|e| e.path().is_file() && names(&e.path()))
        })
}

/// The pacman package that lists `exe`: `Some(true)` for calzero-bin,
/// `Some(false)` for calzero; `None` when neither does.
pub(crate) fn pacman_owner(local: &Path, exe: &str) -> Option<bool> {
    let rel = exe.strip_prefix('/')?;
    for entry in std::fs::read_dir(local).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // `<name>-<pkgver>-<pkgrel>`
        let mut parts = name.rsplitn(3, '-');
        let (Some(_rel), Some(_ver), Some(pkg)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if pkg != "calzero" && pkg != "calzero-bin" {
            continue;
        }
        let files = std::fs::read_to_string(entry.path().join("files")).unwrap_or_default();
        if files.lines().any(|l| l == rel) {
            return Some(pkg == "calzero-bin");
        }
    }
    None
}

/// Whether rpm says a package named calzero owns `exe`.
fn rpm_owns(exe: &str) -> bool {
    if !Path::new("/usr/bin/rpm").exists() {
        return false;
    }
    std::process::Command::new("/usr/bin/rpm")
        .args(["-qf", "--queryformat", "%{NAME}", exe])
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|o| o.status.success() && o.stdout == b"calzero")
}
