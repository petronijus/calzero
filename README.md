# chronos

A native, keyboard-first Google Calendar client for the Linux desktop. It
is built to stay open all day: dense week and day views that show as much
as fits, events created and edited from the keyboard in seconds, guests and
their availability, for several Google accounts at once — at a fraction of
the memory an Electron calendar needs.

**Status:** phase 1, read-only calendar (2026-11-15): sync and polling
of both accounts, and a window with day, 2–9 day, week and month views.
Accounts are added, signed in again and signed out in the app's
accounts dialog (`A`); see [`docs/PLAN.md`](docs/PLAN.md).

## Quickstart

On a machine with the pinned toolchain ([`docs/development.md`](docs/development.md)):

```sh
just setup     # checks the toolchain, installs git hooks, fetches dependencies
just check     # fast lane: formatting, clippy, docs, unit tests
just ci        # full gate: check + optimised build
just run       # run the app
```

`just` alone lists every recipe.

## How it works

- **UI:** GPUI (the GPU-accelerated framework behind the Zed editor), native
  Wayland, rendering from a local store so the window never waits on the
  network.
- **Data:** Google Calendar API v3 per account, synced incrementally into a
  local SQLite store; edits are applied optimistically and sent in the
  background.
- **Sign-in:** OAuth 2.0 for installed apps (loopback redirect + PKCE);
  tokens live in the Secret Service keyring.

## Layout

```
src/        the app: library modules (testable without a window) + main.rs
tools/dev/  formatter, docs check, commit-msg check, toolchain doctor
docs/       plan, development guide, research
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
