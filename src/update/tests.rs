use std::path::{Path, PathBuf};

use super::install::{Probe, lists_repository, pacman_lists_repository, pacman_owner};
use super::verify::{Sums, trusted_comment};
use super::*;

// A key made for these tests only (`minisign -G -W`), and its signature of
// SUMS with the trusted comment "calzero v0.17.0".
const TEST_KEY: &str = "RWS2jTEe0EI45qJGAr7Q006sgDtjiyjxTW/xgdnOgG9/1YSqBthKVtES";
const SUMS_TEXT: &str = "b5bb9d8014a0f9b1d61e21e796d78dccdf1352f23cd32812f4850b878ae4944c  calzero-0.17.0-linux-x86_64.tar.gz\n";
const SIGNATURE: &str = "untrusted comment: signature from minisign secret key
RUS2jTEe0EI45vrQy7ZJuPiwtWlO+i74XlFLq1dbZDNR/Iu6KJ6PPStq6Nn/LZjUBK1tk6j/b9b+nlbRBUzTDCdD1Lw8zw/nFA0=
trusted comment: calzero v0.17.0
3/v2E2X9RL9YGS1SuZCrqgdvKHFNfwwt78NBjFXNpBQefA73OJQqQq94LkmxzUhsl5RFIzGjxCm9Bhk/Jl6vDg==
";
const V17: Version = Version(0, 17, 0);

#[test]
fn versions_parse_from_numbers_and_tags_and_order_numerically() {
    assert_eq!(Version::parse("0.16.1"), Some(Version(0, 16, 1)));
    assert_eq!(Version::parse("v1.2.3"), Some(Version(1, 2, 3)));
    for bad in ["", "1.2", "1.2.3.4", "v1.x.3", "1.2.3-rc1"] {
        assert_eq!(Version::parse(bad), None, "{bad}");
    }
    assert!(Version(0, 10, 0) > Version(0, 9, 9));
    assert_eq!(V17.tag(), "v0.17.0");
    assert_eq!(trusted_comment(V17), "calzero v0.17.0");
}

fn release_json(tag: &str, prerelease: bool) -> String {
    format!(
        r#"{{"tag_name":"{tag}","html_url":"https://github.com/petronijus/calzero/releases/tag/{tag}",
           "draft":false,"prerelease":{prerelease},"assets":[
           {{"name":"SHA256SUMS","browser_download_url":"https://github.com/petronijus/calzero/releases/download/{tag}/SHA256SUMS"}},
           {{"name":"SHA256SUMS.minisig","browser_download_url":"https://github.com/petronijus/calzero/releases/download/{tag}/SHA256SUMS.minisig"}},
           {{"name":"calzero-0.17.0-linux-x86_64.tar.gz","browser_download_url":"https://github.com/petronijus/calzero/releases/download/{tag}/calzero-0.17.0-linux-x86_64.tar.gz"}},
           {{"name":"evil.tar.gz","browser_download_url":"https://example.com/evil.tar.gz"}}]}}"#
    )
}

#[test]
fn a_release_keeps_only_files_on_githubs_download_host() {
    let r = Release::from_github(&release_json("v0.17.0", false)).unwrap();
    assert_eq!(r.version, V17);
    assert!(r.page.ends_with("/tag/v0.17.0"));
    assert!(r.asset("SHA256SUMS").is_some());
    assert!(r.asset("evil.tar.gz").is_none());
}

#[test]
fn a_pre_release_or_a_strange_tag_is_no_release() {
    assert!(Release::from_github(&release_json("v0.17.0", true)).is_err());
    assert!(Release::from_github(&release_json("nightly", false)).is_err());
    assert!(Release::from_github("not json").is_err());
}

#[test]
fn only_a_newer_release_is_available() {
    let r = Release::from_github(&release_json("v0.17.0", false)).unwrap();
    let other = || Install::Other;
    assert!(super::newer(r.clone(), Some(Version(0, 16, 1)), other).is_some());
    assert!(super::newer(r.clone(), Some(V17), other).is_none());
    assert!(super::newer(r, Some(Version(0, 18, 0)), other).is_none());
}

#[test]
fn how_an_update_comes_depends_on_the_install() {
    let release = Release::from_github(&release_json("v0.17.0", false)).unwrap();
    let how = |install| {
        Available {
            release: release.clone(),
            install,
        }
        .how()
    };
    if std::env::consts::ARCH == "x86_64" {
        let tar = Install::Tarball {
            prefix: "/home/u/.local".into(),
        };
        assert_eq!(how(tar), How::Restart);
    }
    // No macOS image in this release: its page instead.
    let app = Install::MacApp {
        bundle: "/Applications/calzero.app".into(),
    };
    assert_eq!(how(app), How::Help(release.page.clone()));
    assert_eq!(
        how(Install::Package(Package::Dnf { repo: true })),
        How::Command("sudo dnf upgrade --refresh calzero".into())
    );
    assert_eq!(
        how(Install::Package(Package::Apt { repo: false })),
        How::Help(REPOSITORY_HELP.into())
    );
    assert_eq!(how(Install::Other), How::Help(release.page.clone()));
}

#[test]
fn signed_checksums_are_read_only_with_the_right_key_and_release() {
    let sums = Sums::verified(SUMS_TEXT.as_bytes(), SIGNATURE, TEST_KEY, V17).unwrap();
    assert!(sums.of("calzero-0.17.0-linux-x86_64.tar.gz").is_some());
    assert!(sums.of("other").is_none());
    // Another release's signed list does not pass for this one.
    assert!(matches!(
        Sums::verified(SUMS_TEXT.as_bytes(), SIGNATURE, TEST_KEY, Version(0, 18, 0)),
        Err(Error::Untrusted(_))
    ));
    // Changed checksums.
    let changed = SUMS_TEXT.replace("b5bb", "0000");
    assert!(matches!(
        Sums::verified(changed.as_bytes(), SIGNATURE, TEST_KEY, V17),
        Err(Error::Untrusted(_))
    ));
    // Another key.
    let other = "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3";
    assert!(Sums::verified(SUMS_TEXT.as_bytes(), SIGNATURE, other, V17).is_err());
}

#[test]
fn a_download_must_match_its_signed_checksum() {
    let sums = Sums::verified(SUMS_TEXT.as_bytes(), SIGNATURE, TEST_KEY, V17).unwrap();
    let dir = temp("sums");
    let file = dir.join("download");
    std::fs::write(&file, "foo\n").unwrap();
    sums.check("calzero-0.17.0-linux-x86_64.tar.gz", &file)
        .unwrap();
    std::fs::write(&file, "bar\n").unwrap();
    assert!(matches!(
        sums.check("calzero-0.17.0-linux-x86_64.tar.gz", &file),
        Err(Error::Untrusted(_))
    ));
    assert!(sums.check("unlisted", &file).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

struct Fake {
    macos: bool,
    writable: Vec<PathBuf>,
    package: Option<Package>,
    dirs: Vec<PathBuf>,
}

impl Probe for Fake {
    fn is_macos(&self) -> bool {
        self.macos
    }
    fn writable(&self, dir: &Path) -> bool {
        self.writable.iter().any(|w| w == dir)
    }
    fn package_of(&self, _: &Path) -> Option<Package> {
        self.package
    }
    fn is_dir(&self, dir: &Path) -> bool {
        self.dirs.iter().any(|d| d == dir)
    }
}

#[test]
fn an_install_is_told_by_where_calzero_is_and_who_owns_it() {
    let linux = |writable: &[&str], package| Fake {
        macos: false,
        writable: writable.iter().map(PathBuf::from).collect(),
        package,
        dirs: vec!["/home/u/.local/share/calzero".into()],
    };
    let at = |exe: &str, probe: &Fake| Install::classify(Path::new(exe), probe);
    assert_eq!(
        at(
            "/home/u/.local/bin/calzero",
            &linux(&["/home/u/.local", "/home/u/.local/bin"], None)
        ),
        Install::Tarball {
            prefix: "/home/u/.local".into()
        }
    );
    // ~/bin: the home folder is no prefix of the tar.gz.
    assert_eq!(
        at(
            "/home/u/bin/calzero",
            &linux(&["/home/u", "/home/u/bin"], None)
        ),
        Install::Other
    );
    let apt = Package::Apt { repo: true };
    assert_eq!(
        at("/usr/bin/calzero", &linux(&[], Some(apt))),
        Install::Package(apt)
    );
    // Not the user's to write, nobody's package.
    assert_eq!(at("/usr/bin/calzero", &linux(&[], None)), Install::Other);
    assert_eq!(at("/opt/calzero", &linux(&["/opt"], None)), Install::Other);

    let mac = |writable: &[&str]| Fake {
        macos: true,
        writable: writable.iter().map(PathBuf::from).collect(),
        package: None,
        dirs: Vec::new(),
    };
    let exe = "/Applications/calzero.app/Contents/MacOS/calzero";
    assert_eq!(
        at(exe, &mac(&["/Applications"])),
        Install::MacApp {
            bundle: "/Applications/calzero.app".into()
        }
    );
    assert_eq!(at(exe, &mac(&[])), Install::Other);
    assert_eq!(
        at("/usr/local/bin/calzero", &mac(&["/usr/local"])),
        Install::Other
    );
}

#[test]
fn pacman_tells_calzero_bin_from_the_release_package() {
    let local = temp("pacman");
    let entry = local.join("calzero-bin-0.17.0-1");
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(
        entry.join("files"),
        "%FILES%\nusr/\nusr/bin/\nusr/bin/calzero\n",
    )
    .unwrap();
    std::fs::create_dir_all(local.join("other-1.0-1")).unwrap();
    assert_eq!(pacman_owner(&local, "/usr/bin/calzero"), Some(true));
    assert_eq!(pacman_owner(&local, "/usr/bin/other"), None);
    std::fs::rename(&entry, local.join("calzero-0.17.0-1")).unwrap();
    assert_eq!(pacman_owner(&local, "/usr/bin/calzero"), Some(false));
    let _ = std::fs::remove_dir_all(local);
}

#[test]
fn a_repository_counts_only_when_a_line_names_it() {
    let dir = temp("sources");
    assert!(!lists_repository(&dir, None));
    std::fs::write(
        dir.join("calzero.list"),
        "# deb https://petronijus.github.io/calzero-packages/apt stable main\n",
    )
    .unwrap();
    assert!(!lists_repository(&dir, None), "commented out");
    std::fs::write(
        dir.join("calzero.list"),
        "deb [signed-by=/usr/share/keyrings/calzero.gpg] https://petronijus.github.io/calzero-packages/apt stable main\n",
    )
    .unwrap();
    assert!(lists_repository(&dir, None));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn package_commands_need_the_repository_except_from_the_aur() {
    assert_eq!(Package::Apt { repo: false }.command(), None);
    assert_eq!(Package::Dnf { repo: false }.command(), None);
    assert!(Package::Apt { repo: true }.command().is_some());
    let pacman = |aur, repo| Package::Pacman { aur, repo }.command();
    assert_eq!(pacman(false, false), None);
    assert_eq!(pacman(false, true), Some("sudo pacman -Syu"));
    assert_eq!(pacman(true, false), Some("yay -Syu calzero-bin"));
}

#[test]
fn pacman_conf_lists_the_repository_in_its_own_section() {
    let dir = temp("pacman-d");
    let conf = dir.join("pacman.conf");
    std::fs::write(&conf, "[core]\nInclude = /etc/pacman.d/mirrorlist\n").unwrap();
    assert!(!pacman_lists_repository(&dir, &conf));
    std::fs::write(&conf, "#[calzero]\n#Server = file:///srv/calzero/$arch\n").unwrap();
    assert!(!pacman_lists_repository(&dir, &conf), "commented out");
    std::fs::write(
        &conf,
        "[calzero]\nSigLevel = Required\nServer = https://petronijus.github.io/calzero-packages/arch/$arch\n",
    )
    .unwrap();
    assert!(pacman_lists_repository(&dir, &conf));
    // A builder's own repository of their builds, on any server.
    std::fs::write(
        &conf,
        "[options]\n[calzero]  # own builds\nServer = file:///srv/calzero/$arch\n",
    )
    .unwrap();
    assert!(pacman_lists_repository(&dir, &conf));
    let _ = std::fs::remove_dir_all(dir);
}

fn temp(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("calzero-update-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_tarball_update_replaces_each_file_whole_and_keeps_the_rest() {
    let root = temp("tree");
    let tree = root.join("new/usr");
    let prefix = root.join("prefix");
    std::fs::create_dir_all(tree.join("bin")).unwrap();
    std::fs::create_dir_all(tree.join("share/applications")).unwrap();
    std::fs::write(tree.join("bin/calzero"), "new").unwrap();
    std::fs::write(tree.join("share/applications/calzero.desktop"), "desktop").unwrap();
    std::fs::create_dir_all(prefix.join("bin")).unwrap();
    std::fs::write(prefix.join("bin/calzero"), "old").unwrap();
    std::fs::write(prefix.join("bin/other"), "kept").unwrap();
    super::apply::copy_tree(&tree, &prefix).unwrap();
    let read = |p: &str| std::fs::read_to_string(prefix.join(p)).unwrap();
    assert_eq!(read("bin/calzero"), "new");
    assert_eq!(read("bin/other"), "kept");
    assert_eq!(read("share/applications/calzero.desktop"), "desktop");
    let leftovers: Vec<_> = std::fs::read_dir(prefix.join("bin"))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("calzero-new"))
        .collect();
    assert!(leftovers.is_empty());
    let _ = std::fs::remove_dir_all(root);
}
