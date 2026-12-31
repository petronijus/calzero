# Plan

calzero replaces the Notion Calendar desktop app (an Electron wrapper,
about 1 GB resident) for daily use on the Omarchy desktop. Each phase ends
in something usable, so the old app can be switched off as early as
possible. Requirements: the owner's analysis of that app (P0/P1/P2), kept
in the private overlay (`private/research/`, see [`research/`](research/README.md)).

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
- 2026-11-13 — UI stack: `gpui-kit` 0.9.1, one dependency that pins the
  matching GPUI (`gpui-pre` 0.3.12, Zed's weekly upstream snapshot; the
  crates.io `gpui` 0.2.x is a year old) and brings `gpui-component`: text
  input, command palette, virtual lists, popovers, dialogs, menus, mini
  calendar, date picker, notifications. Upstream GPUI, not the optional
  `gpui-fast` fork. Updates move all of them in lockstep.
- 2026-11-13 — Keyring: `oo7` 0.7 on its async-io runtime (the reactor GPUI
  already uses), no tokio.
- 2026-11-13 — Two kinds of Google OAuth client, because a Workspace that
  blocks third-party apps it has not configured (`access_not_configured`
  for an External project's client) trusts its own Internal apps:
  - A client for any Google account: a Desktop client of an External
    consent screen, **In production** so refresh tokens do not expire after
    7 days. Unverified, so the first consent shows Google's "unverified
    app" screen once.
  - Optionally a client for one Workspace: a Desktop client of a project in
    that organisation with the consent screen **Internal** (org users
    only, no verification, no 7-day token expiry). A non-org account gets
    `org_internal`.
  Which client signs an account in: the user picks the kind at sign-in; an
  account of the Workspace's domains takes the Workspace client again
  later. Revised 2026-11-29: the kinds were `Personal` and `Acme` with the
  work domain hard-coded; they are now `ClientKind::Google` (any account)
  and `ClientKind::Workspace`, whose domains, name and client the user
  brings (build variables until 2026-12-28), so the repo can be public (see
  the 2026-11-29 and 2026-12-28 decisions below and
  [`development.md`](development.md#clients-of-your-own)).
- 2026-11-13 — New meetings must show up within seconds, not on the next
  poll. Google push (`events.watch`) needs a public HTTPS endpoint, so a
  small relay (Proxmox VM behind a Cloudflare tunnel, per the deploy
  standard) receives the notifications and forwards "calendar X changed"
  to the running app over a websocket; the app then fetches with its own
  `syncToken`. The relay never sees tokens or event data, only channel ids.
  Without the relay (offline, relay down) the app polls with `syncToken`
  every few seconds while focused and less often in the background.
  Rejected: the Notion Calendar MCP (unclear whether it e-mails guests)
  and driving the Google Calendar web app headless.
- 2026-11-16 — Focus rule for single-key commands: a key without a
  modifier is bound only in the key contexts of the grid
  (`CalendarGrid`) and the calendar list (`CalendarList`), or of a dialog
  that owns the keyboard (`Accounts`, `TimeZones`). A text field, and
  every overlay that holds one (go to date, zone search, later the event
  panel and quick add), is not inside those contexts, so while it has
  the keyboard every key is text; `Esc` returns the keyboard to where it
  was. Commands that must work everywhere use `Ctrl` (`Ctrl+R`,
  `Ctrl+Q`, later `Ctrl+K`). The headless UI tests type the grid's keys
  into a field to hold this.
- 2026-11-15 — Recurring events: the store keeps series masters, their
  exceptions and cancelled instances (tombstones) as `events.list` sends
  them with `singleEvents=false` and a `syncToken`; the app expands
  series locally for the visible range. The expanded `singleEvents` form
  was rejected because `syncToken` cannot be combined with
  `timeMin`/`timeMax`, so it would be unbounded.
- 2026-11-15 — A cancelled series master removes the master only, never
  its exceptions: each exception keeps the status Google gives it. A real
  full listing held 8 deleted masters with 58 cancelled and 3 still
  confirmed instances (invitations to single instances), in either order
  around the master. Removing the exceptions with the master made the
  result depend on that order and hid events Google still shows. Whether
  an incremental pass after the organiser deletes a series also cancels
  every exception is not verified, so it does not have to be: an
  incremental pass that cancels a master asks Google (`events.get`, read
  only) about each of its stored exceptions the pass did not mention.
- 2026-11-19 — Renamed from chronos to calzero, lowercase everywhere
  (crate, binary, Wayland `app_id`, window title, keyring, paths, the bar
  widget `petronijus.calzero`, `CALZERO_*` variables, the GitHub repo). An install from before
  moves on calzero's first start (`src/legacy.rs`, also before the sync
  and poll spikes open the store): the directory `<data>/chronos` to
  `<data>/calzero`, then inside it `chronos.sqlite3`'s `-wal`/`-shm` and
  last the database to `calzero.sqlite3`; the avatar cache likewise. Only
  renames, never a delete, and a crash at any step is finished by the next
  start. Not while a chronos runs (its lock, held during the move, or a
  process named chronos: on macOS and in older builds it had no lock); a
  failed move stops the start rather than open an empty store, and a
  chronos store left beside an existing calzero one is reported. Refresh
  tokens move one by one when first read: stored as calzero's item, then
  the chronos item removed (if that is refused, the next load retries);
  keyring operations run one at a time, so a sign-out cannot be undone by
  a move in flight. A refused start exits with 1.
  `calzero --next` reads only the new store, so the bar shows nothing
  until calzero has started once. The Arch package `replaces` chronos;
  `just install-bar-widget` trashes the former widget's link. Exported
  `.ics` files now carry `UID:<id>@calzero` for events without an iCalUID.
- 2026-11-21 — Address suggestions come from Mapy.com's REST API
  (`/v1/suggest`): free on the Basic tariff (250,000 credits a month, no
  card; without paid consumption turned on it just stops for the month),
  the best data for Czech addresses. Google Places needs a billing
  account, the public Photon instance is for demos only, Nominatim forbids
  autocomplete. Only the typed text is sent, the key in the
  `X-Mapy-Api-Key` header. The key was compiled in from
  `CALZERO_MAPY_API_KEY`; since 2026-12-28 it is the user's, imported.
  Without one there are no address suggestions. Opening a
  location stays a plain Google Maps link (`E G`), no API.
  - [x] Create the Mapy.com key (done 2026-11-22): project "calzero"
    (id 23981), Basic tariff, paid consumption off, no payment method;
    the key is in the owner's build environment. Checked live: `suggest` answers 200
    with places for "Rudolfinum", and the packaged build carries the key.
- 2026-11-29 — The repo goes public. Account kinds and secrets are build
  configuration, not code: `ClientKind::Google` signs any account in,
  `ClientKind::Workspace` is offered only when the build names a Workspace
  (`CALZERO_GOOGLE_WORKSPACE_DOMAINS`, `_NAME`, own client id and secret).
  A wrapper (`with-oauth.sh`, until 2026-12-28) read the variables from the
  environment and from a build script in `private/`, the
  owner's gitignored overlay (its own git repo); the public tooling no
  longer knows a password manager. The owner's account specifics and the
  research note on the replaced app live in that overlay. Variable
  renames: see `CHANGELOG.md`.

- 2026-12-01 — No OAuth client in the source, calzero's own included.
  GitHub's push protection refused calzero's Desktop client in
  `src/auth.rs`; its secret is not confidential once it ships (RFC 8252),
  but a public repository is not its place, and Google scans public code
  for client secrets. The official packages carry it from
  `private/release-env.sh` (`just package-public`); a build from source
  uses its own client. The history was rewritten before the first public
  push (the client, the research note, the owner's work domain and names
  removed); the original is the private `calzero-history` repo and a
  bundle in the overlay.

- 2026-12-28 — One calzero for everybody: the clients that are somebody's
  own are read at run time, not compiled in (replaces the build variables
  of 2026-11-21 and 2026-11-29, and the own builds of each release, which
  lagged behind and could not update themselves). A build carries at most
  calzero's own Google client. A Workspace's internal app, a Microsoft app,
  a Mapy.com key or another Google client come from `calzero
  --import-clients`: `NAME=value` lines, checked, kept as one keyring item
  (`src/clients.rs`), read when the app starts and again when it is told
  they changed. Not a plug-in: these are values, and code loaded into the
  app would see every token.
  - A refresh token works only with the client that got it, and asked with
    another it looks revoked. So that client's id is kept beside the token
    in the keyring, with the token's fingerprint (an item of its own, so an
    older calzero still reads the token; for older tokens from the first
    time they work), and no other is ever tried. If the clients cannot be
    read, no account is connected, the keyring is asked again later, and a
    sign-in asks it first.
  - Without its client an account stays, with its events and its token, and
    stops syncing; importing the client again brings it back.
  - The own builds and their tooling are gone (`own-macos`, `own-repo`,
    `with-oauth.sh`); the owner installs and updates the official packages.
  - What must not be public (an employer, a Workspace's domain) is listed in
    the private overlay; `tools/dev/private-words.py` refuses it in commits,
    packages and release notes.

- 2026-12-01 — The description is formatted text, edited as it looks
  (`RichField` on gpui-component's editor, its text decorations drawing
  the marks). Google keeps a description edited in its own editor as
  HTML; showing it raw was the bug, and showing it as plain text lost what
  people put in it. The model (`src/view/description.rs`) is text plus
  marks, read from Google's HTML and written back so it reads as the same;
  a plain description stays plain until it gets a mark. Only what Google's
  editor offers: bold, italic, underline, strikethrough, links, lists.
  Live run, `just description-spike` on "calzero test" (personal account,
  no guests): each mark, nested marks, nested and numbered lists (a list
  from 8, Czech dates), spaces, an empty line, a web address and a plain
  line with `&` read back from Google as sent, on insert and on a patch.
- 2026-12-16 — `gpui-kit` 1.0 on the official GPUI 0.3.0
  (zed-industries/gpui) instead of the `gpui-pre` snapshots. Measured on
  the demo store: 1.5 ms of CPU a frame in the week against 1.9 before.
  Not `gpui-fast`: as fast as before only, because it draws the kept
  sidebar anew with every frame, and it has an open bug of idle CPU on
  macOS. Emoji in plain text still come out black where DejaVu Sans has
  them, until a GPUI release has zed-industries/gpui#471
  (`style::ui_font` names the colour fonts already).

- 2026-12-31 — macOS gets an app of its own, without GPUI: AppKit and
  SwiftUI in the system's current design (Liquid Glass, macOS 26 and newer),
  the days and the month drawn by calzero's own Metal renderer. One toolkit
  for both systems meant a Linux window on a Mac (its own toolbar, menus,
  text fields, no Services, no VoiceOver) and a whole frame laid out and
  painted for every scroll step. Linux keeps GPUI; the library stays the one
  core of both. Details: [phase 7](#phase-7--the-native-macos-app).
- 2027-01-01 — Linux gets a native app too, and GPUI goes from the project:
  GTK 4 and libadwaita around calzero's own GL canvas, on the same desk and
  the same drawing records as the Mac. Details:
  [phase 8](#phase-8--the-native-linux-app-gpui-out).

## Phase 0 — feasibility (next)

The two things that can sink the project are checked before anything else.

- [x] **GPUI stack.** `gpui-kit` 0.9.1 (see Decisions), 2026-11-13.
- [x] **GPUI on this desktop.** `examples/week_spike.rs`: a week grid with
  300 laid-out events on Hyprland/Wayland, RTX 5090. Measured 2026-11-13
  in a 1268×1020 tiled window, redrawing every frame: the view renders in
  0.2–0.45 ms (of the 8.3 ms budget at 120 Hz), 115–120 fps while the
  window was visible (Hyprland throttles hidden windows), first build 48 s.
  Memory: 224 MB RSS, of which ~120 MB is the shared Nvidia driver and
  ~19 MB Mesa loaded by the Vulkan loader; 126 MB PSS, 61 MB private.
  Full screen 7680×2160, 2026-11-16: 102–120 fps, the view renders in
  0.15–0.18 ms; text, scrolling and zoom were found fine.
- [x] **A Workspace can be connected.** Internal app in the Workspace's
  organisation (see Decisions); consent and loopback redirect verified
  2026-11-13.
- [x] **Google sign-in in the app.** `src/auth.rs`: loopback redirect on an
  ephemeral `127.0.0.1` port + PKCE S256, `access_type=offline`, the client
  chosen per account; code exchange with ID-token identity and `hd` check,
  refresh, revoke. Scopes in one consent: `openid`, `email`, `calendar`,
  `contacts.readonly`, `contacts.other.readonly`, `directory.readonly`.
  `just sign-in-spike workspace` (then named `acme`), 2026-11-13: a Workspace account signed in,
  every scope granted, refresh token stored in the keyring and refreshed,
  6 calendars listed (2 owner, 4 reader). Revoke is unit-tested only; it
  runs live with sign-out in the app.
- [x] **Client secret at build time.** A wrapper, `with-oauth.sh`, put the
  clients into the build environment (until 2026-12-28, when they became
  the user's own, read at run time);
  `option_env!` compiles them in (`just run`, `just sign-in-spike`). Left:
  the same for the Arch package build (phase 5).
- [x] **Google client out of Testing.** The External project published to
  production with a privacy policy (see Decisions). `just sign-in-spike
  google` (then named `personal`), 2026-11-13: a consumer account signed in, every scope
  granted, refresh works, 5 calendars listed (3 owner, 2 reader).
- [x] **Keyring.** `src/secrets.rs` (`TokenStore`, `oo7`) stores, reads and
  deletes a token in gnome-keyring on Omarchy from GPUI's background
  executor; `examples/keyring_spike.rs`, 2026-11-13.
- [x] **Observe the old app** for the analysis' open questions 1, 2, 4, 8
  (block content per height, overlap layout, in-place title edit, agenda
  view): about 10 minutes at three zoom levels. 2026-11-16, captured from
  its window at three hour heights: chip content, calendar stripes,
  response styles and the cascading overlap are recorded in
  the private research note ("Observed in the live app"); 4 and
  8 are left to calzero's own design.

## Phase 1 — read-only calendar

- [x] Local store (SQLite) with a schema version and migrations.
  `src/store/` (2026-11-15): bundled SQLite in WAL mode, `user_version`
  migrations (a newer schema is refused, never downgraded), accounts,
  calendar lists, events with typed time columns plus the raw JSON,
  per-calendar `syncToken`, exclusive sync passes per calendar (a lease,
  older passes stale) and mark-and-sweep full passes; events that do
  not parse are kept hidden and reported. `src/event.rs` and
  `src/calendar.rs` parse Google's resources (`jiff` for instants, civil
  dates and IANA zones).
- [x] Decide recurrence handling: series masters plus their exceptions,
  synced with `syncToken` (`singleEvents=false`) and expanded locally for
  the visible range; exceptions keyed on `iCalUID` + `originalStartTime`
  (see Decisions, 2026-11-15).
- [x] Expand recurring series locally (`RRULE`, `RDATE`, `EXDATE` in the
  master's zone, across DST) for the visible range, applying the stored
  exceptions and tombstones. `src/recurrence/` (2026-11-15): an RFC 5545
  expander on `jiff` and the system tzdb (the `rrule` crate was rejected:
  it requires chrono-tz, a second, bundled tz database), tested against
  the RFC's examples; `src/series.rs` turns a stored master into the
  instances of a range with Google's instance ids, hiding instances that
  exceptions replace. The work follows the range shown, not the series'
  age, and is capped (an absurd rule yields `TooComplex`; the view then
  shows the master's own occurrence).
- [x] Check recurrence against Google on a test calendar: a series whose
  start does not match its rule (`WEEKLY;BYDAY=MO;COUNT=2` started on a
  Tuesday). 2026-11-16, calendar "calzero test" (personal account, no
  guests): Google shows the Tuesday plus two Mondays, so a start the
  rule does not produce is an extra instance outside `COUNT`; calzero
  counted it as the first of `COUNT`'s (one reading of RFC 5545) and
  now follows Google. The same series with `UNTIL` matched as it was.
  The calendar stays for the write tests of phase 2.
- [x] Sync per account: `calendarList`, incremental `events.list` with
  `syncToken`; `status: cancelled` deletes locally (a cancelled instance
  of a series stays as a tombstone); on 410 resync fully, sweeping the
  events the full pass did not return only when it ends (the store's
  `begin_full_sync`); offline start from the store. `src/google/` and
  `src/sync/` (2026-11-15): the Calendar API's read side (a 401 renews
  the token once; 429, `rateLimitExceeded` and 5xx back off with jitter
  and `Retry-After`; a network error is left to the next poll), the
  calendar list (an entry this version cannot read keeps its stored
  calendar; a list without the account's primary calendar is refused,
  never applied) and one pass per calendar (page-token cycles fail it, a
  failed pass releases its lease); a failing calendar does not stop
  the others, an offline or revoked account ends the run and leaves the
  store as it was. `just sync-spike`, 2026-11-15, both accounts: full
  sync of 14 calendars (about 6,000 events and tombstones) in 7–12 s,
  a poll of an account in about 2 s.
- [x] Polling with `syncToken` (see Decisions). `src/sync/schedule.rs`
  and `src/sync/poller.rs` (2026-11-15): every 10 s per calendar while
  focused, 60 s in the background, a catch-up poll on regaining focus;
  the calendar list every 5 minutes and at once after a 404 or 403;
  calendars whose token expires on two passes in a row (Google's holiday
  calendars answer 410 to every token) move to an hourly schedule until
  a pass keeps its token; a failing calendar backs off alone (30 s
  doubling to 30 minutes, never under `Retry-After`); an unreachable
  account backs off as a whole (5 s doubling to 5 minutes); a revoked
  sign-in, a token endpoint refusing the client (any 4xx) or a calendar
  list without the account's own calendar stops it until it signs in
  again; a refresh or a push notification
  makes its targets due at once. The poller owns its store connection
  and talks to the app over channels. `just poll-spike`, 2026-11-15,
  both accounts: a poll cycle of an account takes about 1.5 s, the
  holiday calendars went hourly after their second pass.
- [x] The network coming back and the machine waking poll every account
  at once. 2026-11-17: NetworkManager reaching full connectivity and
  logind's `PrepareForSleep(false)`, on the system bus
  (`src/sync/wake.rs`; nothing to hear without one). Not seen live yet
  (it needs the network to drop or the machine to sleep).
- Not planned (2026-12-16):
  Push relay (see Decisions): `events.watch` channels renewed before
  expiry, the relay forwarding "calendar X changed" over a websocket
  (reconnect with backoff) as `PollNow` for that calendar. Waits for a
  host (a VM behind a Cloudflare tunnel), deployed only on the owner's word.
- [x] Views: day (`1`/`D`), 2–9 days (`2`–`9`), week (`0`/`W`), month (`M`);
  horizontal scroll that snaps to periods; now line. `src/view/` and
  `src/ui/` (2026-11-15): `just run` opens the window on this week
  (Monday first until settings exist), reads the store on the background
  executor and starts the poller with the accounts whose refresh tokens
  are in the keyring; a pass that changed something reloads the view.
  The time grid draws 12 hours per screen, timed blocks by wall-clock
  minute (split at midnight; on the day summer time ends a block during
  which the clock went back keeps its real length), all-day events and
  timed events of 24 hours or more as bars in a lane above; the month
  draws bars for whatever covers a whole day or several, a line per timed
  event and "+N more" when a cell is full. Calendars show as Google's
  grid does (`selected`, not hidden), in their colour; a series whose rule
  cannot be expanded shows its master once and the toolbar says so. The
  neighbouring periods are laid out beside (month: above and below) the
  shown one; a touchpad pan follows the fingers and, 120 ms after the last
  scroll event (Wayland sends no gesture end), snaps to the neighbour it
  got 15 % into, else back; a wheel notch steps a period. `T`, `J`/`K`
  and `Ctrl+R` (poll now) came with it. Checked live 2026-11-15 on both
  accounts: week, month, 3 days. Left: the pan on a touchpad (the owner).
- [x] Density: hour-height zoom (`Shift+Mod+.` / `,` / `0`, persisted,
  12 hours per screen by default); all-day lane with "+N" overflow,
  collapsible (`Shift+Mod+A`); multi-day spans; overlap layout; one block
  for the same event on several calendars (same iCalUID).
  `src/view/density.rs`, `src/view/occurrence.rs` (2026-11-15): zoom steps
  of 4–24 hours per screen, the top hour kept (since 2026-12-29 any height
  between, by a pinch or Ctrl + wheel around the mouse, and the widest is
  the whole day fitted below the lane, `Shift+Ctrl+9`); the all-day lane shows
  three rows with "+N" per day (click: every row), `Shift+Ctrl+A` cycles
  capped → every row → collapsed (a count per day) → capped; hours and
  collapse are stored in the store's new `settings` table (schema 2).
  Copies of one occurrence (same `iCalUID` and instance start, on
  different calendars) are one block in the colour of the preferred copy
  (an account's own calendar, then calendars it can edit), keeping the
  other copies for edits; two events of one calendar never merge. A bar
  that began off screen keeps its title in view. Checked live 2026-11-15.
- [x] Calendar list per account: show/hide, colours, default calendar,
  order; declined events (`Shift+Mod+D`), weekends and hidden days
  (`Shift+Mod+E`). `src/ui/sidebar.rs`, `src/view/{list,prefs}.rs`
  (2026-11-16): the sidebar lists each account's calendars; shown or
  hidden, a colour from Google's palette, the place in the list and the
  default calendar for new events are calzero's own (schema 3,
  `calendar_prefs`), never written to Google. Keyboard: `Tab` to the
  list, arrows or `J`/`K`, `Space` show/hide, `C` next colour, `Shift+C`
  Google's colour, `Enter` default, `Alt+↑`/`↓` move within the account,
  `Esc`/`Tab` back (a read-only calendar cannot be the default; quick
  changes are shown at once and stored in order); the mouse toggles
  with the eye, the dot opens the colours, and the three dots (right click,
  `O`) the rest (since 2026-11-23; a swatch and the name before). The account's own answer to each event is stored
  (`self_response`, filled from the stored JSON by the migration);
  declined events show struck through, or not at all with
  `Shift+Ctrl+D`; a merge prefers a copy the account did not decline.
  `Shift+Ctrl+E` hides the weekend: a week shows five columns, N days
  count shown days only, the month drops the columns. Hiding any other
  weekday waits for the command menu (phase 4).
- [x] Navigation: `T` today, `Shift+→`/`Shift+←` next/previous period (`J`/`K`
  until 2026-11-23; done with the views), arrows, `.` go to date with free-text dates; sidebar (`` ` ``)
  with mini month. 2026-11-16: `←`/`→` move a few days by a day (a week
  or a month by a period), `↑`/`↓` scroll an hour (a month by a month);
  `.` opens a field that reads `5 Nov`, `Nov 5`, `5.11.`, `2026-11-05`,
  `fri`, `next fri`, `in 10 weeks`, `+3d`, `2 months ago`, `dec`
  (`src/view/goto.rs`), and returns the keyboard where it was; the
  sidebar (`` ` ``, `;` on Czech QWERTY, `Ctrl+B`; open state remembered)
  has a mini
  month that jumps to a day and shows the period on screen. Headless UI
  tests (`src/ui/tests.rs`) drive these keys through the real keymap.
- [x] Sign-in in the app: add an account (the browser consent of
  `src/auth.rs`, the token into the keyring, the first sync), sign out
  (revoke, forget the token and the account's data), and sign in again
  when an account needs it; until then `just sign-in-spike`.
  2026-11-16, built, live run with both accounts still to do: the
  accounts dialog (`A`, or an account's name in the sidebar) lists the
  accounts with their state; `Enter` adds an account of a kind the build offers (Google, Workspace),
  or signs the selected one in again when it needs to (`S` for any
  account; its own client, pre-selected on Google's page; `Enter` on an
  account that works does nothing), `Ctrl+C` copies the consent link,
  `Esc` cancels the
  wait and closes the listener (a token Google already issued is still
  kept and polled); signing in again as another account is refused.
  `Delete` asks: `Enter` removes the account from this computer (token
  out of the keyring), `R` first revokes calzero's access at Google,
  which ends the OAuth client's whole grant and so signs the account
  out on every computer (`src/account.rs`; Google out of reach changes
  nothing). Then the poller stops the account and deletes its data
  between two steps (`Command::ForgetAccount`). Accounts cannot change
  until the start has handed the stored ones to the poller. An account
  without a token on this machine shows "sign in again". Headless tests
  drive the dialog with a fake in place of Google and the keyring.
  The selected row shows its actions as buttons with their keys, and
  "Add…" rows act on a click. Live, 2026-11-16: the personal account
  removed from this computer (its calendars left calzero) and added
  again through Google's consent (calendars back). Live, 2026-11-17:
  Google had revoked the personal account's access ("access was revoked;
  sign in again"); signed in again from the dialog (`A`, `S`) and it
  synced at once. Revoking at Google (`R`) is unit-tested; it runs live
  only with a throwaway Google account, since a revoke would also sign
  the real accounts out on the MacBook.
- [x] Time zones: primary plus up to three more columns with labels; `Z`
  travel, `Esc` back. `src/view/zones.rs` and `src/ui/zones.rs`
  (2026-11-16): the hour columns left of the grid, the primary one
  closest to it; each secondary column shows its time at the primary
  zone's hour lines (`14`, `13:30` for a zone off by half an hour, read
  on the day on screen, so summer time is right), its header the label
  or the abbreviation (`EST`, `UTC+04:00`). The default list is the
  system's zone (`local`, so a laptop that changes zones takes the
  calendar along). `Z` searches zones by city (`tokyo`, `new york`;
  `↑`/`↓` pick, `Enter` travels), `Esc` on the grid travels back; travel
  is never stored. `Shift+Z` (or a click on the headers) opens the time
  zones dialog: `Enter` makes a zone primary or adds one, `R` labels,
  `Delete` removes, `Alt+↑`/`Alt+↓` move; the list is stored in the
  settings. Asking on an OS zone change is a phase 5 item.

## Phase 2 — fast creation and editing

- [x] The API's write side (`src/google/write.rs`, 2026-11-16):
  `events.insert`, `patch`, `delete` and `move`. `SendUpdates` is a
  required argument without a default; changes to an existing event
  carry its `Etag` as `If-Match`, and a 412 is `ApiError::Conflict`,
  never retried; an insert carries a client-chosen id (26 characters of
  base32hex), so repeating it after a lost answer gets 409 and returns
  the event the first attempt made; a patch, delete or move is repeated
  only after answers that mean it was not carried out (429, rate
  limits), never after a 5xx. Deleting an event already deleted answers
  412 too (the delete changed its etag), so a 412 on delete reads the
  event and counts as done when it is cancelled; a 404 is not done (a
  wrong id or a lost calendar). `events.move` enforces `If-Match`, and
  the etag in its answer is not the one the destination accepts next, so
  the moved event is read back from there. Sync's fake Google panics on
  any write. `just write-spike`, 2026-11-16, calendars "calzero test"
  and "calzero test 2" (personal account, no guests): insert and its
  repeat, patch, move and delete with current and stale etags, every
  step as expected, nothing left behind (a failing step cleans up).
- [x] Focus and mode rule for single-key commands (see Decisions,
  2026-11-16).
- [x] Create by click (30 min default), drag (range, across days), all-day
  lane click and `C`, on the default calendar. `src/view/create.rs`,
  `src/ui/create.rs` (2026-11-16): slots snap to 15 minutes on the view's
  wall clock (a skipped hour starts after the gap); `C` takes the next
  quarter hour at least five minutes ahead today, or 09:00 on the
  period's first day; a press on an event is the event's, never a new
  one. A panel names the draft (`Enter` creates, `Esc` drops it, nothing
  sent); the default calendar is the one marked default, else the first
  account's primary, else the first writable. The insert goes through
  the poller (`Command::Insert`, the account's credentials, between two
  sync steps) with a client id and `sendUpdates=none`, and Google's
  answer goes straight into the store; until then the event is drawn
  faded with "saving…" (and stays until the load that shows it, so it
  never blinks out); a refusal removes it and says why in the toolbar.
  An insert whose answer was lost (network, 5xx) is sent once more under
  the same id, every insert makes its calendar poll at once, and an
  outcome nobody confirmed is said as "may have been created". From
  the title field the draft moves (`Alt+↑/↓`, a slot; `Alt+PgUp/PgDn`, a
  day), stretches (`Ctrl+↑/↓`, `Ctrl+PgUp/PgDn`) and turns all-day
  (`Alt+A`), so all of it works without the mouse. A drag ends wherever
  the mouse is let go (window-wide listeners), the second click of a
  double-click never presses a panel's button, and the "+N" chip and
  events never start a new one. The panel names the zone when it is not
  the system's (travel). Choosing another calendar comes with the event
  panel. Live run through the app, 2026-11-16, calendar "calzero test"
  as the default: `C` with a longer draft, an all-day draft moved and
  stretched by keys, then a click, a drag across two days and an all-day
  drag by mouse; Google got the right `dateTime` + `timeZone`, exclusive
  all-day ends and no attendees. Pressing on an existing event does
  nothing yet; that press belongs to selection and drag to move.
- [x] The form of a new event (2026-11-23): the draft's panel became a
  form with every field the event card has (typed times and days, repeat,
  guests, Meet or Teams, location, description, Drive files, calendar,
  colour, busy, visibility, reminders); `src/ui/draft.rs`, `view::create::typed`
  and `with_extras`. Live run: `just write-spike`, step 5, calendar
  "chronos test". Teams is covered by tests only (no live run before the
  the Workspace admin consents).
- [x] Feel of creating (2026-11-16, after the live run): a sent event is
  drawn at once as Google will have it, laid out with the others (no
  faded "saving…"); a drag follows the mouse to the nearest 15-minute
  boundary (`Alt` an hour, `Ctrl+Alt` five minutes), shows its time while
  it moves, and a twitch under 4 px is still a click. Drags are tracked
  window-wide, so they no longer stop over an existing event.
- [x] Drag to move and resize with 15-minute snapping (`Alt` hour,
  `Ctrl+Alt` 5 minutes); duplicate (`Alt`-drag, `Mod+D`); cut/copy/paste at
  the cursor time; delete with a local undo window; undo (`Mod+Z`).
  `src/ui/drag.rs`, `clip.rs`, `edit.rs`, 2026-11-16: the body moves an
  event (every selected one with it, on the wall clock), its top and
  bottom edges its start and end; all-day bars move by days. `Alt+↑/↓`
  moves the selection a slot, `Shift+Alt+↑/↓` its end, `Alt+←/→` a day.
  Copies never carry guests or conferencing. `Delete` hides the events
  and sends the delete after 6 s unless `Ctrl+Z`; `Ctrl+Z` otherwise
  sends the old values back (asking again when the change e-mailed the
  guests), and a change Google refused leaves no undo step.
- [x] Selection: `X`, `N`, `B`/`Shift+N`, `Shift`/`Mod`-click, `Shift`-drag
  box, `Mod+A`. `src/view/selection.rs` + `src/ui/select.rs`, 2026-11-16;
  a selected event is drawn filled, `Esc` lets go; in the month too.
- [x] Event panel with every field (title, time, zone, repeat, guests,
  conferencing, location, links, description, reminders, busy/free,
  visibility, colour) and the full `E`-chord set. `src/view/panel.rs` +
  `src/ui/panel.rs`, 2026-11-16: `Enter` or a double click opens it;
  each field goes as its own patch when left or confirmed; guests always
  ask whether to e-mail them; an answer (`E Y/N/M`) goes to the
  account's own copy; `E C` moves the event to another calendar of the
  same account (`events.move`) or sets its colour, which the grid now
  draws (`colorId`, store V4). Links are `attachments` (Google may keep
  only Drive files: check live).
- [x] Recurring scope (this / this and following / all) and "send update
  with or without e-mail", asked every time; `Mod` held commits instantly
  without e-mail to this instance (see Decisions). `src/ui/ask.rs`: "all"
  moves the master on the wall clock and moves its rule's days with it
  (`BYDAY`, `BYMONTHDAY`, `UNTIL`, `EXDATE`; rules that cannot move are
  refused); "this and following" is one poller write (`WriteOp::Split`:
  the master is cut with `If-Match`, the rest is created only then, and
  the cut is undone when that fails); deleted and changed instances
  after the cut are left out of the new series. A series shown by its
  master alone only offers "all", `Ctrl` included.
- [x] Optimistic writes with `etag` conflicts and visible rollback. A
  change shows at once and goes when a load has it; a 412 takes it off
  and says the event was changed elsewhere. The poller follows its own
  versions (`own_versions`), so two quick changes are no conflict while
  a change made elsewhere still is. The store keeps a newer row against
  an older listing, and an unchanged listing writes nothing (no reload
  every poll for the holiday calendars).
- [x] The copy an edit goes to (a merged block holds every calendar's
  copy, `Occurrence::copies`): changes go to the organiser's copy
  (`organizer.self`, or `guestsCanModify`), never just the shown one; an
  RSVP goes to the answering account's own copy; a generated instance has
  no stored etag, so it is fetched (`events.instances` / `events.get`)
  before the write; a block flagged `unexpanded_series` asks for the
  scope instead of patching the master. `calzero::view::edit::target`;
  a generated instance is read first and its write is a conflict when
  its time is no longer the one the user saw. A guest's copy is never
  the way (see the live run below).
- [x] Live run of editing, 2026-11-16, through the app by keys on
  "calzero test" (the others hidden locally): create, move and lengthen
  (`Alt+↓`, `Shift+Alt+↓`), `Ctrl+Z`, the panel's busy/free, location,
  colour, Meet (Google set it up) and repeat (daily, with its zone),
  "this and following" (one split: the master ends before the instance,
  the rest is a new series), deleting one generated instance, "all"
  (the master moved), moving one generated instance, a move to "calzero
  test 2" (`events.move`) and a held delete. Found and fixed there:
  Google accepts a non-Drive link as an attachment and drops it (the
  panel now takes only Google Drive files and says why); moving a whole
  series brought a deleted instance back (the moved rule now keeps
  deleted and changed instances out with `EXDATE`s at their new slots,
  checked live, and its `Ctrl+Z` restores it exactly).
- [x] The rest of the live run, 2026-11-16/17, on "calzero test" with
  the work account as the guest:
  - A guest's change does not reach the event, even with
    `guestsCanModify`: patching the work account's copy moved only that
    copy, the organiser's event and everyone else kept the old time.
    calzero therefore changes only through the organiser's copy and
    refuses a guest's ("only the organiser can change it"); an answer
    still goes to the guest's own copy.
  - A guest added with "Tell the guests" on got Google's invitation
    e-mail (checked in the inbox); with it off nobody is e-mailed.
  - A Google Drive document attaches (`attachments`, Drive links only).
  - Google drops the instances changed on their own when a series is
    cut ("this and following") or moved as a whole: calzero now makes
    their changes again on the matching instances in the same poller
    write (`WriteOp::Series`, `carry`), and `Ctrl+Z` makes them again in
    the whole series. Deleted instances stay out with `EXDATE`s. Checked
    live: move all, split with a move, undo of the split, each with a
    changed instance.
  - Changing an instance makes a new version of its series: after
    carrying changes the poller reads the series' version back and takes
    it as its own, so the undo that follows is no conflict.

## Phase 3 — people

- [x] Guests with autocomplete (recent, contacts, Workspace directory,
  groups); optional/required; organiser; RSVP states and notes.
  - Suggestions as the user types: the stored events' guests at once
    (`Store::people_met`, met most often first), then the accounts'
    contacts, "other contacts" and the Workspace directory from the
    People API as they answer. Each account has lookup workers of its own
    (`src/lookup.rs`), apart from the poller, one per source plus one for
    calendar reads; a worker answers only the newest text, so typing fast
    costs one request per pause. A source the account did not grant
    answers empty and is not asked again.
  - Groups: a group's address is invited like a person's (Google expands
    it); it is suggested when the user's events had it. Expanding a group
    into its members needs the Admin SDK and is not done.
  - Each guest shows its answer (Yes/No/Maybe/Awaiting) and its note;
    the organiser marks guests optional or required.
  - The first guest of an event without a call brings Google Meet along.
- [x] Guests' free/busy overlaid on the grid (`E F`, Google `freeBusy`).
  One narrow lane per person under the user's own events, asked again for
  the days shown as the user moves; `Esc` on the grid hides it.
- [x] Out of office (`Shift+O`): days, title and message as Google's own
  event on an account's primary calendar; the invitations of those days
  listed, those ticked declined with the message once Google has it, one by
  one and nobody e-mailed (free and all-day ones are kept unless chosen).
  An event named as time off (`view/art.rs`) offers it for its days or
  hours; its defaults are in Settings → Out of office.
  Live 2026-11-25 on the personal account (2027-03-06): one single meeting
  and one instance of a series declined, one kept, the rest untouched;
  and hours (2027-03-01), offered by a new "Day off", both undone.
- [x] RSVP yes/no/maybe (+ note) from the panel, context menu and chords.
  `E Shift+Y/N/M` opens the panel at the note field and `Enter` sends the
  answer with it; the question a series asks (this event or all) has a
  field for the note too (typing goes into it) and, for a no, ready-made notes
  (tiles for the mouse, no shortcuts, as the owner chose); the right-click menu of an event names each command's
  key and does what the key does. Answers never e-mail anyone.
- [x] Google Meet added to meetings; join from the panel and `Mod+J`;
  Meet/Zoom/Teams links recognised in location and description (also
  Webex, Whereby, Around, BlueJeans, doxy.me).
- [x] Meet with (`F`): pick people, overlay their calendars, suggested
  times. Teammate calendars (`P`, Workspace).
  - Suggested times: working hours (9–18, Monday to Friday) of the next
    two weeks when everyone, the user's own calendars included, is free;
    with too few, the times fewest people are busy follow. `Ctrl+↑/↓`
    changes the length. `Enter` on a time opens a new event there with the
    people as guests and a Meet call; creating it asks whether to e-mail
    the invitations (off unless chosen).
  - Teammates (`P`) is a dialog in the middle of the window that pins a
    colleague's calendar to the account's list (`calendarList.insert`),
    where it syncs like the others: coloured, hidden (kept) or removed
    from the sidebar (`calendarList.delete`, two clicks, never an own
    calendar). It needs a calendar the account may read; with only
    free/busy shared nothing is added and Meet with (`F`) is the way.
    2026-11-18. The same day: a bin on the row's hover and `Del` in the
    list remove it (the first press asks), and a person's calendar shows
    their portrait and name from the People sources instead of their
    address; a toolbar button collapses and opens the sidebar.
- Live run 2026-11-17, against the real accounts (read-only apart from a
  test calendar): suggestions from the stored guests while typing; a
  guest added to an event in "calzero test" got Google Meet with it and
  no e-mail (`calzero.guest@example.com`); Meet with read a colleague's
  free/busy through the work account and suggested free times; teammates
  showed a colleague's events with titles. Cleaned up afterwards.
- Second live run 2026-11-17, after the integrity review: a meeting made
  with Meet with in "calzero test" (guest at example.com, no e-mail) got
  its guest, organiser and Meet call; `Ctrl+Z` of it and of a guest added
  with Meet both went through.
  - Found: Google answers a write that asks for a call with the call set
    up, and still makes a new version of the event a moment later, so the
    undo that followed was a 412. The poller now keeps the version of
    each own write that asked for a call; on a 412 it reads the event,
    and when nothing but the call changed it takes Google's version as
    its own and sends the write once more. Any other change is still a
    conflict.
  - Not run live: an RSVP note (it answers on the account's own copy, as
    the answers already checked live do) and the optional/required
    toggle (mouse only so far).

- [x] Parity with the old app's meeting flow (asked for 2026-11-17).
  - People picked with `F` (Meet with) or `P` (teammates) become the
    guests of an event made on the grid by click, drag or `C`, with a
    Google Meet call where the calendar allows one; creating it asks
    whether to e-mail them, as Meet with's suggested times do.
  - Meetings can start late and end early: `Ctrl+,` "Meetings start" /
    "Meetings end", on time, 5 or 10 minutes (off by default). It trims a
    new event with guests as its draft opens (so it shows and can still
    be moved); a meeting left under 10 minutes, an all-day one and a time
    typed in quick add stay as they are.
  - Which new meetings get their calendar's default call by themselves:
    `Ctrl+,` "Automatic call", on every calendar (the default), on work (Workspace)
    accounts only, or by hand (`E J`).
  - The toolbar has buttons for what the keys do, as the old app's
    header: Today (`T`), the previous and next period (`←`/`→`; `Shift`
    with them over a few days, `J`/`K` until 2026-11-23), the views
    (Day, 3 days, Week, Month, and the number of days shown when it is
    another), Settings (`Ctrl+,`) and the command menu (`Ctrl+K`).
  - The mouse wheel scrolls the grid over an event too (its block takes
    clicks, not the wheel).
  - An invitation not answered yet is drawn as the old app draws it: a
    dashed outline in its calendar's colour, no fill (grid, all-day lane,
    month).
  - The inbox lists what is new, as the old app's notifications: what
    already waited when it first read the invitations counts as seen, and
    `Delete` puts one aside (nothing goes to Google; the grid still shows
    it unanswered). Before, it listed every series never answered (16 on
    the work calendar, some from 2025).
  - The event panel is a card that floats beside the event, over the
    days, as the old app's (they keep their width): a click on an event
    opens it next to that day's column (right of it, else left), `Enter`
    next to the selected event's day; a click on empty grid closes it (the
    next one makes an event). "Dock" in its header puts it back at the
    right with the days beside it, "Float" floats it again; the choice is
    stored (`view.panel_docked`).
  - The event card laid out as the old app's, most used first: the
    title; the times with their length, the day, zone and repeat; the
    participants (how many and how they answered, the organiser and the
    next two with an avatar and a badge for their answer, "See all N"),
    the account's own Yes | No | Maybe with a pen for a note, a field to
    add one; the call (its service, code and Join); the agenda; then
    place, links, calendar, busy, visibility, reminders. Lucide icons
    (the kit's bundled set) mark each row; the keys stay at the end of
    each row. Guests' names and photos come from the People sources
    when the event's JSON has no name (`Ask::Identify`, once a session per
    address; the directory is asked for the part before the `@`, which it
    matches, not a whole address); photos are fetched only from Google's
    photo hosts into `~/.cache/calzero/avatars` and kept 30 days. Checked
    live 2026-11-18: names for every guest of the Workspace, photos where one is set
    (`examples/identify_spike.rs`). Initials on a colour stand in for the
    others.
  - The card has the window's whole height; only its side follows the
    click.
  - Overlapping events cascade as the old app's: one starting inside a
    longer one once that one's title can be read is drawn over it,
    indented, with a solid fill (`calzero::layout::cascade`); events that
    start together still share the width.
  - The event panel heads the guests with how they answered: "4 guests ·
    2 yes · 1 no · 1 awaiting" (rooms not counted); each guest's answer
    and note were already there.

## Phase 4 — command menu, search and the rest of the GUI

- [x] Command menu (`Mod+K`) with every action; searchable shortcut panel
  (`?`).
  - `Ctrl+K` works from anywhere, a text field included, and gives the
    keyboard back to where it was. Every command is listed with the key
    the keymap has for it (read from the keymap, so it never names a key
    that does something else); words match as starts of words, initials
    ("gtd" → Go to date) or inside a word. Calendars are shown and hidden
    from it too. `?` opens the same list as the keyboard shortcuts.
- [x] Event search (`/`, `Mod+F`) with select and go to.
  - The shown calendars a year back and ahead, series occurrence by
    occurrence, read off the UI thread when it opens; titles and calendar
    names, accents and case ignored. Today first, then upcoming soonest
    first, then past latest first. `Enter` selects the event and shows its
    day, with the keyboard on the grid.
- [x] Local natural-language quick add ("Lunch tomorrow 12", "1:1 w/ alice
  mon 10 weekly").
  - `Q`: days as go to date reads them, times (`12`, `9:30`, `3pm`,
    `at 7`), ranges (`10-11:30`, `14 to 15`), lengths (`for 45 min`,
    `1.5h`), `all day`, repeats (`weekly`, `every weekday`,
    `every tue and thu`) and people (`w/ anna and bob`, from the guests
    of the user's events or typed addresses). What it reads shows under
    the field as it is typed. Without guests the event is created at
    once; with them the question about e-mailing the invitations comes
    first. A name nobody matches is said, not guessed.
- [x] Agenda view; ICS export; open in Google Calendar.
  - Agenda (`L`): the shown period as a list by day; events are selected,
    opened and changed as on the grid; a view key goes back to the grid.
  - Export (`E X`, the command menu, the context menu): the selected
    events as an `.ics` file in the downloads folder, never over an
    existing file. Open in Google Calendar is `E O` (phase 2).
- [x] Settings (week start, time format, default duration, theme).
  - `Ctrl+,`: the first day of the week (Monday or Sunday), the clock
    (24 or 12 hours, typed times read on either), how long a new event is
    (15 to 120 minutes, for `C`, a click and quick add), the theme (dark
    or light), declined events, weekends and animations (on or off).
    Each change applies at once and is stored with the other preferences.
- Also in this phase: the guests of an event are chosen with `↑`/`↓` in
  the guest field and made optional (`Alt+O`) or removed (`Alt+X`) from
  the keyboard.
- Checked live 2026-11-17 on the real accounts (read only): the command
  menu, search ("daily" found every occurrence of the work dailies, today
  first), quick add's preview, the agenda and the light theme.
- After the integrity review: ranges read as people mean them ("2-3pm",
  "12-1", "9-5"; an end on the next day is shown with its date); a name
  several people match is refused with the candidates, never guessed;
  bare hours typed on the 12-hour clock take the half of the day of the
  event; the command menu, search and settings wait while a question is
  open; a changed occurrence exported to ICS carries its
  `RECURRENCE-ID`; exports find the downloads folder in
  `user-dirs.dirs` and never leave a half-written file.
- Quick add live 2026-11-17 in "calzero test": "Standup every weekday
  9:15" made a series on weekdays only; "Party sat 22-1" ended at 01:00
  the next day; "Sync w/ calzero.guest@example.com fri 10 weekly" asked
  first, then made a weekly series with the guest and a Meet call and no
  e-mail. Cleaned up afterwards. Not run live: invitations sent by e-mail
  (`S` in the question).

## Phase 5 — desktop integration

- [x] Reminder notifications with snooze; upcoming-meeting notification
  with Join.
  - Each popup reminder of the shown calendars' events (the event's own,
    else its calendar's `defaultReminders`) is a desktop notification
    when it comes due; a meeting with a call also gets one a minute before
    it starts. Buttons: Join (when there is a call), Snooze 5 min, Open.
    Worked out off the UI thread every half minute; a reminder that came
    due while the machine slept is dropped after ten minutes. Shown with
    `notify-send` (arguments, never a shell; markup escaped).
- [x] "Next meeting" in the Omarchy bar (widget) with join and RSVP; global
  shortcuts for show/hide and join.
  - Built: `calzero --next` (the meetings ahead as JSON, read from the
    store, no running calzero needed), `calzero --join` (opens the call of
    the meeting on now or within 15 minutes), `calzero --answer <calendar>
    <event id> yes|no|maybe [--all]` (through the running calzero; this
    event, or every event of its series). In the bar's panel `y/n/m`
    answer the row's event, `Shift+Y/N/M` every event of its series. The bar widget `petronijus.calzero` is in
    `integrations/omarchy/` (`just install-bar-widget` links it into the
    shell's user plugins). Installing it is the item below.
- [x] Invite inbox (pending invites).
  - `I`: the invitations not answered yet, the next four months; a series
    once, by its next event. `Y`/`N`/`M` answer (nobody e-mailed,
    `Ctrl+Z` takes it back), `Enter` shows the event. The toolbar counts
    them.
  - An answer to an event of a series, from the inbox or the event panel,
    asks first as Google Calendar does: "This event" (`T`, the default)
    or "All events" (`A`). All events patches the master, which also
    replaces answers given to single events of the series (checked live
    2026-11-17: a "yes" to all turned an occurrence declined on its own
    into "yes", as Google Calendar's own "All events" does; after the
    change, live: `--answer … yes` answered that event alone and left an
    occurrence declined on its own as it was, `--answer … maybe --all`
    made all three "maybe").
  - The bar and `--answer` reach events outside the week on screen: one
    not shown is read from the store (from yesterday, four months ahead).
- [x] Single instance and an Arch package built from this repo.
  - Single instance: a second `calzero` brings the running window forward
    through the control socket (`$XDG_RUNTIME_DIR/calzero.sock`,
    owner-only) and ends at once (checked live: 14 ms). On macOS, which
    sets no such directory, both are in `~/Library/Application
    Support/calzero` (2026-12-28).
  - Arch package: `just package` builds `packaging/arch` from the
    checkout with the OAuth clients (the package is never committed or
    published). Built 2026-11-17.
- [x] Install on the desktop (2026-11-17, the owner's choice): the package
  (`pacman -U`), autostart as Notion Calendar's (an XDG entry,
  `~/.config/autostart/calzero.desktop`) with its window in the same tile,
  tabbed with it (`["calzero"] = "4"` in `hypr/zones_apps.lua`; both kept
  in the `omarchy-setup` kit), and the bar widget linked from the
  package (`just install-bar-widget`) next to the clock. Its first
  version showed nothing: it passed the glyph and the meeting together as
  the icon of a fixed one-slot button; now the meeting is the button's
  label, the button as wide as it (a long title cut at 280 px). The shell
  keeps a widget's component until it restarts (`omarchy restart shell`).
  Global shortcuts were not wanted for now.
- After the integrity review (2026-11-17): `--next`/`--join` read the store read-only, without
  migrating it (a store of another version is an error). One calzero is
  held by a lock in the runtime directory, which must be the user's own
  and closed to others; the socket reads one short line. Call links are
  web links only, everywhere. A meeting with a call is announced a minute
  before even without a reminder of its own; all-day events' reminders
  count from the start of their day; reminders due up to ten minutes
  before calzero started still come. The bar's answers wait their turn,
  and a failed one is said on the desktop.
- [x] Ask to change the primary time zone when the system's zone changes
  while calzero runs (a `local` primary follows it only at start).
  - The system's zone is read once a minute; a new one is offered under
    the toolbar, `Alt+Y` takes it (a `local` primary follows, a named one
    gives way and stays as a secondary zone), `Alt+N` keeps the zone and
    does not ask about that one again.

## Phase 6 — settings, notifications and conferencing

Asked for 2026-11-21: the settings were one short list, the calendars'
default reminders could not be reached at all, and meetings must be able
to get Microsoft Teams, not only Google Meet. Modelled on Notion
Calendar's settings (the private research note §8 and its
`settingsView.*` strings: General, Calendars, Notifications,
Conferencing), adapted: the keyboard reaches everything, and what Notion
only links to in Google (a calendar's default reminders) is edited here.

- [x] **Settings window** (done 2026-11-21): a large dialog with sections in a list on the
  left (General, Calendars, Notifications, Conferencing, Accounts,
  Shortcuts, About); `↑`/`↓` rows, `←`/`→`/`Enter` change, `Tab` /
  `Shift+Tab` sections, `Esc` closes; the command menu opens each section.
  The rows are data in the library (`view::settings`), the window only
  draws them.
- [x] **Notifications** (done 2026-11-21): desktop reminders on or off; the upcoming-meeting
  alert (off, at the start, 1, 2, 5 or 10 minutes before; today fixed at
  one minute); its sound; the snooze length (1–30 minutes).
- [x] **Invite notifications** (done 2026-11-21): a desktop notification with Yes/No/Maybe
  when a new invitation arrives (on by default, a switch in
  Notifications).
- [x] **Calendars** (done 2026-11-21): every account's calendars; for each one its colour,
  shown or hidden, default calendar, and its **default reminders**, written
  to Google with `calendarList.patch` (`If-Match`, only on the user's
  change) — what events with "default" reminders get.
  - [x] Manual run on a test calendar (done 2026-11-22, `just
    reminders-spike` on "chronos test"): a change with the current etag
    goes through; one with the etag from before it gets 412 from
    `users/me/calendarList/{id}`; `none` clears the defaults; the calendar
    ends as it started. A list entry is the account's own, so nobody is
    e-mailed.
- [x] **Conferencing** (done 2026-11-21): a default-call provider (Google
  Meet or Microsoft Teams) in Settings › Conferencing, with Google Meet's
  auto-add kept; `E J` uses the chosen provider. The Microsoft account is
  connected or disconnected from the same section.
  - [x] Custom-link providers (a name and a URL), and a
    default per account and per calendar; a provider picker on `E J`
    instead of one default (done 2026-11-24: `view::calls`; a calendar's
    default before its account's before the general one; a swap is one
    patch; only the exact stored address counts as a call).
  - Not planned (2026-12-16):
    Manual run of custom links on a test calendar: `E J` adds one to
    a timed event, swaps it for Google Meet and removes it; a 412 shows
    as a conflict; no guest is e-mailed unasked.
- [x] **Microsoft Teams through Microsoft Graph** (done 2026-11-21): a
  Microsoft 365 account connected with PKCE + loopback (the shared
  `oauth` core, as Google), the refresh token in the keyring
  (`secrets::store_microsoft`); `E J` with the Teams provider creates a
  meeting (`POST /me/onlineMeetings`, `ms::graph`) and puts its join link
  into the event's location (or description, keeping a physical location),
  so `E G`, Join and the notifications find it. The Entra app is
  registered in the owner's tenant (ids in the build environment,
  `CALZERO_MS_CLIENT_ID`, `CALZERO_MS_TENANT_ID`).
  - [ ] **Admin consent in that tenant**: its user-consent policy
    blocks users from consenting to the app ("Approval required"), although
    none of the three scopes needs admin consent by itself. A Cloud
    Application Administrator or Global Administrator grants it once:
    Entra › Enterprise applications › calendar › Permissions › Grant admin
    consent. Found 2026-11-22 by driving the consent URL; the redirect is
    `http://localhost:<port>` (the registration refuses `127.0.0.1`,
    AADSTS900971).
  - [ ] Manual run (after the consent): connect a real account, `E J` on a
    timed event, confirm a Teams link is created and joinable, and that
    removing it clears the field. No guest is e-mailed (the
    location/description patch sends `sendUpdates=none`).

## Phase 7 — the native macOS app

The next version's macOS app is written for the Mac. Decided 2026-12-31; the
code is on the branch `native-macos` until it is tried with real accounts:

- **The core stays in Rust.** Sync, store, time, recurrence and the views'
  logic are the library as before. New is `src/app/`, the *desk*: what a <!-- docs-check: ignore -->
  window knows and does (the data, selection, changes and undo, the
  question a change asks, the open event, drafts, people, out of office,
  reminders, updates) without any toolkit, on an executor of its own.
- **The bridge** (`macos/bridge`, UniFFI) gives the desk to Swift as plain
  records and calls. A change says which parts to draw again; Swift pulls
  those, once a frame.
- **The window** (`macos/App`, Swift 6): `NSSplitViewController`, `NSToolbar`,
  popovers, sheets, the menu bar, SwiftUI for the sidebar, cards and settings.
  Swift holds the focus, the text being typed, scrolling and animation, and
  nothing a write depends on.
- **The renderer**: rounded boxes and glyphs as instances in the calendar's
  own units (a day, a minute). Scrolling, a pan and the time only change the
  camera; a scene is built again for new data, a size or another zoom.
  Nothing is drawn at rest.
- **macOS 26 and newer**, Apple silicon and Intel. An older macOS keeps
  0.23: its updater tries the new app before it takes it.

Steps:

- [x] The desk and the bridge; the days and the month in Metal (2026-12-31)
- [x] Creating, editing, moving, the questions, undo, copy and paste
  (2026-12-31)
- [x] Settings, accounts, search, commands, invitations, the menu bar's next
  meeting, notifications, updates (2026-12-31; on the demo calendars)
- [x] People, free/busy, out of office, time zones, places, the list of days,
  export, illustrations, the command line (2026-12-31; on the demo calendars)
- [x] Measured against the GPUI build on the same Mac: CPU a frame, memory,
  start (2026-12-31, below)
- [x] The packaged app: signed, notarized by Apple, and put over 0.23.0 by the
  updater's own code of 0.23.0, in a folder of its own on the demo calendars,
  from a local release (a trial, nothing published; 2026-12-31)
- [ ] The packaged app with real accounts: the sign-ins it takes over from 0.23
  in the Keychain, and its notifications
- [x] What VoiceOver and Full Keyboard Access find in the windows, read from
  outside the app; the calendar list from the keyboard (2026-12-31)
- [ ] An hour with VoiceOver itself on, by ear

Measured 2026-12-31 on a MacBook (M3 Pro), release builds, the demo
calendars, the two windows in turns, medians of three rounds. The Mac was
busy with other work, which held GPUI near 30 frames a second; CPU a frame
compares better than the frame rate does.

| Scene | GPUI 0.23, CPU a frame | Native, CPU a frame | Frames a second |
|---|---|---|---|
| The week, laid out anew each frame | 1.83 ms | 1.70 ms | 30 → 84 |
| Scrolling the hours | 2.30 ms | 1.12 ms | 30 → 105 |
| A pan over the days | 2.08 ms | 1.11 ms | 30 → 98 |
| The month | 1.96 ms | 1.05 ms | 30 → 79 |
| A pan over months | 1.97 ms | 0.94 ms | 30 → 103 |

Measured again the same day with the Mac less busy, so that both draw all 120
frames a second (medians of five rounds in turns, from outside the apps):

| Scene | GPUI 0.23, CPU a frame | Native, CPU a frame | GPU a frame |
|---|---|---|---|
| The week, laid out anew each frame | 1.29 ms | 1.32 ms | 0.95 → 0.90 ms |
| Scrolling the hours | 1.28 ms | 0.91 ms | 0.96 → 0.65 ms |
| A pan over the days | 1.28 ms | 0.92 ms | 0.94 → 0.87 ms |

So the native window saves a good quarter of the CPU where only the camera
moves, more on a busy Mac, and nothing where the week is laid out anew. Left
alone neither takes anything worth naming: 0.2 and 0.3 ms of CPU a second.
(70–74 ms for GPUI stood here before; it could not be measured again.) Memory
is no better: 99 MB against 75 MB at rest, 213–221 MB against 207 MB while
every frame is drawn. The difference at rest is what SwiftUI keeps of its views
on the heap.

Later that day the same was measured with the Mac busy (load 20–100), and there
the native window lost frames: often 60–80 a second where GPUI held 120. Its canvas
had two frames to draw into and the main thread waited for the second. With a
third one it holds 118–120 in every run. A drag, measured for the first time,
cost 1.6–2.0 ms a frame: the Swift side UniFFI writes read its buffer slowly,
the days' names were drawn again at each step, and a scroll had AppKit look for
the pointer's view with every frame. Medians of five rounds in turns after that (load 23–51):

| Scene | GPUI, CPU a frame | Native, CPU a frame | Frames a second |
|---|---|---|---|
| An event dragged, a step each frame | 1.41 ms | 1.15 ms | 119 → 120 |
| The week, laid out anew each frame | 1.46 ms | 1.23 ms | 61 → 119 |
| Scrolling the hours | 1.32 ms | 1.24 ms | 45 → 120 |
| A pan over the days | 1.17 ms | 0.92 ms | 120 → 120 |

GPUI fell to 30–60 frames in some of these runs, and held 120 in the ones
before. The third frame costs memory while the window draws: 232–241 MB, GPUI
208 MB.

The start is slower: 489 ms from the launch to the first frame with events,
GPUI 343 ms, and 409 against 274 ms on the less busy Mac
(`tools/dev/start-time.py`, medians of 21 and 11 starts in turns). It was <!-- docs-check: ignore -->
579 ms before the store was read and the Metal pipelines were made beside the
window, and the sidebar after the first frame. What is left is AppKit's: the
window, the toolbar and their glass.

Left for later: the event card docked at the side; the GPUI window moved onto
the desk, so that its own copy of that logic (`src/ui/`) goes; widgets,
Shortcuts and Spotlight.

## Phase 8 — the native Linux app, GPUI out

Decided 2027-01-01, on the branch `native-linux` (on top of `native-macos`).
Performance comes first; the app then looks and behaves as one of the desktop's.

- **The window** is GTK 4 and libadwaita, in Rust: header bar, sidebar,
  popovers, dialogs, text fields with input methods, AT-SPI for screen readers,
  the system's light and dark, its fonts and accent colour. GTK 4.14 or newer
  (Ubuntu 24.04, Debian 13, Fedora 40, Arch).
- **One presentation layer.** What the Mac's bridge gives to Swift (the days,
  blocks, cards, forms as plain records) is what the Linux window draws, called
  from Rust directly. Neither app repeats logic; UniFFI is needed for Swift only.
- **The canvas** (days and month) is calzero's own renderer in OpenGL, with the
  Metal one's instances: rounded boxes and glyphs in days and minutes; a scroll
  or a pan changes the camera alone, and nothing is drawn at rest.
- **Its own layer.** The canvas is handed to the compositor as a surface of its
  own, so that a scroll does not redraw the window around it. Whether GTK does
  that well enough (`GtkGraphicsOffload`) or calzero keeps a Wayland subsurface
  is measured on the desktop. On X11 it is a part of the window.

The ways of drawing a week of 70 events, measured 2027-01-01 before the choice:
GTK 4.18 in a container on a headless Wayland compositor, with a GL driver that
drops the drawing, so this is the work of the processor alone (medians of three
rounds in turns). It says nothing about a graphics card.

| Way | Scrolling, CPU a frame | Laid out anew, CPU a frame |
|---|---|---|
| Own GL canvas in the window | 0.60 ms | 0.66 ms |
| GTK's own render nodes, kept while scrolling | 0.77 ms | – |
| GTK's own render nodes, made with every frame | 1.03 ms | 1.08 ms |

Steps:

- [x] The ways of drawing measured, the toolkit chosen (2027-01-01)
- [ ] The bridge shared by both apps, UniFFI in it for Swift only
- [ ] The canvas: the days and the month in GL, tests that read its pixels
- [ ] The window: sidebar, header bar, keys, moving in time, zoom
- [ ] Creating, editing, moving, the questions, undo, copy and paste
- [ ] People, free/busy, out of office, zones, places, search, commands,
  settings, accounts, invitations
- [ ] Reminders and notifications, updates, the command line and what it
  tells a running window
- [ ] Measured against 0.23 on the Omarchy desktop: CPU and GPU a frame,
  memory, start; no worse in any of them
- [ ] GPUI out: `src/ui/`, `gpui-kit`, its examples, tests and system libraries
- [ ] The packages with GTK, built and installed in containers
- [ ] A trial with real accounts

## Phase 9 — calzero in Blood

After phase 8 is done: a copy of calzero in a repository of its own, written
anew in Blood from top to bottom. The Rust calzero stays the app people use. The
spike of 2026-12-31 is where it starts from: a fictional week, drawn and
scrolled for 0.8–0.9 ms of CPU a frame on the MacBook (the native app
0.9–1.3 ms with much more around it), and about twice the GPU time.

## Performance review (2026-11-18)

Measured on the desktop against the real store (9,400 events, 688
series, 16 calendars), release build:

- Reading a view's events (`occurrences`) cost about 60 ms whatever the
  range: the range query walked every event that ever started before the
  range ends (30 ms), and each series' exceptions were two queries per
  series (25–50 ms). Now the range is read through indexes by the end
  (schema V5), and the exceptions of every series in one pass by the start
  they replace: 9–11 ms for a week, three weeks, a month or the inbox's
  120 days (`examples/load_spike.rs`; a test holds the exceptions of a
  long series that began before the range).
- `calzero --next` (the bar, every 30 s): 1–2 s in the morning, 60 ms
  after the first index fix, 14 ms now.
- The running app: 0.4 % of one core over a minute in the background,
  210–260 MB resident (of which the GPU driver is about 120 MB), 46
  threads; the window shows 280–600 ms after launch.
- Rendering keeps the loaded events borrowed (no copy unless a drag or a
  write is shown); the views reload after a sync pass that changed
  something and on navigation, off the UI thread.
- Rendering, measured with the app's own benchmark (`CALZERO_BENCH=week,
  month,days3,card,scroll calzero`, see `src/ui/bench.rs`; 1900×1040,
  release, the real store): building the element tree was 1.2 ms a frame
  for the week and 5 ms for the month, but a whole frame (GPUI's layout,
  paint and GPU submission included) cost 8.5 ms of CPU for the week,
  10.5 ms with the event card open and 20 ms for the month: over the 8.3 ms
  a frame has at 120 Hz. Two causes: 23 hour-line elements in each of the
  21 day columns (the periods before and after are built too, for a pan),
  and the neighbouring periods' events built while nothing pans. Now the
  hour lines are painted by the column's canvas and the neighbours' events
  are built only while a pan can show them: build 0.5 ms (month 1.2 ms),
  CPU per frame 3.2–3.6 ms for the week, 5.1 ms with the card, 6.3 ms for
  the month, all of it on the main thread. (The frame rate on the virtual
  monitor, about 27 fps, is the compositor's pacing of a window nobody
  sees, not the app's.)
- 2026-11-23, the same benchmark with `pan` and `monthpan` (1880×1000, a
  loaded machine, the process kept on the performance cores): the week 6.9
  → 4.1 ms of CPU a frame, scrolling 7.3 → 4.3 ms, the month 9.6 → 5.1 ms,
  a month on its way to the next 17.5 → 5.8 ms. Columns and weeks out of
  sight are not built, a week of the month takes its own events by instant
  before any wall clock, a block's texts are one element, the sidebar is a
  cached view (`ui::sidebar::Shown` is all it draws from), and the package
  is built with the `dist` profile (fat LTO, one codegen unit: about 8 %).
  mimalloc would take another tenth for some 12 MB more; left out. The
  idle app's 100 wake-ups a second are a thread of the NVIDIA driver.
- 2026-11-24, idle (two times 3 minutes, in the background): 0.22–0.25 % of
  one core, of which 0.14 % is a thread of the NVIDIA driver (99 wake-ups a
  second; no driver setting tried stops it) and about 0.1 % calzero, mostly
  polling. The bar's process every half minute (15 ms of CPU) is gone: the
  running app answers from the meetings it keeps.
- 2026-12-28, on the MacBook (0.19.0, up for 68 h, a store of 10,800 events
  and 871 series): the app had read about 200 GB from the disk. Every half
  minute the reminders read 11.5 MB, since the masters of all series were
  read for any range (1,419 pages), each row with its JSON in the middle.
  Schema V7 keeps the JSON (`event_json`) and the guests (`event_guests`)
  in tables of their own and an upper bound of each series' end
  (`series::ended_by`); the reminders are planned in memory
  (`upcoming::Kept`); an unchanged calendar list writes nothing and reloads
  nothing. Now: a load 1.2–1.9 ms for any range (was 17–23 ms), the masters
  113 pages, the people met 26 ms (was 140 ms), and no read at all in a
  minute at rest (demo mode on a copy of the store, so without polling).
  The migration takes a second; 720 months in three zones read the same
  from the bounded and the unbounded store.
- Left as it is: polling. With focus every calendar is asked every 10 s
  (16 calendars, about 80 requests a minute, holiday calendars hourly),
  without it every minute. Small `syncToken` reads, far under Google's
  quota; the push relay (phase 1) would replace most of them.

## Later / maybe

- [x] Overlays move (done 2026-11-20). Dialogs and menus fade in rising a
  few pixels and fade out; a floating event card (and the draft card) fades
  in from a little to the right; the docked event panel and the Meet with
  column slide in from the window's right edge and back out; the change
  question and the go-to box move too. Exits are shorter than entries. The
  keyboard never waits: focus moves at once and a leaving copy takes no
  clicks. Settings (`Ctrl+,`) has a last row "Animations" (stored as
  `view.motion`, default on); GPUI's reduce-motion turns it off too, and the
  headless UI tests run with it except the motion tests. A leaving copy
  is inert: its loads and input subscriptions end when it closes, and a
  late event read never fills a panel opened for another event. Durations,
  placement and exit progress are in `src/view/motion.rs`, the window side
  in `src/ui/motion.rs`.
- [x] Animate the sidebar toggle: it slides open and closed with the other
  animations (2026-11-20).
- [x] Animate the period change (week/day/month, next/previous; the keys,
  the wheel, and smooth wheel scrolling 2026-11-23,
  `src/ui/wheel.rs`, `view::glide`).
- [x] Versioning and About (2026-11-20): semantic versions with
  `Cargo.toml` as the one source, a tag and a `CHANGELOG.md` section per
  release (`just release`, [`docs/development.md`](development.md#releasing)),
  package versions from the tag (`just package` no longer rewrites the
  PKGBUILD), `just install`, `calzero --version`, and an About dialog
  (`Ctrl+Shift+I`, command menu) with the version in Settings' footer.
  `Esc` in the grid closes an event card a click opened before it lets go
  of the selection.
- [x] Dock/undock the event panel from the keyboard (done 2026-11-24:
  `Ctrl+Shift+B` and the command menu; a field being typed in keeps the
  keyboard).

- [x] `calzero --next` took about a second (2 s at worst). Measured
  2026-11-17: nearly all of it was reading each series' exceptions, which
  scanned the calendar's whole table because SQLite (no statistics) took
  the primary key over the partial index `events_series`. The two
  queries now name the index: `--next` 60 ms in a release build, and
  every view of the app reads the same way faster. No cache needed.

- [x] Pin a teammate's calendar to the calendar list (`calendarList.insert`)
  and remove it again. Done 2026-11-18 (see Teammates above); a live run
  against a real colleague's calendar is still to do.
- Not planned (2026-12-16):
  Expand a Google Group into its members ("invite separately"), rooms
  and resources browsable by building.

- Not planned (2026-12-16):
  Blocks closer to the old app (observed 2026-11-16): a dashed
  outline for invitations not yet answered, one colour stripe per
  calendar on a merged block, and the cascade for an event that starts
  inside a longer one (drawn over it, indented) instead of side-by-side
  columns.

- Not planned (2026-12-16):
  Rooms and resources by building; focus time and out-of-office
  events; busy blocks mirrored between calendars.
- Not planned (2026-12-16):
  Availability: copy free slots as text; booking links need a web
  service.
