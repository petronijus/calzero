# calzero

A native, keyboard-first Google Calendar client for the Linux desktop. It
is built to stay open all day: dense week and day views that show as much
as fits, events created and edited from the keyboard in seconds, guests and
their availability, for several Google accounts at once — at a fraction of
the memory an Electron calendar needs.

**Status:** phase 4, power features (2026-11-17): on top of the read-only
views, events are created, edited, moved, copied and deleted from the
keyboard, guests are suggested as you type, and a command menu, search,
quick add, an agenda list, export and settings are in. Accounts are added,
signed in again and signed out in the app's accounts dialog (`A`); see
[`docs/PLAN.md`](docs/PLAN.md).

## Keys for power features

| Key | Does |
|---|---|
| `Ctrl+K` | command menu: every action by name, with its key |
| `?` | shortcuts overlay |
| `/` or `Ctrl+F` | search events |
| `Q` | quick add: type an event in one line |
| `L` | toggle the agenda list |
| `E J` | an event's video call: add, swap or remove (`Enter` adds the preferred one to an event without any) |
| `Ctrl+Shift+B` | dock the event panel at the right, or let it float |
| `E X` | export the selected events as an iCalendar file |
| `Ctrl+,` | settings |

## Keys for people

| Key | Does |
|---|---|
| `E P` | edit guests; `↑`/`↓` choose a guest or suggestion, `Enter` takes it, `Alt+O` optional/required, `Alt+X` remove, `Esc` closes |
| `F` | Meet with: pick people, see their calendars and suggested times |
| `P` | add someone's calendar to your list (a dialog; colour, hide or remove it from the sidebar) |
| `E F` | overlay the guests' free/busy on the grid (`Esc` hides it) |
| `E Y` / `E N` / `E M` | answer yes / no / maybe (in the open card without `E`, as all its keys); an event of a series asks which events (`Tab` switches) and what is typed there goes along as a note; for a no there are ready-made ones to click |
| `E Shift+Y` / `Shift+N` / `Shift+M` | answer with a note |
| `Shift+O` | out of office: days away (the selected event's), which of their invitations to decline, a message; Google declines new ones. Offered for a new event named as time off (`Alt+H` hides the offer); `Alt+Shift+O` or the cross by the account turns it off; Settings → Out of office says what it starts with |
| right click | an event's context menu, each entry names its key |

In Meet with, `Ctrl+↑`/`↓` changes the meeting length and `Enter` on an
empty field creates the event at the chosen time. Every key is listed in
`key_bindings` in `src/ui/mod.rs`.

## Install / Build

calzero ships no binary yet; you build it. Google sign-in works out of the
box: every build carries calzero's own Google OAuth client, so you add your
accounts with `A` and sign in with Google, no Google Cloud project needed.
On Arch or Omarchy: install the toolchain, then `just package` and
`just install`. Every step, and what each optional piece (your own OAuth
client, a Workspace, address suggestions, Teams meetings) adds:
[Building your own calzero](docs/development.md#building-your-own-calzero).

## Quickstart

On a machine with the pinned toolchain ([`docs/development.md`](docs/development.md)):

```sh
just setup     # checks the toolchain, installs git hooks, fetches dependencies
just check     # fast lane: formatting, clippy, docs, unit tests
just ci        # full gate: check + optimised build
just run       # run the app (needs your OAuth client, see above)
```

`just` alone lists every recipe.

The version: `calzero --version`, or About (`Ctrl+Shift+I`) in the app.
What changed in each release: [`CHANGELOG.md`](CHANGELOG.md); how a release
is cut: [`docs/development.md`](docs/development.md#releasing).

## How it works

- **UI:** GPUI (the GPU-accelerated framework behind the Zed editor), native
  Wayland, rendering from a local store so the window never waits on the
  network.
- **Data:** Google Calendar API v3 per account, synced incrementally into a
  local SQLite store; edits are applied optimistically and sent in the
  background.
- **Sign-in:** OAuth 2.0 for installed apps (loopback redirect + PKCE);
  tokens live in the Secret Service keyring. Guest suggestions use the
  contacts, other-contacts and directory read scopes; the consent screen
  lets each be declined, and calzero then skips that source.

## Layout

```
src/        the app: library modules (testable without a window) + main.rs
tools/dev/  formatter, docs check, commit-msg check, toolchain doctor
docs/       plan, development guide, research
private/    optional, gitignored overlay of the maintainer (build environment, notes)
```

## Docs

| Doc | For |
|---|---|
| [`docs/PLAN.md`](docs/PLAN.md) | phases, current status, decisions |
| [`docs/development.md`](docs/development.md) | toolchain, setup per OS, checks, git hooks, troubleshooting |
| [`AGENTS.md`](AGENTS.md) | rules for coding agents (Claude Code, Cursor, Codex) |

## Stack

Rust (edition 2024) · GPUI · Google Calendar API v3. Dev tooling: just ·
lefthook · gitleaks · rustfmt · clippy · ruff (dev scripts).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state
otherwise, any contribution intentionally submitted for inclusion in
calzero by you, as defined in the Apache-2.0 license, shall be dual
licensed as above, without any additional terms or conditions.
