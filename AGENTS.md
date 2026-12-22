# calzero — instructions for coding agents

calzero is a native, keyboard-first Google Calendar client for the Linux
desktop (Omarchy/Hyprland, Wayland), written in Rust with GPUI. It replaces
an Electron app that stays open all day: dense week and day views, fast
event creation and editing from the keyboard, guests and availability, for
several Google accounts (consumer and Google Workspace). No
Notion integration, no borrowed branding. This file is for every coding
agent (Claude Code, Cursor, Codex, …); humans start at `README.md`.

Read `docs/PLAN.md` for the current phase before starting work. The
analysis of the app it replaces is the owner's private research note
(`private/research/`, absent in a fresh clone; `docs/research/README.md`):
input for the design, not a spec to copy.

## Hard rules

- **No remote write without a user action.** Sync only reads; every
  insert, update, patch, move, delete or RSVP sent to Google traces back to
  one explicit user action. Updates, patches, moves and deletes send
  `If-Match: <etag>`; a 412 is a conflict shown to the user, never retried
  without the etag. A missing or stale local cache never causes a remote
  delete.
- **No unconfirmed invitation e-mail.** Every write sets `sendUpdates`
  explicitly (RSVPs and `events.move` included); `none` unless the user
  confirmed notifying guests in that action. No shortcut sends e-mail
  without asking.
- **Time correctness.** UTC instants plus an IANA zone for timed events (an
  event with an offset but no `timeZone` takes its calendar's zone); civil
  dates with an exclusive end for all-day events; recurring edits say which
  instances they touch.
- **The UI thread never blocks.** Network, disk and keyring work runs off
  it; views render from the local store.
- **Keyboard first.** Every user-facing action has a shortcut in the
  keymap, and an entry in the command menu once it exists (phase 4).
- **Secrets.** OAuth tokens only in the Secret Service keyring; no tokens
  in logs. No OAuth client, key or app id is in the repo, not even
  calzero's own Google client (project `calzero-app`): every one (the
  owner's, a Workspace's, Mapy.com, Microsoft Entra, calzero's) is
  injected at build time from the environment or a build script,
  `private/build-env.sh` for the owner's build and `private/release-env.sh`
  for the official packages (`docs/development.md`, "Building your own
  calzero" and "Releasing"). `.gitleaks.toml` refuses a Google client
  secret in a commit.
- No Notion (or any other product's) branding, icons or assets.
- All code, comments, docs, logs, commit messages and UI strings are in
  English.

## Commands

`just` is the only entry point; `just` alone lists every recipe.

| Command | What it does |
|---|---|
| `just setup` | check the toolchain, install git hooks, fetch dependencies |
| `just check` | fast lane: formatting, clippy, docs check, unit tests |
| `just ci` | full gate: `just check` plus an optimised build |
| `just fmt` | format everything (`tools/dev/format.sh`) |
| `just test` | unit tests only |
| `just run` | run the app (debug build, OAuth clients from the build environment); accounts are added in the app (`A`) |
| `just demo` | open calzero on a throwaway store of fictional calendars (`examples/demo_store.rs`, `CALZERO_DEMO=1`), for screenshots |
| `just sign-in-spike [google\|workspace]` | sign a real Google account in (phase 0 spike; default `google`) |
| `just sync-spike [e-mail…]` | sync signed-in accounts into the local store (phase 1 spike) |
| `just poll-spike [seconds]` | run the poller against the signed-in accounts (phase 1 spike) |
| `just write-spike <e-mail> <calendar> <second calendar>` | insert, patch, move, etag conflicts and delete on two test calendars (phase 2 spike) |
| `just description-spike <e-mail> <calendar>` | formatted descriptions at Google: written as the card writes them, read back, compared, deleted (a test calendar) |
| `just reminders-spike <e-mail> <calendar>` | a test calendar's default reminders at Google: set, stale-etag 412, none clears, put back (phase 6 spike) |
| `just package` | build the Arch package (`tools/dev/package.sh`, OAuth clients from the build environment); version from the last release tag |
| `just package-public [--on <host>]` | the official Linux packages for a GitHub release (`tools/dev/package-public.sh`): deb, rpm, Arch, tar.gz for x86_64 and aarch64 in a Debian 12 container; on a release tag, only calzero's own client from `private/release-env.sh` |
| `just package-macos`, `just publish-release <tag>` | a notarized universal `.dmg`, on a Mac or the macOS build VM it borrows and returns (`just build-vm down` after a broken run); then `packaging/release/<tag>/` onto the GitHub release with one signed `SHA256SUMS`, the apt, dnf and pacman repositories onto `calzero-packages`' Pages, and your own build into your own repository (`just own-repo <tag>`); on a Mac, `just own-macos <tag>` installs your own build as `/Applications/calzero.app` (no update key) |
| `just install` | `sudo pacman -U` the newest package built |
| `just release <version>` | cut a release: bump, changelog, `just ci`, commit, tag, package; pushes nothing; refuses new features with an unchanged README (`--readme-reviewed`) |
| `just build` | optimised build (`target/release/calzero`, OAuth clients from the build environment) |
| `just doctor` | check this machine against the pins below |

There is no hosted CI. `just ci` is the CI, run on the Omarchy desktop. A
change is done when `just ci` is green; a change to remote writes also
needs a manual run against a test calendar.

## Layout

```
src/lib.rs     library: everything testable without a window
src/account.rs signing accounts in and out: keyring token, revoke, in order
src/auth.rs    Google sign-in: PKCE + loopback redirect, refresh, revoke
src/avatars.rs guests' photos fetched from Google's photo hosts into ~/.cache/calzero
src/browsers.rs installed browsers (XDG desktop entries), the command that opens a link in one
src/calendar.rs calendar list entries (calendarList) parsed from Google
src/event.rs   events parsed from Google: instants + zones, all-day dates
src/google/    Calendar API: authorized reads with retries and backoff; writes
               (write.rs: insert/patch/delete/move, If-Match, sendUpdates);
               people.rs: People API searches (contacts, other contacts,
               Workspace directory), freeBusy, another calendar's events
src/http.rs    the shared HTTP client (ureq on the blocking pool, system CAs)
src/ics.rs     events as an iCalendar file (RFC 5545), for export
src/layout.rs  side-by-side layout of overlapping events in a day column
src/legacy.rs  moves an install from the app's former name (chronos) on first start
src/lookup.rs  per-account lookup workers (one per People source, one for
               calendar reads), apart from the poller, newest question wins
src/ms/        Microsoft 365 for conferencing: auth.rs (identity-platform
               sign-in, PKCE + loopback via oauth.rs, token refresh),
               graph.rs (a Teams meeting through Microsoft Graph,
               POST /me/onlineMeetings → join URL)
src/oauth.rs   the shared OAuth 2.0 PKCE + loopback core (RFC 8252, 7636):
               the loopback redirect server and PKCE, used by auth.rs
               (Google) and ms/auth.rs (Microsoft)
src/people.rs  guest suggestions ranking, free/busy, suggested times
src/places.rs  address suggestions from Mapy.com's suggest (key compiled in)
src/recurrence/ RFC 5545 RRULE/RDATE/EXDATE expansion on the wall clock
src/secrets.rs OAuth refresh tokens in the Secret Service keyring
src/series.rs  a series' instances for a view range, minus its exceptions
src/store/     local SQLite store: schema migrations, sync passes, queries,
               the app's settings
src/sync/      one account's sync: calendar list, a pass per calendar, 410 resync
               poll schedule (focus, backoff, slow calendars) and the poller;
               wake.rs: the network back or the machine awake polls all
src/update/    a newer release: the daily look at GitHub, how calzero is installed, signed checksums, self-update (app, tar.gz)
src/version.rs  the running build's version, commit, date, dirty flag (`version::THIS`)
src/view/      views' logic without a window: periods (hidden days), occurrences
               of a range (copies across calendars merged, declined), grid
               geometry (blocks, all-day bars, month cells), density, descriptions
               (Google's HTML as text and marks and back, description.rs), view
               preferences, go-to-date parsing, the calendar list, gesture pan,
               the accounts dialog, time zone columns and travel, new events
               (snapping, default calendar, the insert body), selection,
               edits (the copy a change goes to, times, series cuts) and the
               event panel's fields, the agenda list, 12/24-hour clock, date formats and regions (dates.rs), emoji.rs,
               the command list, quick-add parsing and event search, calls (call links, defaults per account and calendar, what `E J` offers and changes), out of office (away.rs), motion (durations,
               placement and exit progress of overlays), smooth scrolling (glide.rs), the settings' sections
               and rows (settings.rs)
src/main.rs    entry point; starts the GPUI app in src/ui/
src/ui/        the window: data loading off the UI thread, poller, keymap,
               time grid (blocks.rs paints a day's events as one element), month, sidebar, accounts and time zones dialogs,
               creating, selecting, dragging, copying and editing events,
               the question a change asks, the event panel (state to
               elements only), people.rs (guest suggestions, free/busy
               overlay, Meet with and teammates side panel), menu.rs (an
               event's context menu), agenda.rs (the agenda list),
               commands.rs (command menu and shortcuts overlay),
               notify.rs (reminders, the meeting alert, new invitations on the
               desktop),
               draft.rs (the form of a new event), daypick.rs (a date field's calendar), emojipick.rs,
               wheel.rs (the mouse wheel glides), art.rs (the event card's
               illustrations, `assets/events/`; which one: view/art.rs),
               away.rs (out of office, `Shift+O`), rich.rs (the description's
               formatted text editor), links.rs (links open in the chosen browser), about.rs (About dialog, `Ctrl+Shift+I`), places.rs (address
               suggestions under the location field), quickadd.rs, search.rs, settings.rs (`Ctrl+,`), motion.rs
               (overlays fade and slide in and out), export.rs (`E X`, iCalendar file), update.rs (`Ctrl+Shift+U`);
               headless UI tests in src/ui/tests.rs
examples/      the demo store (fictional calendars for screenshots,
               `just demo`), spikes (week grid benchmark, keyring round trip, sign-in, sync, poll,
               writes, descriptions at Google, who a guest is in the People sources, how long the views'
               event loads take)
tools/dev/     formatter, docs check, README check, commit-msg check, toolchain doctor,
               with-oauth.sh (OAuth clients, the Workspace, the Mapy.com key
               and the Microsoft Entra app ids from the environment or
               `private/build-env.sh` into the build),
               macos-run.sh (cargo's runner on macOS: signs, then runs),
               prune-target.py (one build kept in target/, after checks),
               package.sh (the Arch package), stage.sh (every package's
               layout), package-public.sh + linux-build.sh (official Linux
               packages), package-macos.sh + macos-build.sh + vm-lease.sh
               (the .dmg), publish-release.py + repo-build.sh (signed SHA256SUMS, apt, dnf and pacman repositories), own-repo.sh, own-macos.sh, event-art.sh (the card's pictures), release.py
CHANGELOG.md   what changed in each release
packaging/     arch/ PKGBUILD, linux/ build container + nfpm.yaml, release/ (ignored)
docs/          PLAN.md (phases, status), development.md, research/
private/       the owner's private overlay: its own git repo, gitignored
               here, absent in a fresh clone (build-env.sh, accounts.md,
               research/); nothing public depends on it
```

## Conventions

- Conventional Commits (`type(scope): summary`, ≤ 72 characters), enforced
  by the commit-msg hook. Scopes: layout, sync, ui, auth, store, dev, docs.
- Releases: semantic versions, `Cargo.toml` is the one source. Each release
  is a tag `vX.Y.Z` plus a `CHANGELOG.md` section; write notes under
  `## [Unreleased]` as you change behaviour, and cut with `just release
  X.Y.Z` (commit `chore(dev): release vX.Y.Z`). Never bump by hand. Steps:
  `docs/development.md`.
- Dependencies: `gpui-kit` pins GPUI (official `gpui`) and `gpui-component`;
  update them together, never one alone.
- Toolchain pins: Rust stable ≥ 1.99 (edition 2024); GPUI's system
  libraries on Linux (Vulkan loader, Wayland, xkbcommon, fontconfig,
  freetype). `just doctor` checks them.
- Looks come from `src/ui/style.rs`: text sizes (`TEXT_*_PX`), corners
  (`RADIUS_*_PX` or `rounded_full`), `CONTROL_PX`, `DOT_PX`, the palette;
  never a number at the use. Shared pieces (button, icon square, dot,
  heading) are in `src/ui/widgets.rs`.
- Formatting is automatic (pre-commit hook): rustfmt (`rustfmt.toml`) and,
  for the Python dev tooling, ruff (`ruff.toml`).
- `README.md` is the shop window: a user-visible change updates its
  "Features" or "Keys" row in the same commit, one line each, and
  `CHANGELOG.md` keeps the story (`docs/development.md`, "The README").
- The repo is public on GitHub. What is private to the owner (account
  specifics, build secrets, research notes) lives in the `private/` overlay,
  never in a public file.
- Dates in docs: YYYY-MM-DD, Europe/Prague.

Details, per-OS setup and troubleshooting: `docs/development.md`.
