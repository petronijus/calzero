# Development

How to set up a machine, what the checks are, and how the repo is wired
for humans and coding agents. The rules themselves are in `AGENTS.md`.

## Machines

| Machine | Lanes | Notes |
|---|---|---|
| Omarchy desktop (Arch, x86_64) | all (`just ci`) | the target and reference machine |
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

## Building your own calzero

No OAuth client is in the source. calzero's official packages (GitHub
releases, `just package-public`, see [Releasing](#releasing)) carry its own
client, a Desktop app of the Google Cloud project `calzero-app` (External,
In production); until Google has verified the app, its first consent shows
the "unverified app" screen (Advanced › Go to calzero) and it is capped at
100 users. A build from source signs Google accounts in with a client of
your own (step 1): without `CALZERO_GOOGLE_CLIENT_ID` and `_SECRET` it
builds and runs, and adding a Google account says what it lacks.

A Desktop client's secret is not confidential once it ships (RFC 8252,
section 8.5; PKCE protects each sign-in), but it still stays out of a
public repository: `.gitleaks.toml` refuses one in a commit.

Step 2 is optional: a Workspace's Internal app, address suggestions and
Teams meetings. Tokens stay with the client that issued them, so after
switching clients each account signs in again.

### 1. Your own Google Cloud project

1. In the [Cloud console](https://console.cloud.google.com/) create a
   project (any name).
2. APIs & Services › Library: enable the **Google Calendar API** (events,
   calendar list, free/busy) and the **People API** (guest suggestions).
   The Admin SDK is not needed: the directory scope below is a People API
   scope.
3. Google Auth platform (OAuth consent screen): choose the user type.
   - **External** for any Google account. Add the data-access scopes below,
     then publish the app (**In production**): in Testing mode refresh
     tokens expire after 7 days and only listed test users may sign in.
     Calendar is a sensitive scope, so an unverified app shows Google's
     "unverified app" screen at the first consent (a personal build accepts
     it; verification is only for distributing to others).
   - **Internal** if the project belongs to a Google Workspace organisation
     and only its accounts will sign in: no verification, no token expiry.
4. Credentials › Create credentials › OAuth client ID › **Desktop app**. It
   needs no redirect URI: calzero redirects to a loopback port
   (`127.0.0.1`, PKCE). Note the client ID and secret.

| Scope (`SCOPES` in `src/auth.rs`) | What calzero uses it for | Without it |
|---|---|---|
| `openid`, `email` | which account signed in | required |
| `calendar` | read and write events and calendars | required: sign-in fails |
| `contacts.readonly` | guest suggestions from your contacts | that source is skipped |
| `contacts.other.readonly` | suggestions from people you e-mailed ("other contacts") | that source is skipped |
| `directory.readonly` | suggestions and names from a Workspace's directory | that source is skipped |

The consent screen lets the user untick any of the optional three.

### 2. Build variables

`tools/dev/with-oauth.sh <command>` runs a cargo command with these in its
environment, and `option_env!` compiles them into the binary. Every one is
optional.

| Variable | Enables |
|---|---|
| `CALZERO_GOOGLE_CLIENT_ID`, `CALZERO_GOOGLE_CLIENT_SECRET` | your own client for any Google account (step 1) instead of calzero's |
| `CALZERO_GOOGLE_WORKSPACE_DOMAINS` | a second kind, "Workspace": the domains (comma or space separated) whose accounts it signs in |
| `CALZERO_GOOGLE_WORKSPACE_NAME` | how the accounts dialog names that Workspace |
| `CALZERO_GOOGLE_WORKSPACE_CLIENT_ID`, `_SECRET` | the Internal app's Desktop client for that Workspace |
| `CALZERO_MAPY_API_KEY` | address suggestions under the location field (a free [Mapy.com](https://developer.mapy.com/) key); without it the field is plain text |
| `CALZERO_MS_CLIENT_ID`, `CALZERO_MS_TENANT_ID` | Microsoft Teams meetings for `E J`; without them only Google Meet is offered |

Why a second, Workspace kind: a Workspace may block third-party apps it has
not configured (`access_not_configured`), while it trusts an Internal app
of its own organisation. Make that app as in step 1 with **Internal**, in a
project of that organisation. Everybody else needs no client of their own.

The Microsoft app is a single-tenant "mobile and desktop" registration in
your Microsoft Entra tenant, public client flows allowed, redirect URI
`http://localhost` (Entra refuses `127.0.0.1`), delegated Graph permissions
`OnlineMeetings.ReadWrite` and `User.Read`. A tenant whose user-consent
policy blocks apps needs an administrator to grant consent once.

Export the variables in your shell, or put them in `private/build-env.sh`
(gitignored, sourced by `with-oauth.sh`; `CALZERO_BUILD_ENV` names another
file). That script may fetch the secrets from a password manager; it must
not print them, and it fails the build by returning non-zero (say, a
client it must have and could not load):

```sh
export CALZERO_GOOGLE_CLIENT_ID=… CALZERO_GOOGLE_CLIENT_SECRET=…
```

### 3. Build and run

| Command | Does |
|---|---|
| `just run` | debug build with the variables, starts the app; add accounts with `A` |
| `just sign-in-spike [google\|workspace]` | signs one account in from the terminal, to check the client |
| `just package` then `just install` | the Arch package with the variables, then `pacman -U` |
| `just build` | an optimised binary with them (`target/release/calzero`) |

The client secret ends up in the binary. Google accepts that for a Desktop
client: such a secret is not confidential, and the tokens it helps get stay
in the Secret Service keyring. Keep it out of the repo and of logs anyway,
and do not publish the binary if the secret is yours alone to spend.

### 4. Your own updates

A build from source never looks for updates, and the official packages
carry only calzero's client. To get each release as your own build (on
Arch), keep a pacman repository of your own builds:

1. Once: a directory pacman's download user can read, owned by you
   (`sudo install -d -o $USER -m 755 /srv/calzero`), named in the build
   environment (`export CALZERO_OWN_REPO=/srv/calzero`).
2. For a release: `just own-repo vX.Y.Z` (`tools/dev/own-repo.sh`) builds
   the tag in a clean git worktree of its own (`packaging/own/checkout/`,
   gitignored) with your build environment and the update key's public half
   (`CALZERO_UPDATE_PUBKEY`, `private/release-env.sh`), signs it with the
   repositories' key (`private/signing-env.sh`) and adds it to
   `$CALZERO_OWN_REPO/<arch>/`. `just publish-release` runs it by itself
   when the build environment names the directory.
3. Once: in `/etc/pacman.conf`, the `[calzero]` section reads that
   directory instead of the public repository:

   ```ini
   [calzero]
   SigLevel = Required
   Server = file:///srv/calzero/$arch
   ```

The build carries the update key, so it looks for releases like an
official one, and the update bar offers `sudo pacman -Syu` for any
`[calzero]` section, whatever its server.

On a Mac, `just own-macos vX.Y.Z` (`tools/dev/own-macos.sh`) builds the
tag in the same clean worktree as a universal `calzero.app` with your
build environment (`tools/dev/macos-build.sh --own`), signs it with your
Developer ID certificate and installs it as `/Applications/calzero.app`
(a running calzero is quit, the app it replaces goes to the Trash). It
carries no update key: an app that updates itself would turn into the
official build and lose your clients, so each release is `just own-macos`
again. The Keychain asks once per account for the new signature ("Always
Allow").

## Checks

| Recipe | Runs | When |
|---|---|---|
| `just check` | `just fmt-check`, `just lint` (clippy, warnings are errors), `just lint-docs`, `just test` | pre-push hook; Claude Code Stop hook |
| `just lint-docs` | `tools/dev/docs-check.py`: every `just` recipe, relative link, heading anchor, repo path in inline code and `@import` the docs name exists; AGENTS.md and CLAUDE.md within 200 lines. `tools/dev/readme-check.py`: every key the README's "Why calzero" list and "Features" and "Keys" tables name is in the keymap, and each "Features" row stays one short line | pre-commit hook, `just check` |
| `just test` | `cargo test --locked`, including the headless UI tests (`src/ui/tests.rs`: GPUI's test platform, an in-memory store, no window on the desktop) | in `just check` |
| `just build` | `tools/dev/with-oauth.sh cargo build --locked --release` | in `just ci` |
| `just ci` | all of the above | before a commit that is meant to be pushed |
| `just prune`, `just prune-release` | `tools/dev/prune-target.py`: removes from `target/debug` and `target/release` what the current build does not use, so one build is kept; cargo lists what that is, and everything stays while cargo works or the build is not up to date | by themselves after `just check` and `just ci` (`just package` does the same in `target/dist`); dependencies build with line tables only (`Cargo.toml`, `[profile.dev.package."*"]`) |

What the tests cover: `src/layout.rs` — overlap clusters and their exact boundaries, lane assignment and reuse, expansion into free lanes, the minimum span (zero-length events, zoom-dependent block height), overflow at extreme times, exact right edges, and a seeded property test over 5,000 random days that no two overlapping events collide on screen.

## Releasing

Versions are semantic; `Cargo.toml` is the single source. Each release is a
git tag `vX.Y.Z` and a `CHANGELOG.md` section. Write the notes under
`## [Unreleased]` as work lands.

1. `just release X.Y.Z` (`tools/dev/release.py`) checks that `X.Y.Z` is newer
   than `Cargo.toml`'s version, you are on `main`, the tree is clean and the
   Unreleased notes are not empty. When the notes have an `### Added` and
   `README.md` is the same as at the last tag, it stops: update the
   README's "Features" and "Keys" first (see [The README](#the-readme)),
   or pass `--readme-reviewed` (`just release X.Y.Z --readme-reviewed`) when
   it rightly stays as it is.
2. It bumps `Cargo.toml` and `Cargo.lock`, turns Unreleased into
   `## [X.Y.Z] - <date>`, and runs `just ci`.
3. It commits `chore(dev): release vX.Y.Z`, makes an annotated tag `vX.Y.Z`
   and runs `just package` (on a Mac, which has no makepkg, it names
   `just own-macos vX.Y.Z` instead). A failure before the commit restores the three
   files.
4. Nothing is pushed. Install with `just install` (`sudo pacman -U` of the
   newest package) and publish with `git push --follow-tags`, each on your
   word.
5. The packages for the GitHub release are built apart from yours, on the
   release tag with a clean tree, into `packaging/release/vX.Y.Z/`
   (gitignored). They drop every `CALZERO_*` variable of your shell and
   build with `private/release-env.sh` (`CALZERO_RELEASE_ENV` names another
   file), which exports only calzero's own client
   (`CALZERO_GOOGLE_CLIENT_ID` and `_SECRET`, from the password manager)
   and the public half of the update signing key (`CALZERO_UPDATE_PUBKEY`,
   see [Updates](#updates)), so nothing of your own build (a Workspace,
   Mapy.com, Microsoft Entra) ships, and each build fails when the binary
   carries no Google client. The signing keys themselves are in
   `private/signing-env.sh` (`CALZERO_SIGNING_ENV` names another file),
   base64 on one line each: `CALZERO_REPO_GPG_KEY` (an RSA key without a
   passphrase, 1Password "calzero package repository GPG key") signs the
   rpm in the Linux build and the repositories; `CALZERO_UPDATE_SIGNING_KEY`
   (minisign, 1Password "calzero update signing key (minisign)") signs
   `SHA256SUMS` when it is published.
   - **Linux:** `just package-public` (`tools/dev/package-public.sh`)
     builds in a Debian 12 container (`packaging/linux/Containerfile`,
     podman or docker), so the binary asks for glibc 2.36 at most and runs
     on older distributions than the builder's Arch. For x86_64 and
     aarch64 (cross-compiled) it makes a deb, an rpm and an Arch package
     (nfpm, `packaging/linux/nfpm.yaml`) and a tar.gz, all from the tree
     `tools/dev/stage.sh` lays out (the PKGBUILD stages with it too). The
     rpm is signed and its signature checked (`rpmkeys --checksig`). The
     x86_64 packages are installed and started (`calzero --version`) in
     Debian 12, Ubuntu 24.04, Fedora and Arch containers; aarch64 ones
     only where the machine runs arm64 containers. Away from the Linux
     desktop (on the MacBook), `just package-public --on <host>` builds on
     a Linux machine with podman over ssh: a clone of its own
     (`~/build/calzero`) checks the tag out, the release environment goes
     over ssh's stdin, the packages come back.
   - **macOS:** `just package-macos` (`tools/dev/package-macos.sh`) builds a
     universal `calzero.app` (Apple silicon and Intel, `lipo`), signs it
     with the keychain's Developer ID (hardened runtime, identifier
     `com.petronijus.calzero`), packs it in a `.dmg` and has Apple notarize
     and staple it (`tools/dev/macos-build.sh`). On a Mac it builds there;
     on Linux it borrows the macOS build VM on the Proxmox host
     (`tools/dev/vm-lease.sh`, configured in `private/build-vm.sh`): it
     shuts down only the VMs the configuration allows until the VM's
     memory fits, starts it, builds detached from the ssh session, and
     afterwards shuts it down and starts again exactly what it stopped,
     whatever the build did. `just build-vm down` returns a lease a broken
     run left open. The notarization account is in
     `private/notary-env.sh`; `--no-notarize` signs without it, for trying
     a build out.
   - **Publish:** `just publish-release vX.Y.Z --summary "<one sentence>"`
     (`tools/dev/publish-release.py`) checks every package against its
     build's checksums and creates the release with them, one
     `SHA256SUMS`, and notes made of the summary, an install line per
     system there is a package for, and the CHANGELOG section. In the
     build container it signs `SHA256SUMS` (`SHA256SUMS.minisig`, its
     trusted comment `calzero vX.Y.Z`; the key must be the builds'
     `CALZERO_UPDATE_PUBKEY`) and builds the apt and dnf repositories from
     the debs and rpms, and the pacman one from the Arch packages
     (`tools/dev/repo-build.sh`: `Release`, `repomd.xml`, every Arch
     package and `calzero.db` signed), which replace the `gh-pages` branch of
     `petronijus/calzero-packages` (created when missing; only the newest
     packages are kept), served at
     `https://petronijus.github.io/calzero-packages/`. A repository of its
     own: calzero's homepage and privacy policy live under the user site's
     `/calzero/`, which a Pages site of the calzero repository would take
     over. Run again after a later build (the macOS one), it uploads the
     new packages, signs the new `SHA256SUMS` and rewrites only the install
     lines.
   - **AUR:** `just aur-update vX.Y.Z` (`tools/dev/aur-update.sh`) writes
     `calzero-bin` (the release's tar.gz for x86_64 and aarch64, checked
     against its `SHA256SUMS`) and its `.SRCINFO` into a clone of the AUR
     repository in `packaging/aur/calzero-bin` and commits there; `git -C
     packaging/aur/calzero-bin push` publishes it. Not published yet: the
     AUR closed new accounts (2026-12-02); Arch gets calzero's pacman
     repository meanwhile.

### Updates

An official build (one carrying `CALZERO_UPDATE_PUBKEY`, from a known
commit) asks GitHub for the latest release a minute after it starts and
then daily (`src/update/`, `src/ui/update.rs`; Settings › About › Updates
turns it off, `Ctrl+Shift+U` looks by hand). A newer one is offered under
the toolbar; `Alt+U` puts that release off. What `Ctrl+Shift+U` then does
depends on how calzero is installed (`update::Install`):

- **macOS app** in a folder the user can write: the release's
  `SHA256SUMS` must carry a valid signature of the update key naming that
  release, and the `.dmg` must match it; the app out of it must be signed
  by the Developer ID team compiled in (`CALZERO_SIGN_TEAM`, from
  `CALZERO_NOTARY_TEAM_ID` in `macos-build.sh`), accepted by Gatekeeper
  and say its version (`--version`). Only then is `calzero.app` swapped by
  rename. The bar then offers the restart (`Ctrl+Shift+U` again), which
  waits for what `Ctrl+Q` waits for; `Ctrl+Q` itself waits while an
  update is being installed.
- **tar.gz** in a prefix the user can write (`~/.local/bin/calzero`): the
  same checks, then each file of its `usr/` is written beside its
  destination and renamed over it, `bin/calzero` last. The prefix must
  hold the tar.gz's `share/calzero`, so a `~/bin/calzero` is no prefix.
- **deb, rpm, Arch package**: the package manager's: the bar shows (and
  copies) its command, or links to the README's "Updates" when the system
  does not list calzero's repository.

`calzero --update` does the same from a terminal (installs, or prints
the package manager's command). A build from source never asks.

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

## The README

`README.md` is the shop window: what calzero is, why (its "Why calzero"
points), its features, the keys that matter, how to install it. It is not
the record; the record is `CHANGELOG.md` and `docs/PLAN.md`. It stays current like this:

- **A user-visible change updates it in the same commit**: a new or
  changed capability its "Features" row, a new or moved key its "Keys"
  row, a new install step "Install". A change that does not alter what a
  user sees leaves it alone.
- **Condense, never accumulate.** One line per "Features" row (Notes
  within 160 characters): the current state, no history, no root causes.
  A second sentence belongs in `CHANGELOG.md`. "Keys" lists the essentials
  only; `?` in the app and `key_bindings` list every key.
- **Honest**: "Features" lists only what works today; planned work goes
  in its "On the way" line. The "Why calzero" points promise nothing the
  code does not do.
- **Checked by machine** where it can be: `tools/dev/readme-check.py`
  (keys exist, rows stay short) in `just lint-docs` and the pre-commit
  hook; `just release` refuses a release that adds features while the
  README is unchanged. The prose is checked by reading it: the
  `docs-writer` agent reviews the README on every user-visible change.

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
  dev-tooling), and `harness-version` — the version of the owner's
  harness standard this repo follows.
- Personal Claude settings: `.claude/settings.local.json`,
  `CLAUDE.local.md` (gitignored).

## Troubleshooting

| Symptom | Cause / fix |
|---|---|
| `docs-check` names a path or recipe that is right in context (another repo's file, a future file in a plan) | write the reference so it cannot be misread, or put `<!-- docs-check: ignore -->` on that line (above a code fence: the whole block); docs that record history go to `EXCLUDE` in `tools/dev/docs-check.py` |
| `rust-toolchain.toml` seems ignored | Arch's `rust` package has no rustup; the file only matters on rustup machines. `just doctor` checks the minimum version |
| macOS asks for the login password several times when calzero starts | the Keychain, once per token, for a program it does not know: choose "Always Allow". After every build again: the binary is not signed (`codesign -dr - target/debug/calzero`), see [macOS](#macos). |
| `just run` ends at once and the installed calzero comes forward | one calzero runs per user (its lock is in `$XDG_RUNTIME_DIR`, on macOS in `~/Library/Application Support/calzero`): quit the installed one first. A build with a newer store schema converts the store, and the installed older one cannot open it any more |
| `gpui-component` and `gpui` versions do not line up | `gpui-kit` 1.x pins the official `gpui` exactly (`=0.3.0`); the dev-dependency on `gpui` in `Cargo.toml` must name the same version |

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

## Screenshots and the demo store

The README's screenshots (`docs/screenshots/`) come from fictional
calendars, never from a real account. `just demo` runs
`examples/demo_store.rs`, which writes a throwaway store (a made-up design
lead, Alex Rivera, and the current week of a studio: a daily stand-up,
overlapping meetings, guests and their answers, Google Meet links,
all-day events, a declined meeting, a family calendar) in Google's shapes
through the same `apply` a sync uses, then opens calzero on it with
`CALZERO_DEMO=1`. In a demo run the accounts are never handed to the
poller, so nothing reaches Google, the keyring or the desktop, and its own
runtime directory lets it run beside your calzero. The week is the
current one, so the now line and today land where they would.

To retake them without the window on your desk, put it on a headless
Hyprland output (`hyprctl output create headless`), float it at
1600×1000, drive it with `hl.dsp.send_shortcut` (`n`/`b` select events,
`Enter` opens the card, `m` the month, `Ctrl+K` the command menu) and crop
`grim -o <output>` to the window.
