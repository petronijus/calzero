# Development

How to set up a machine, what the checks are, and how the repo is wired
for humans and coding agents. The rules themselves are in `AGENTS.md`.

## Machines

| Machine | Lanes | Notes |
|---|---|---|
| Omarchy desktop (`petronijus-PC`) | all (`just ci`) | the target and reference machine |
| MacBook | `just check` | GPUI builds on macOS (Metal); the app targets Linux |

There is deliberately no hosted CI: the recipes are the CI, and the
pre-push hook runs the fast lane on every push.

## Toolchain

| Tool | Version | Why pinned |
|---|---|---|
| Rust (rustc, cargo, rustfmt, clippy) | stable ≥ 1.99 | edition 2024; GPUI tracks recent stable; 1.99 is the oldest release this repo was built with |
| Vulkan loader, Wayland, xkbcommon, fontconfig, freetype, openssl | distro | GPUI's rendering, windowing, keyboard and fonts on Linux |
| uv (`uvx ruff`) | current | formats and lints the Python dev tooling |
| just, lefthook, gitleaks | current | task runner, git hooks, secret scan |
| python3 | ≥ 3.9 | the Claude Code hooks and the docs check (standard library only) |

`just doctor` checks all of it and prints the fix for anything missing.

### macOS

```sh
brew install just lefthook gitleaks uv rustup && rustup-init
```

`cargo run` (so `just run` and the spikes) signs the binary before starting
it (`tools/dev/macos-run.sh`, cargo's runner from `.cargo/config.toml`) with
the first "Apple Development" certificate in the keychain and the identifier
`com.petronijus.calzero`. The Keychain grants the tokens to that signature:
answer its question once per account with "Always Allow", and later builds
are the same program to it. `CALZERO_SIGN_IDENTITY` names another
certificate. Without any, the binary runs unsigned and the Keychain asks
after every build.

### Linux

Arch / Omarchy:

```sh
sudo pacman -S rust just lefthook gitleaks uv \
  vulkan-icd-loader wayland libxkbcommon libxkbcommon-x11 fontconfig freetype2 openssl
```

Arch's `rust` package has no rustup, so `rust-toolchain.toml` is ignored
there; `just doctor` checks the minimum version instead.

### Then, in every clone

```sh
just setup
```

## Checks

| Recipe | Runs | When |
|---|---|---|
| `just check` | `just fmt-check`, `just lint` (clippy, warnings are errors), `just lint-docs`, `just test` | pre-push hook; Claude Code Stop hook |
| `just lint-docs` | `tools/dev/docs-check.py`: every `just` recipe, relative link, heading anchor, repo path in inline code and `@import` the docs name exists; AGENTS.md and CLAUDE.md within 200 lines | pre-commit hook, `just check` |
| `just test` | `cargo test --locked`, including the headless UI tests (`src/ui/tests.rs`: GPUI's test platform, an in-memory store, no window on the desktop) | in `just check` |
| `just build` | `cargo build --locked --release` | in `just ci` |
| `just ci` | all of the above | before a commit that is meant to be pushed |
| `just prune`, `just prune-release` | `tools/dev/prune-target.py`: removes from `target/debug` and `target/release` what the current build does not use, so one build is kept; cargo lists what that is, and everything stays while cargo works or the build is not up to date | by themselves after `just check` and `just ci` (`just package` does the same in `target/dist`); dependencies build with line tables only (`Cargo.toml`, `[profile.dev.package."*"]`) |

What the tests cover: `src/layout.rs` — overlap clusters and their exact boundaries, lane assignment and reuse, expansion into free lanes, the minimum span (zero-length events, zoom-dependent block height), overflow at extreme times, exact right edges, and a seeded property test over 5,000 random days that no two overlapping events collide on screen.

## Releasing

Versions are semantic; `Cargo.toml` is the single source. Each release is a
git tag `vX.Y.Z` and a `CHANGELOG.md` section. Write the notes under
`## [Unreleased]` as work lands.

1. `just release X.Y.Z` (`tools/dev/release.py`) checks that `X.Y.Z` is newer
   than `Cargo.toml`'s version, you are on `main`, the tree is clean and the
   Unreleased notes are not empty.
2. It bumps `Cargo.toml` and `Cargo.lock`, turns Unreleased into
   `## [X.Y.Z] - <date>`, and runs `just ci`.
3. It commits `chore(dev): release vX.Y.Z`, makes an annotated tag `vX.Y.Z`
   and runs `just package`. A failure before the commit restores the three
   files.
4. Nothing is pushed. Install with `just install` (`sudo pacman -U` of the
   newest package) and publish with `git push --follow-tags`, each on your
   word.

`just package` (`tools/dev/package.sh`) runs `makepkg` on a copy of the
PKGBUILD in `packaging/arch/build/` (gitignored), so the committed PKGBUILD <!-- docs-check: ignore -->
is never rewritten. The package version is `0.9.0` on the tag,
`0.9.0.r3.gabc1234` three commits after it, with a `.dirty` suffix when
files are uncommitted, and `0.0.0.rN.gHASH` before the first tag. The
PKGBUILD compiles `CALZERO_COMMIT`, `CALZERO_COMMIT_DATE` and
`CALZERO_DIRTY` into the binary (`src/version.rs`, `version::THIS`) and
refuses a build whose release tag and `Cargo.toml` version disagree. A
build without them is a "development build".

The running version: `calzero --version` (`-V`), the About dialog
(`Ctrl+Shift+I`, or "About calzero" in the command menu; shows the version,
what it was built from and the data path; `Esc` closes) and the footer of
Settings (`Ctrl+,`).

## Git hooks (lefthook)

| Hook | Does |
|---|---|
| pre-commit | formats staged files and re-stages them; gitleaks scans the staged diff; the docs check |
| commit-msg | Conventional Commits, subject ≤ 72 characters |
| pre-push | `just check` |

Personal overrides go into `lefthook-local.yml` (gitignored).

## Coding agents

- `AGENTS.md` holds the rules for every agent; Claude Code reads
  `CLAUDE.md`, which imports it.
- `.claude/` (committed): `settings.json` (permissions and hooks),
  `hooks/` (format and guard every write, shell writes included; run
  `just check` before a turn ends), `agents/` (test-runner, test-writer,
  calendar-integrity-reviewer, docs-writer), `rules/` (app-code,
  dev-tooling), and `harness-version` — the version of
  Petr's harness standard this repo follows (`/project-setup upgrade`
  brings it up to date).
- Personal Claude settings: `.claude/settings.local.json`,
  `CLAUDE.local.md` (gitignored).

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `docs-check` names a path or recipe that is right in context (another repo's file, a future file in a plan) | write the reference so it cannot be misread, or put `<!-- docs-check: ignore -->` on that line (above a code fence: the whole block); docs that record history go to `EXCLUDE` in `tools/dev/docs-check.py` |
| `rust-toolchain.toml` seems ignored | Arch's `rust` package has no rustup; the file only matters on rustup machines. `just doctor` checks the minimum version |
| macOS asks for the login password several times when calzero starts | the Keychain, once per token, for a program it does not know: choose "Always Allow". After every build again: the binary is not signed (`codesign -dr - target/debug/calzero`), see [macOS](#macos). 1Password's own question is apart (`op-cache` keeps its answers 30 minutes) |
| `gpui-component` and `gpui` versions do not line up | `gpui-component` 0.9.x depends on its own `gpui-pre` fork, not crates.io `gpui`; the choice is phase 0 in `docs/PLAN.md` |

## Rendering benchmark

`CALZERO_BENCH=week,month,days3,card,scroll,pan,monthpan cargo run --release` opens the
window on the real store, sets each scenario up, draws every frame for six
seconds (`CALZERO_BENCH_SECONDS`) and prints, per scenario, the time the
element tree takes to build (median, 95th percentile), the process's CPU
time per frame and the frame rate, then quits. Reminders stay quiet and
nothing is written to Google. Run it where its window does not take your
desk (a second Hyprland output, `hyprctl output create headless`): a
window nobody sees is paced by the compositor, so read the CPU per frame,
not the frame rate. `examples/load_spike.rs` times the event loads.
