//! Which calzero this is: the release version from `Cargo.toml` and, for a
//! packaged build, the commit it was built from.
//!
//! The version is semantic (`MAJOR.MINOR.PATCH`); each release is a git
//! tag `vMAJOR.MINOR.PATCH` and an entry in `CHANGELOG.md`
//! (`just release`). The package build (`packaging/arch/PKGBUILD`) puts
//! the commit, its date and whether the tree had uncommitted changes in
//! the environment (`CALZERO_COMMIT`, `CALZERO_COMMIT_DATE`,
//! `CALZERO_DIRTY`, set only then), and `option_env!` compiles them in;
//! any other build is a development build.

/// The build of this binary.
pub const THIS: Build = Build {
    version: env!("CARGO_PKG_VERSION"),
    commit: option_env!("CALZERO_COMMIT"),
    date: option_env!("CALZERO_COMMIT_DATE"),
    dirty: option_env!("CALZERO_DIRTY").is_some(),
};

/// A build: its version and, when it was packaged, its commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Build {
    pub version: &'static str,
    /// The commit's short hash; `None` for a development build.
    pub commit: Option<&'static str>,
    /// The commit's date, `YYYY-MM-DD`.
    pub date: Option<&'static str>,
    /// Built with changes not yet committed.
    pub dirty: bool,
}

impl Build {
    /// Built by the package, from a known commit.
    pub fn is_release_build(&self) -> bool {
        self.commit.is_some()
    }

    /// What it was built from: `c4c63e9, 2026-11-20`, a `+` after a
    /// hash with changes beside it; `development build` without one.
    pub fn origin(&self) -> String {
        match self.commit {
            Some(commit) => {
                let plus = if self.dirty { "+" } else { "" };
                match self.date {
                    Some(date) => format!("{commit}{plus}, {date}"),
                    None => format!("{commit}{plus}"),
                }
            }
            None => "development build".to_owned(),
        }
    }

    /// One line: `calzero 0.9.0 (c4c63e9, 2026-11-20)`.
    pub fn line(&self) -> String {
        format!("calzero {} ({})", self.version, self.origin())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: Build = Build {
        version: "0.9.0",
        commit: None,
        date: None,
        dirty: false,
    };

    #[test]
    fn a_packaged_build_names_its_commit_and_date() {
        let b = Build {
            commit: Some("c4c63e9"),
            date: Some("2026-11-20"),
            ..DEV
        };
        assert!(b.is_release_build());
        assert_eq!(b.line(), "calzero 0.9.0 (c4c63e9, 2026-11-20)");
        let dirty = Build { dirty: true, ..b };
        assert_eq!(dirty.origin(), "c4c63e9+, 2026-11-20");
    }

    #[test]
    fn any_other_build_says_it_is_for_development() {
        assert!(!DEV.is_release_build());
        assert_eq!(DEV.line(), "calzero 0.9.0 (development build)");
    }

    #[test]
    fn this_build_carries_the_crates_version() {
        assert_eq!(THIS.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(THIS.version.split('.').count(), 3, "MAJOR.MINOR.PATCH");
    }
}
