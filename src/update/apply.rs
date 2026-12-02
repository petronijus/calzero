//! Installing an available release over this calzero, for the installs
//! that update themselves ([`Install::MacApp`], [`Install::Tarball`]).
//!
//! [`stage`] downloads and checks everything and lays the new calzero out
//! next to the old one, on the same disk; nothing that runs is touched
//! until every check passed. [`install`] then swaps it in, with renames:
//! the running program keeps its old files until it quits, and
//! [`restart`] starts the new one once it has. Blocking: run off the UI
//! thread.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::verify::{self, Sums};
use super::{Available, Error, Install, PUBLIC_KEY, SIGN_TEAM, Version};

/// A new calzero, checked and laid out beside the old one.
#[derive(Debug)]
pub struct Staged {
    version: Version,
    /// Where the download and the unpacked files are; removed after.
    work: PathBuf,
    target: Target,
}

#[derive(Debug)]
enum Target {
    /// The new `calzero.app` (`staged`), to replace `bundle`.
    App { staged: PathBuf, bundle: PathBuf },
    /// The tar.gz's `usr/` tree (`tree`), to copy over `prefix`.
    Tree { tree: PathBuf, prefix: PathBuf },
}

impl Staged {
    pub fn version(&self) -> Version {
        self.version
    }
}

/// Downloads `available`'s release for this install, checks its signature,
/// its checksum and the program in it, and lays it out to [`install`].
pub fn stage(available: &Available) -> Result<Staged, Error> {
    let key = PUBLIC_KEY.ok_or(Error::NotHere)?;
    let version = available.release.version;
    let name = available
        .install
        .asset_name(version)
        .ok_or(Error::NotHere)?;
    let url_of = |file: &str| {
        available
            .release
            .asset(file)
            .map(|a| a.url.clone())
            .ok_or_else(|| Error::Format(format!("release without {file}")))
    };
    let sums = fetch_text(&url_of(verify::SUMS)?)?;
    let signature = fetch_text(&url_of(verify::SIGNATURE)?)?;
    let sums = Sums::verified(sums.as_bytes(), &signature, key, version)?;

    let cache = crate::avatars::cache_home()
        .ok_or_else(|| Error::Io("no home directory".into()))?
        .join(crate::avatars::APP_DIR)
        .join("update");
    std::fs::create_dir_all(&cache)?;
    let download = cache.join(&name);
    match crate::http::download_blocking(&url_of(&name)?, &download) {
        Ok(200..=299) => {}
        Ok(status) => return Err(Error::Network(format!("{name}: HTTP {status}"))),
        Err(e) => return Err(Error::Network(format!("{name}: {e}"))),
    }
    let checked = sums.check(&name, &download);
    if checked.is_err() {
        let _ = std::fs::remove_file(&download);
    }
    checked?;

    let staged = match &available.install {
        Install::MacApp { bundle } => stage_app(&download, bundle, version),
        Install::Tarball { prefix } => stage_tree(&download, prefix, version),
        _ => Err(Error::NotHere),
    };
    let _ = std::fs::remove_file(&download);
    staged
}

/// The app out of the disk image, beside `bundle`, checked: signed by
/// calzero's team, accepted by Gatekeeper, the version it says it is.
fn stage_app(dmg: &Path, bundle: &Path, version: Version) -> Result<Staged, Error> {
    let team = SIGN_TEAM.ok_or(Error::NotHere)?;
    let dir = bundle.parent().ok_or(Error::NotHere)?;
    let work = dir.join(".calzero-update");
    let mount = work.join("image");
    // An image a broken attempt left attached would keep `work` busy.
    if mount.is_dir() {
        detach(&mount);
    }
    remove_all(&work)?;
    std::fs::create_dir_all(&work)?;
    std::fs::create_dir_all(&mount)?;
    let staged = work.join("calzero.app");
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet"])
        .arg("-mountpoint")
        .arg(&mount)
        .arg(dmg))?;
    let copied = run(Command::new("/usr/bin/ditto")
        .arg(mount.join("calzero.app"))
        .arg(&staged));
    detach(&mount);
    copied?;
    let requirement =
        format!("=anchor apple generic and certificate leaf[subject.OU] = \"{team}\"");
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R"])
        .arg(&requirement)
        .arg(&staged))
    .map_err(|e| Error::Untrusted(format!("the new app is not signed by calzero's team ({e})")))?;
    run(Command::new("/usr/sbin/spctl")
        .args(["--assess", "--type", "execute"])
        .arg(&staged))
    .map_err(|e| Error::Untrusted(format!("Gatekeeper refuses the new app ({e})")))?;
    says_version(&staged.join("Contents/MacOS/calzero"), version)?;
    Ok(Staged {
        version,
        work,
        target: Target::App {
            staged,
            bundle: bundle.to_owned(),
        },
    })
}

/// The tar.gz unpacked inside `prefix`, its program checked.
fn stage_tree(tarball: &Path, prefix: &Path, version: Version) -> Result<Staged, Error> {
    let work = prefix.join(".calzero-update");
    remove_all(&work)?;
    std::fs::create_dir_all(&work)?;
    run(Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(&work)
        .arg("--no-same-owner"))?;
    let tree = work
        .join(format!(
            "calzero-{version}-linux-{}",
            std::env::consts::ARCH
        ))
        .join("usr");
    says_version(&tree.join("bin/calzero"), version)?;
    Ok(Staged {
        version,
        work,
        target: Target::Tree {
            tree,
            prefix: prefix.to_owned(),
        },
    })
}

/// Detaches the image at `mount`, by force when it is held.
fn detach(mount: &Path) {
    let quiet = run(Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet"])
        .arg(mount));
    if quiet.is_err() {
        let _ = run(Command::new("/usr/bin/hdiutil")
            .args(["detach", "-force", "-quiet"])
            .arg(mount));
    }
}

/// Puts the staged calzero in place of this one; the program to start.
/// The app is swapped with two renames (the old one back if the second
/// fails); the tar.gz's files are replaced one by one, the program last,
/// so a failure part way leaves the old program with some new files
/// beside it, which it runs with as before.
pub fn install(staged: Staged) -> Result<PathBuf, Error> {
    let started = match &staged.target {
        Target::App {
            staged: app,
            bundle,
        } => {
            let old = staged.work.join("old.app");
            std::fs::rename(bundle, &old)?;
            if let Err(e) = std::fs::rename(app, bundle) {
                // The old one back: calzero stays where it was.
                let _ = std::fs::rename(&old, bundle);
                return Err(e.into());
            }
            bundle.clone()
        }
        Target::Tree { tree, prefix } => {
            copy_tree(tree, prefix)?;
            prefix.join("bin/calzero")
        }
    };
    let _ = remove_all(&staged.work);
    Ok(started)
}

/// Gives up a staged update: its files go.
pub fn discard(staged: Staged) {
    let _ = remove_all(&staged.work);
}

/// Starts `program` once this process has ended (calzero runs once: a
/// second one started before would only bring this window forward).
pub fn restart(program: &Path) -> Result<(), Error> {
    let pid = std::process::id().to_string();
    let start = if program.extension().is_some_and(|e| e == "app") {
        "exec /usr/bin/open -n \"$2\""
    } else {
        "exec \"$2\""
    };
    let script = format!("while kill -0 \"$1\" 2>/dev/null; do sleep 0.2; done; {start}");
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .arg("calzero-restart")
        .arg(pid)
        .arg(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}

/// Every file under `tree` copied to the same place under `prefix`, each
/// written beside its destination and renamed over it, so a file is
/// either the old one or the whole new one; `bin/calzero` last, so the
/// program changes only once everything else did.
pub(crate) fn copy_tree(tree: &Path, prefix: &Path) -> Result<(), Error> {
    let program = Path::new("bin/calzero");
    let mut last = None;
    let mut stack = vec![tree.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let rel = path
                .strip_prefix(tree)
                .map_err(|_| Error::Io("a file outside the update".into()))?;
            let dest = prefix.join(rel);
            let kind = entry.file_type()?;
            if kind.is_dir() {
                std::fs::create_dir_all(&dest)?;
                stack.push(path);
            } else if kind.is_file() {
                if rel == program {
                    last = Some((path, dest));
                } else {
                    replace(&path, &dest)?;
                }
            }
        }
    }
    match last {
        Some((path, dest)) => replace(&path, &dest),
        None => Ok(()),
    }
}

/// `dest` becomes a copy of `path`: written beside it, renamed over it.
fn replace(path: &Path, dest: &Path) -> Result<(), Error> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fresh = dest.with_file_name(format!(".{name}.calzero-new"));
    std::fs::copy(path, &fresh)?;
    std::fs::rename(&fresh, dest)?;
    Ok(())
}

/// Whether `program --version` names `version`: the right file, and one
/// that runs here.
fn says_version(program: &Path, version: Version) -> Result<(), Error> {
    let out = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Tool(format!("the new calzero does not start ({e})")))?;
    let line = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && line.starts_with(&format!("calzero {version} ")) {
        Ok(())
    } else {
        Err(Error::Untrusted(format!(
            "the new calzero says it is {:?}",
            line.trim()
        )))
    }
}

fn fetch_text(url: &str) -> Result<String, Error> {
    let reply = crate::http::get_blocking(url, "application/octet-stream")
        .map_err(|e| Error::Network(e.to_string()))?;
    match reply.status {
        200..=299 => Ok(reply.body),
        status => Err(Error::Network(format!("HTTP {status}"))),
    }
}

/// Runs a system tool; its error output when it fails.
fn run(command: &mut Command) -> Result<(), Error> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Tool(format!("{name}: {e}")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::Tool(format!(
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// Removes `dir` and everything in it, if it is there: only calzero's own
/// working directory, of files it downloaded and unpacked itself.
fn remove_all(dir: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
