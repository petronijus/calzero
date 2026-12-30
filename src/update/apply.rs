//! Installing an available release over this calzero, for the installs
//! that update themselves ([`Install::MacApp`], [`Install::Tarball`]).
//!
//! [`stage`] downloads and checks everything and lays the new calzero out
//! next to the old one, on the same disk; nothing that runs is touched
//! until every check passed. [`install`] then puts it in place, and at no
//! moment is there none: the app is swapped in one step, the tar.gz's
//! files are renamed over the old ones, the program last. The running
//! program keeps its old files for as long as it runs, and [`restart`]
//! starts the new one once it has quit. What is left of the old one goes
//! with the next start ([`tidy`]). Blocking: run off the UI thread.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use super::install::{FileId, Running};
use super::verify::{self, Sums};
use super::{Available, Error, Install, PUBLIC_KEY, SIGN_TEAM, Version};
use crate::http::DownloadError;

/// Where a new calzero is downloaded and laid out, beside the old one.
const WORK: &str = ".calzero-update";
/// Held by the calzero that updates, there only while it does.
const LOCK: &str = ".calzero-update.lock";
/// Where replaced apps stay until the next start: macOS checks the
/// signature of a running app in its files when it first asks for the
/// Keychain, and refuses one whose files are gone.
const OLD: &str = ".calzero-old";
/// Where in [`WORK`] the disk image is attached.
const IMAGE: &str = "image";
/// The program in an app, and in a prefix.
const APP_PROGRAM: &str = "Contents/MacOS/calzero";
const PROGRAM: &str = "bin/calzero";
/// No system tool takes this long, Gatekeeper asking Apple included.
const TOOL_TIMEOUT: Duration = Duration::from_secs(300);

/// The calzero that starts next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InPlace {
    pub version: Version,
    /// What [`restart`] starts.
    pub start: PathBuf,
}

/// A new calzero, checked and laid out beside the old one.
#[derive(Debug)]
pub struct Staged {
    next: InPlace,
    target: Target,
    /// Goes when it is installed or given up.
    _work: Option<Work>,
}

#[derive(Debug)]
enum Target {
    /// The new `calzero.app` (`staged`), to replace `bundle`.
    App { staged: PathBuf, bundle: PathBuf },
    /// The tar.gz's `usr/` tree (`tree`), to copy over `prefix`.
    Tree { tree: PathBuf, prefix: PathBuf },
    /// Another calzero (`--update`) put it in place while this one ran.
    InPlace,
}

/// The working directory, of one calzero at a time; removed at the end,
/// however that comes.
#[derive(Debug)]
struct Work {
    dir: PathBuf,
    /// Given back after the directory is gone.
    _lock: Lock,
}

impl Work {
    fn new(folder: &Path, lock: Lock) -> Result<Self, Error> {
        let dir = folder.join(WORK);
        clear_work(&dir)?;
        std::fs::create_dir_all(&dir)?;
        Ok(Work { dir, _lock: lock })
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = clear_work(&self.dir);
    }
}

/// One calzero at a time updates in a folder: the window by itself,
/// `calzero --update` in a terminal, another user's. A calzero that dies
/// lets go of it.
#[derive(Debug)]
pub(crate) struct Lock {
    _file: File,
    path: PathBuf,
}

impl Lock {
    pub(crate) fn take(folder: &Path) -> Result<Self, Error> {
        let path = folder.join(LOCK);
        loop {
            let file = File::create(&path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => return Err(Error::Busy),
                Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            }
            // Whoever held it may have removed it since it was opened: then
            // this is not the file the next one will find.
            if Some(FileId::from(file.metadata()?)) == FileId::of(&path) {
                return Ok(Lock { _file: file, path });
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // While it is still held: never another calzero's.
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Downloads `available`'s release for this install, checks its signature,
/// its checksum and the program in it, and lays it out to [`install`].
pub fn stage(available: &Available) -> Result<Staged, Error> {
    let key = PUBLIC_KEY.ok_or(Error::NotHere)?;
    let version = available.release.version;
    let install = &available.install;
    let folder = install.folder().ok_or(Error::NotHere)?;
    let name = install.asset_name(version).ok_or(Error::NotHere)?;
    let url_of = |file: &str| {
        available
            .release
            .asset(file)
            .map(|a| a.url.clone())
            .ok_or_else(|| Error::Format(format!("release without {file}")))
    };
    let lock = Lock::take(folder)?;
    if let Some(next) = in_place(install, version) {
        return Ok(Staged {
            next,
            target: Target::InPlace,
            _work: None,
        });
    }
    let sums = fetch_text(&url_of(verify::SUMS)?)?;
    let signature = fetch_text(&url_of(verify::SIGNATURE)?)?;
    let sums = Sums::verified(sums.as_bytes(), &signature, key, version)?;

    let work = Work::new(folder, lock)?;
    let download = work.dir.join(&name);
    match crate::http::download_blocking(&url_of(&name)?, &download) {
        Ok(200..=299) => {}
        Ok(status) => return Err(Error::Network(format!("{name}: HTTP {status}"))),
        Err(DownloadError::Disk(e)) => return Err(e.into()),
        Err(e) => return Err(Error::Network(format!("{name}: {e}"))),
    }
    sums.check(&name, &download)?;

    let (start, target) = match install {
        Install::MacApp { bundle } => {
            let staged = stage_app(&download, &work.dir, version)?;
            let bundle = bundle.clone();
            (bundle.clone(), Target::App { staged, bundle })
        }
        Install::Tarball { prefix } => {
            let tree = stage_tree(&download, &work.dir, version)?;
            let prefix = prefix.clone();
            (prefix.join(PROGRAM), Target::Tree { tree, prefix })
        }
        _ => return Err(Error::NotHere),
    };
    Ok(Staged {
        next: InPlace { version, start },
        target,
        _work: Some(work),
    })
}

/// The calzero in place, when it is `version` or newer already: this one
/// was started before it came, and must not put an older one back.
pub(crate) fn in_place(install: &Install, version: Version) -> Option<InPlace> {
    let (program, start) = match install {
        Install::MacApp { bundle } => (bundle.join(APP_PROGRAM), bundle.clone()),
        Install::Tarball { prefix } => (prefix.join(PROGRAM), prefix.join(PROGRAM)),
        _ => return None,
    };
    let there = version_of(&program).ok()?;
    (there >= version).then_some(InPlace {
        version: there,
        start,
    })
}

/// Removes what earlier updates left beside `install`: a download cut off
/// half way, and the apps replaced before this calzero started.
pub fn tidy(install: &Install) -> Result<(), Error> {
    let Some(folder) = install.folder() else {
        return Ok(());
    };
    if !folder.join(WORK).exists() && !folder.join(OLD).exists() {
        return Ok(());
    }
    let _lock = Lock::take(folder)?;
    tidy_folder(folder, Running::this().file)
}

/// As [`tidy`], for the calzero whose program is the file `running`.
pub(crate) fn tidy_folder(folder: &Path, running: Option<FileId>) -> Result<(), Error> {
    clear_work(&folder.join(WORK))?;
    let old = folder.join(OLD);
    if !old.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(&old)? {
        let app = entry?.path();
        if !runs_from(&app, running) {
            remove_all(&app)?;
        }
    }
    // Only when it is empty.
    let _ = std::fs::remove_dir(&old);
    Ok(())
}

/// Whether the program `running` is the one in `app`.
fn runs_from(app: &Path, running: Option<FileId>) -> bool {
    running.is_some() && FileId::of(&app.join(APP_PROGRAM)) == running
}

/// Removes the working directory, after giving back an image that is
/// attached in it.
fn clear_work(work: &Path) -> Result<(), Error> {
    let mount = work.join(IMAGE);
    if mount.is_dir() {
        detach(&mount);
    }
    remove_all(work)
}

/// The app out of the disk image, laid out in `work` and checked: signed by
/// calzero's team, accepted by Gatekeeper, the version it says it is.
fn stage_app(dmg: &Path, work: &Path, version: Version) -> Result<PathBuf, Error> {
    let team = SIGN_TEAM.ok_or(Error::NotHere)?;
    let mount = work.join(IMAGE);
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
    says_version(&staged.join(APP_PROGRAM), version)?;
    flush(&staged)?;
    // Empty, or `clear_work` detaches it again.
    let _ = std::fs::remove_dir(&mount);
    Ok(staged)
}

/// The tar.gz unpacked in `work`, its program checked.
fn stage_tree(tarball: &Path, work: &Path, version: Version) -> Result<PathBuf, Error> {
    run(Command::new("tar")
        .arg("-xzf")
        .arg(tarball)
        .arg("-C")
        .arg(work)
        .arg("--no-same-owner"))?;
    let tree = work
        .join(format!(
            "calzero-{version}-linux-{}",
            std::env::consts::ARCH
        ))
        .join("usr");
    says_version(&tree.join(PROGRAM), version)?;
    Ok(tree)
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

/// Puts the staged calzero in place of this one; the one to start. The app
/// is swapped in one step; the tar.gz's files are replaced one by one, the
/// program last, so a failure part way leaves the old program with some
/// new files beside it, which it runs with as before.
pub fn install(staged: Staged) -> Result<InPlace, Error> {
    match &staged.target {
        Target::App {
            staged: app,
            bundle,
        } => swap_app(app, bundle, Running::this().file)?,
        Target::Tree { tree, prefix } => copy_tree(tree, prefix)?,
        Target::InPlace => {}
    }
    Ok(staged.next.clone())
}

/// `app` in the place of `bundle`, which goes into [`OLD`] and stays: it
/// may be running. Not when this calzero (`running`) is in there already,
/// from an update before: then nobody runs the one replaced now.
pub(crate) fn swap_app(app: &Path, bundle: &Path, running: Option<FileId>) -> Result<(), Error> {
    let olds = bundle.parent().ok_or(Error::NotHere)?.join(OLD);
    std::fs::create_dir_all(&olds)?;
    let free = |from: u32| {
        (from..)
            .map(|n| (n, olds.join(format!("{n}.app"))))
            .find(|(_, path)| !path.exists())
            .ok_or(Error::NotHere)
    };
    // The new one waits where the old one will be, so that they change
    // places in one step.
    let (n, aside) = free(1)?;
    std::fs::rename(app, &aside)?;
    let swapped = exchange(&aside, bundle).or_else(|e| {
        if !matches!(
            e,
            rustix::io::Errno::INVAL | rustix::io::Errno::NOTSUP | rustix::io::Errno::NOSYS
        ) {
            return Err(Error::from(std::io::Error::from(e)));
        }
        // A disk that cannot (not APFS): two steps, the old one back if the
        // second fails.
        let (_, old) = free(n + 1)?;
        std::fs::rename(bundle, &old)?;
        std::fs::rename(&aside, bundle).inspect_err(|_| {
            let _ = std::fs::rename(&old, bundle);
        })?;
        std::fs::rename(&old, &aside)?;
        Ok(())
    });
    if let Err(e) = swapped {
        let _ = std::fs::rename(&aside, app);
        return Err(e);
    }
    let ours_is_older = std::fs::read_dir(&olds)?
        .flatten()
        .any(|e| e.path() != aside && runs_from(&e.path(), running));
    if ours_is_older {
        let _ = remove_all(&aside);
    }
    Ok(())
}

/// The two change places, both there at every moment.
fn exchange(a: &Path, b: &Path) -> rustix::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, a, CWD, b, RenameFlags::EXCHANGE)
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
    let program = Path::new(PROGRAM);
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

/// `dest` becomes a copy of `path`: written beside it, on the disk whole,
/// renamed over it.
fn replace(path: &Path, dest: &Path) -> Result<(), Error> {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let fresh = dest.with_file_name(format!(".{name}.calzero-new"));
    let replaced = std::fs::copy(path, &fresh)
        .and_then(|_| File::open(&fresh)?.sync_all())
        .and_then(|()| std::fs::rename(&fresh, dest));
    if replaced.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    Ok(replaced?)
}

/// Writes every file under `dir` out to the disk: a new calzero that takes
/// the old one's place must be there whole after a power loss.
fn flush(dir: &Path) -> Result<(), Error> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            flush(&entry.path())?;
        } else if kind.is_file() {
            File::open(entry.path())?.sync_all()?;
        }
    }
    Ok(File::open(dir)?.sync_all()?)
}

/// Whether `program --version` names `version`: the right file, and one
/// that runs here.
fn says_version(program: &Path, version: Version) -> Result<(), Error> {
    match version_of(program)? {
        there if there == version => Ok(()),
        there => Err(Error::Untrusted(format!(
            "the new calzero says it is {there}"
        ))),
    }
}

/// The version `program --version` says: `calzero 1.2.3 (…)`.
fn version_of(program: &Path) -> Result<Version, Error> {
    let out = output(Command::new(program).arg("--version"), TOOL_TIMEOUT)?;
    let line = String::from_utf8_lossy(&out.stdout);
    line.strip_prefix("calzero ")
        .filter(|_| out.status.success())
        .and_then(|rest| Version::parse(rest.split_whitespace().next()?))
        .ok_or_else(|| Error::Untrusted(format!("the new calzero says it is {:?}", line.trim())))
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
    let out = output(command, TOOL_TIMEOUT)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(Error::Tool(format!(
            "{name}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// What `command` says, stopped after `limit`: an update nobody watches
/// must not wait for ever, holding the lock.
pub(crate) fn output(command: &mut Command, limit: Duration) -> Result<Output, Error> {
    let name = command.get_program().to_string_lossy().into_owned();
    let failed = |e: std::io::Error| Error::Tool(format!("{name}: {e}"));
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    // Read as they come: a full pipe would stop the program.
    let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
    let read = |pipe: &mut dyn std::io::Read| {
        let mut bytes = Vec::new();
        let _ = pipe.read_to_end(&mut bytes);
        bytes
    };
    let stdout = std::thread::spawn(move || out.as_mut().map(|p| read(p)).unwrap_or_default());
    let stderr = std::thread::spawn(move || err.as_mut().map(|p| read(p)).unwrap_or_default());
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(failed)? {
            break status;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            // One that not even this ends is waited for elsewhere.
            std::thread::spawn(move || child.wait());
            return Err(Error::Tool(format!("{name} did not finish")));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

/// Removes `dir` and everything in it, if it is there: only what calzero
/// downloaded and unpacked itself, and the apps it replaced.
fn remove_all(dir: &Path) -> Result<(), Error> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
