# Plan

chronos replaces the Notion Calendar desktop app (an Electron wrapper,
about 1 GB resident) for daily use on the Omarchy desktop. Each phase ends
in something usable, so the old app can be switched off as early as
possible. Requirements: the analysis in
[`research/notion-calendar.md`](research/notion-calendar.md), §9 (P0/P1/P2).

## Decisions

- 2026-11-13 — Native Rust app with GPUI; no webview (Tauri/WebKitGTK or
  CEF would still run the heavy web frontend). Google Calendar only, two
  accounts (personal, Google Workspace work); no Notion integration; own
  visual design, the old app's UX patterns as input only.
- 2026-11-13 — Full replacement as the goal, delivered phase by phase.
- 2026-11-13 — The keyboard model follows the old app's, because that is
  what makes it fast: single-key commands on the grid, `E`-chords for
  editing the selected event, `Mod+K` command menu. It needs an explicit
  focus rule (single keys only when no text field has focus), decided in
  phase 2.
- 2026-11-13 — No shortcut sends e-mail without asking. Holding `Mod`
  while moving commits with `sendUpdates=none` to "this instance"; the
  old app's "update and e-mail instantly" has no equivalent.
- 2026-11-13 — Delete is delayed locally: the event disappears at once,
  the remote delete is sent only after the undo window (`Mod+Z`) expires.
  Undo never re-inserts an event (a new id would lose RSVPs and send a new
  invitation, and only the organiser could do it at all).
- 2026-11-13 — The same event on several calendars is one block, keyed on
  `iCalUID` plus the instance start (`originalStartTime`); the block keeps
  every calendar's copy, and an edit goes to one copy with its own etag
  (the organiser's when the user organises it).

## Phase 0 — feasibility (next)

The two things that can sink the project are checked before anything else.

- [ ] **GPUI stack.** Decide the dependency: `gpui` from crates.io (0.2.x),
  `gpui-component` (0.9.x, which depends on its own `gpui-pre` fork, not on
  crates.io `gpui`), or a pinned git revision of Zed's `gpui`. Criterion:
  builds on stable, has the widgets we would otherwise write (text input,
  popovers, virtual lists), and a clear update path.
- [ ] **GPUI on this desktop.** A window with a week grid and ~300 laid-out
  events (`layout.rs`) on Hyprland/Wayland, RTX 5090, 7680×2160 @ 120 Hz:
  frame time while scrolling, resident memory, HiDPI text, IME/keyboard.
- [ ] **Google sign-in.** Google Cloud project with a desktop OAuth client,
  loopback redirect + PKCE. Request every scope the plan needs in one
  consent: `calendar`, and for guest autocomplete `contacts.readonly`,
  `contacts.other.readonly`, `directory.readonly`. Sign in with the
  personal account and the Acme Workspace account; find out whether the
  Workspace admin blocks unverified apps or third-party API access, and
  what it takes to allow it. Set the consent screen's publishing status to
  production (unverified is fine under 100 users) or trust the app in the
  Workspace admin console: a "Testing" app's refresh tokens expire after
  7 days.
- [ ] **Client secret at build time.** The desktop client's secret ships in
  the binary (Google does not treat it as confidential) but not in the
  repo: inject it from 1Password at build time (`option_env!`), with a
  `just` recipe and the path for the Arch package.
- [ ] **Keyring.** Store and read the refresh tokens through the Secret
  Service API (e.g. the `oo7` crate) on Omarchy.
- [ ] **Observe the old app** for the analysis' open questions 1, 2, 4, 8
  (block content per height, overlap layout, in-place title edit, agenda
  view): about 10 minutes at three zoom levels.

## Phase 1 — read-only calendar

- [ ] Local store (SQLite) with a schema version and migrations.
- [ ] Decide recurrence handling: sync series masters and expand RRULEs
  locally, or sync expanded `singleEvents` (`syncToken` cannot be combined
  with `timeMin`/`timeMax`, so the expanded form is unbounded).
- [ ] Sync per account: `calendarList`, incremental `events.list` with
  `syncToken`; `status: cancelled` deletes locally; on 410 clear that
  calendar's local data and resync fully; background polling; offline start
  from the store.
- [ ] Views: day (`1`/`D`), 2–9 days (`2`–`9`), week (`0`/`W`), month (`M`);
  horizontal scroll that snaps to periods; now line.
- [ ] Density: hour-height zoom (`Shift+Mod+.` / `,` / `0`, persisted,
  12 hours per screen by default); all-day lane with "+N" overflow,
  collapsible (`Shift+Mod+A`); multi-day spans; overlap layout; one block
  for the same event on several calendars (same iCalUID).
- [ ] Calendar list per account: show/hide, colours, default calendar,
  order; declined events (`Shift+Mod+D`), weekends and hidden days
  (`Shift+Mod+E`).
- [ ] Navigation: `T` today, `J`/`K` next/previous period, arrows, `.` go to
  date with free-text dates; sidebar (`` ` ``) with mini month.
- [ ] Time zones: primary plus up to three more columns with labels; `Z`
  travel, `Esc` back.

## Phase 2 — fast creation and editing

- [ ] Focus and mode rule for single-key commands (see Decisions).
- [ ] Create by click (30 min default), drag (range, across days), all-day
  lane click and `C`, on the default calendar.
- [ ] Drag to move and resize with 15-minute snapping (`Alt` hour,
  `Ctrl+Alt` 5 minutes); duplicate (`Alt`-drag, `Mod+D`); cut/copy/paste at
  the cursor time; delete with a local undo window; undo (`Mod+Z`).
- [ ] Selection: `X`, `N`, `B`/`Shift+N`, `Shift`/`Mod`-click, `Shift`-drag
  box, `Mod+A`.
- [ ] Event panel with every field (title, time, zone, repeat, guests,
  conferencing, location, links, description, reminders, busy/free,
  visibility, colour) and the full `E`-chord set.
- [ ] Recurring scope (this / this and following / all) and "send update
  with or without e-mail", asked every time; `Mod` held commits instantly
  without e-mail to this instance (see Decisions).
- [ ] Optimistic writes with `etag` conflicts and visible rollback.

## Phase 3 — people

- [ ] Guests with autocomplete (recent, contacts, Workspace directory,
  groups); optional/required; organiser; RSVP states and notes.
- [ ] Guests' free/busy overlaid on the grid (`E` `F`, Google `freeBusy`).
- [ ] RSVP yes/no/maybe (+ note) from the panel, context menu and chords.
- [ ] Google Meet added to meetings; join from the panel and `Mod+J`;
  Meet/Zoom/Teams links recognised in location and description.
- [ ] Meet with (`F`): pick people, overlay their calendars, suggested
  times. Teammate calendars (`P`, Workspace).

## Phase 4 — command menu, search and the rest of the GUI

- [ ] Command menu (`Mod+K`) with every action; searchable shortcut panel
  (`?`).
- [ ] Event search (`/`, `Mod+F`) with select and go to.
- [ ] Local natural-language quick add ("Lunch tomorrow 12", "1:1 w/ alice
  mon 10 weekly").
- [ ] Agenda view; ICS export; open in Google Calendar.
- [ ] Settings (week start, time format, default duration, theme).

## Phase 5 — desktop integration

- [ ] Reminder notifications with snooze; upcoming-meeting notification
  with Join.
- [ ] "Next meeting" in the Omarchy bar (widget) with join and RSVP; global
  shortcuts for show/hide and join.
- [ ] Invite inbox (pending invites).
- [ ] Single instance, autostart, an Arch package built from this repo.

## Later / maybe

- [ ] Rooms and resources by building; focus time and out-of-office
  events; busy blocks mirrored between calendars.
- [ ] Availability: copy free slots as text; booking links need a web
  service.
