# Changelog

What changed in each calzero release. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the versions
follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html): each
release is a git tag `vX.Y.Z`, cut with `just release X.Y.Z`, which turns
the Unreleased notes below into the release's section. Before 0.9.0 the
packages were numbered by commit count (`r71.c4c63e9`); pacman takes
0.9.0 as newer.

## [Unreleased]

## [0.23.0] - 2026-12-31

### Added

- A newer calzero installs itself: the macOS app and the tar.gz download it,
  check its signature and put it in place while you work, and it runs from the
  next start. Nothing restarts by itself. Settings › About › Install updates
  turns that off; calzero then offers it under the toolbar first, as before.
  Packages stay the package manager's.
- A release that comes out while an installed one waits for the restart takes
  its place.

### Changed

- The daily look for a newer release goes by the clock: a machine that sleeps
  most of the day no longer looks only every few days, and one that was offline
  looks again within the hour.
- On macOS the new app takes the old one's place in one step, so a power loss
  or a logout at the wrong moment cannot leave none.

### Fixed

- On macOS the replaced app stays, hidden beside the new one, until calzero
  starts again: one that was deleted while it ran could be refused its sign-ins
  by the Keychain.
- On Linux a calzero whose program was replaced while it ran (`calzero
  --update` in a terminal, a package upgrade) still knows how it is installed.
- An update that finds the disk full says so, rather than that GitHub is out of
  reach.

## [0.22.0] - 2026-12-29

### Added

- The hours of the day views stretch and shrink under your fingers: pinch on
  a touchpad, or turn the wheel with Ctrl held (on macOS Cmd too). The time
  under the mouse stays where it is, any height between four hours on the
  screen and the whole day is possible, and calzero remembers it.
- The whole day fits the window: zoom out all the way, or press
  `Ctrl+Shift+9`. It keeps fitting when the window changes or a week has more
  all-day events, and the hour labels thin out where they would touch.

### Changed

- The widest zoom used to be 24 hours counted without the all-day events, so
  the evening was cut off below the window; it is the whole day now.
- Building the optimised calzero for arm64 takes under 5 GB of memory instead
  of more than 7, so it fits a machine with 8 GB.

### Fixed

- `Ctrl+V` pastes at the time under the mouse also when the hours scrolled or
  zoomed under it since it last moved; it used to be the time from before.
- `Ctrl+V` in the month or the agenda, or with the mouse on the toolbar, no
  longer puts the copy at a time that is not in sight: it says where to point.
- A preference changed right before calzero ends is stored before it does.

## [0.21.0] - 2026-12-29

### Added

- Clients of your own, without building calzero. What used to be build
  settings (a Workspace's internal app, a Microsoft app for Teams meetings,
  a Mapy.com key for address suggestions, a Google client in place of
  calzero's) is now handed to any calzero once: `calzero --import-clients
  <file>` checks it and keeps it in the system keyring, a running calzero
  takes it over at once, and updates leave it alone. Settings › Accounts ›
  "Your own clients" names what there is and removes it (`Delete`), as
  `calzero --forget-clients` does; the accounts keep their tokens.
  `docs/development.md`, "Clients of your own".
- calzero remembers which client each account signed in with and never asks
  Google with another one, which would look like a revoked sign-in. An
  account whose client is gone says so and keeps its sign-in.

### Changed

- A build carries at most one client, calzero's own for Google
  (`CALZERO_GOOGLE_CLIENT_ID` and `_SECRET`, which the official packages
  have). The other `CALZERO_*` variables do nothing at build time any more:
  import them instead. `just own-macos`, `just own-repo` and the build
  script `private/build-env.sh` are gone with them.
- A keyring that could not be read at the start is asked again by itself,
  after a minute and then less and less often, and when you sign an account
  in; the accounts come back without a new sign-in. After you dismiss its
  prompt it is left alone until then.

## [0.20.0] - 2026-12-28

### Changed

- calzero reads far less from the disk. The local store keeps each event's
  JSON apart from what the views show, and knows when a repeating event has
  ended, so a view no longer goes through every series there ever was: on a
  store of 10,800 events a week, a month or the inbox loads in 2 ms instead
  of 20. The store is converted on the first start (about a second) and
  shrinks by a quarter; an older calzero cannot open it afterwards.
- Reminders are planned once and kept in memory until something changes. They
  were read from the disk again every half minute: 11.5 MB each time, over
  30 GB a day.
- A calendar list that comes back from Google unchanged is not written, and
  the views do not read everything again after it.
- After a change the calendar is drawn first; the inbox is read after it.
- The people you have met, suggested as guests, are found five times faster.

### Fixed

- On macOS a second calzero started beside the first. Now it brings the open
  one forward, as on Linux. Closing the window quits calzero there too; it
  went on running without one.
- Events stored by a sync that then lost the network are shown at once.
- The checks prune old builds out of `target/` again with cargo 1.100, and
  on macOS no longer remove the current build's examples.

## [0.19.0] - 2026-12-17

### Added

- How dates are written, in Settings › General › Dates: `16 Dec 2026`,
  `16.12.2026`, `16/12/2026`, `12/16/2026` or `2026-12-16`, in every date
  field, list, question, notification and the bar. Region above it sets the
  dates, the clock and the first day of the week at once (International,
  Central Europe, United Kingdom, United States).
- A calendar under every date field (new event, event card, out of office):
  its button, a click in the field or `↓` (`Alt+D` in the out of office)
  opens it, the arrows walk the days, `PageUp`/`PageDown` the months, `Enter`
  takes the day, `Esc` puts back what was there.
- An emoji beside an event's title, picked in the form (`Alt+E`) or on the
  card (`E U`): search by name, the ones used last first. At Google it is the
  beginning of the title, as when typed by hand.
- The event card has the day an event ends on, so an event can be stretched
  over several days there.
- Your own build of a release as a Mac app, with your own OAuth clients,
  signed and installed in `/Applications` (`just own-macos`).

### Changed

- Dates are written `16 Dec 2026` until another format is chosen; they were
  `2026-12-16`. Date fields also read what Go to date reads: `fri`,
  `tomorrow`, `5 Jan`, `5.1.` (the nearest one).
- Built on GPUI Kit 1.0 and the official GPUI 0.3: drawing takes about a
  fifth less CPU a frame than before.
- The event card follows its event: a time or title changed elsewhere or
  taken back with `Ctrl+Z` shows in its fields.

### Fixed

- Leaving a time field of an event over several days made it end on its
  first day.
- The end of an all-day event typed on its card did nothing.
- The macOS build checks the universal binary's architectures one at a
  time, as the `lipo` of newer Xcode needs.
- `just release` on a Mac tags the release and names `just own-macos`
  instead of failing on the Arch package.

## [0.18.0] - 2026-12-03

### Added

- Your own build of each release, with your own OAuth clients, in a
  signed pacman repository of your own (`just own-repo`, run by `just
  publish-release`); the update bar offers `sudo pacman -Syu` for any
  `[calzero]` section of `pacman.conf`, not only calzero's public one.
- calzero's own pacman repository, signed, next to the apt and dnf ones
  (`https://petronijus.github.io/calzero-packages/arch/`), so Arch and
  Omarchy get updates with `sudo pacman -Syu`; the update bar shows that
  command once `pacman.conf` lists the repository, and the README's way to
  add it otherwise (it pointed at an AUR package that does not exist yet).

### Fixed

- The event card's illustrations no longer pile up in memory: each is
  decoded and put in the GPU's memory while a card shows it and dropped
  when none does (it was kept until calzero quit, 4.7 MB of video memory
  each), and they are 760 px wide, twice the card's size, so they share
  texture pages (`tools/dev/event-art.sh`, originals in
  `assets/events/source/`).

## [0.17.0] - 2026-12-02

### Added

- Updates. An official build asks GitHub once a day for the newest release
  and offers it under the toolbar (`Ctrl+Shift+U`; `Alt+U` puts that release
  off; Settings › About › Updates turns the daily look off). The macOS app
  and the tar.gz in a folder you can write update themselves: the release's
  `SHA256SUMS` must carry a valid signature of calzero's update key naming
  that release (`SHA256SUMS.minisig`, minisign), the download must match
  it, and on macOS the app must be signed by calzero's Developer ID team
  and notarized, before anything is replaced; calzero restarts into it
  when you say so (`Ctrl+Shift+U` again), never in the middle of a change. A
  deb, rpm or Arch package is its package manager's: the bar shows and
  copies the command.
- calzero's own apt and dnf repositories
  (`https://petronijus.github.io/calzero-packages/`, signed), so Debian,
  Ubuntu and Fedora get updates with the system; the rpm packages are
  signed too. README, "Updates", says how to add them.

## [0.16.1] - 2026-12-02

### Added

- Packages for more systems on every release, x86_64 and aarch64: a deb
  (Debian 12+, Ubuntu 24.04+), an rpm (Fedora 37+), the Arch package and a
  tar.gz for any distribution with glibc 2.36 or newer, built in a Debian
  12 container (`just package-public`) and each installed and started in
  its distribution before it ships. For macOS a universal `.dmg` (Apple
  silicon and Intel, macOS 12+), signed with a Developer ID and notarized
  by Apple (`just package-macos`). `SHA256SUMS` lists every file
  (`just publish-release`).

## [0.16.0] - 2026-12-01

### Added

- Screenshots in the README (week, event card, month, command menu), made
  from fictional calendars: `just demo` fills a throwaway store
  (`examples/demo_store.rs`) and opens calzero on it with `CALZERO_DEMO=1`,
  which never hands its accounts to the poller, so nothing reaches Google,
  the keyring or the desktop.
- The description is formatted text, in the event card and in a new
  event's form: bold, italic, underline, strikethrough and links show as
  such and are edited as they look. `Ctrl+B`, `Ctrl+I`, `Ctrl+U` and
  `Ctrl+Shift+X` switch a mark for the selection or for what is typed next,
  `Ctrl+K` links the selection (or changes the link at the cursor),
  a click opens a link while the description is only read, `Ctrl`+click
  or `Alt+Enter` while it is edited, the pointer a hand over it (web and
  mail addresses only: an invitation's link to a file or a program is
  shown, not opened); a web address in the text is blue and underlined
  like a link; a toolbar under the field
  does the same with the mouse and names the link at the cursor. Google's
  HTML is read with its paragraphs, lists and marks
  (`src/view/description.rs`) and written back as HTML that reads as the
  same text and marks (numbered lines such as `8. 12.` keep their numbers);
  a plain description stays plain until it gets a mark, a description only
  looked at is never written, and after a write the field shows what
  Google got and follows what Google keeps, so it is never written again
  by itself. A letter composed with a dead key keeps the marks around it,
  and typing stays fast in long descriptions.
- Settings, General, "Links open in": the browser web links open in, of
  those installed (their desktop entries), or the system's default. A
  description's links, Join (the card, the meeting notification, the
  bar's `calzero --join`), the event in Google Calendar, a place, a Drive
  file and signing in all go there; mail goes to the mail app.

- Searching the settings: `/` or `Ctrl+F` in them opens a field that finds
  every section, row and calendar by its name, its value, what it is for
  or another name for it ("browser", "dark", "Teams", a calendar's name);
  `↑↓` choose, `Enter` goes there, `Esc` lets the search go. The command
  menu (`Ctrl+K`) lists each setting too, "Settings: Links open in", and
  opens the settings at it.

### Fixed

- Settings scroll to the row the keyboard chooses: a row below the fold
  (General's last ones) was chosen out of sight.
- An event description written in Google Calendar's own editor showed its
  HTML (`<p dir="ltr">…`) in the event card. The iCalendar export (`E X`)
  now gets its text too, and `E J` puts a call link into such a
  description as HTML, its markup kept.

## [0.15.0] - 2026-12-01

### Changed

- No OAuth client is in the source any more, calzero's own included. The
  official package (GitHub releases) carries calzero's client; a build
  from source names one of its own with `CALZERO_GOOGLE_CLIENT_ID` and
  `_SECRET` (`docs/development.md`, "Building your own calzero"). Without
  it, adding a Google account says which variables the build lacks, and
  the Arch package refuses to build.
- `just package-public` builds the official package from a release tag
  with only calzero's own client (`private/release-env.sh`), into
  `packaging/arch/public/`; `.gitleaks.toml` refuses a Google client
  secret in a commit.
- The README installs the prebuilt package from GitHub releases.

## [0.14.1] - 2026-11-30

### Changed

- calzero has its own icon (`assets/icon/calzero.svg`): a zero that is a
  dial, with the red dot of the now line. The package installs it into the
  hicolor theme (SVG and PNGs from 16 to 512 px), the desktop entry names
  it, and the About dialog shows it.

## [0.14.0] - 2026-11-30

### Changed

- Google account kinds: `Personal` and `Acme` (with a company domain compiled in)
  became `Google` (any account) and an optional `Workspace`, configured at
  build time. The accounts dialog offers "Workspace" only when a build names
  one. Each account now keeps the client it signed in with and its Workspace
  domain in the store (schema version 6), so it refreshes and signs in again
  with that client whatever the build's Workspace says; an account signed in
  before goes by its e-mail domain until its next sign-in. "Work accounts
  only" for automatic Meet follows the stored Workspace domain.
- Build variables renamed: `CALZERO_GOOGLE_PERSONAL_CLIENT_ID`/`_SECRET` ->
  `CALZERO_GOOGLE_CLIENT_ID`/`_SECRET`; `CALZERO_GOOGLE_ACME_CLIENT_ID`/`_SECRET`
  -> `CALZERO_GOOGLE_WORKSPACE_CLIENT_ID`/`_SECRET`. New:
  `CALZERO_GOOGLE_WORKSPACE_DOMAINS` and `CALZERO_GOOGLE_WORKSPACE_NAME`.
  `CALZERO_MAPY_API_KEY`, `CALZERO_MS_CLIENT_ID` and `CALZERO_MS_TENANT_ID`
  are unchanged.
- `tools/dev/with-oauth.sh` no longer reads a password manager: it takes the
  variables from the environment and from `$CALZERO_BUILD_ENV` or
  `private/build-env.sh`. `just sign-in-spike` takes `google|workspace`
  (was `acme|personal`).
- The repo is public: the research note on the replaced app moved out of
  `docs/research/`, and `docs/development.md` explains how to build with
  your own OAuth client.
- Google sign-in works in every build: calzero's own OAuth client
  (Google Cloud project `calzero-app`) is built in, so nobody needs a
  Google Cloud project of their own. `CALZERO_GOOGLE_CLIENT_ID`/`_SECRET`
  still name another client. A build environment script that returns
  non-zero now stops the build; the Arch package no longer requires the
  Google client variables, only complete pairs.
- Homepage and privacy policy: https://petronijus.github.io/calzero/.
- README rewritten as the project's shop window: what works, the essential
  keys, how it works, install for anyone, privacy. `tools/dev/readme-check.py`
  (in `just lint-docs` and the pre-commit hook) fails on a key the README
  names that the keymap lacks and on a "What works" row longer than one
  line; `just release` refuses notes with `### Added` while the README is
  unchanged since the last tag (`--readme-reviewed` overrides).
- Licensed under MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`); the
  Arch package says so and installs the MIT text.

## [0.13.3] - 2026-11-25

### Added

- An out of office that is set shows on top of the all-day lane (🌴), on the
  card of the time off it is for and in Settings → Out of office, each with
  Turn off.
- A palm by an account in the list says its out of office is set; the cross
  beside it (`Alt+Shift+O`) turns it off.
- It lists the user's own meetings with guests too, and where one is set
  already it only declines meetings.
- What the toolbar says could not be written is dismissed by `Esc` or a press.

### Fixed

- A change of one event of a series that Google had cut in two ("this and
  following") was refused as not found.
- Turning an out of office off twice in a row no longer escapes `Ctrl+Z`.

## [0.13.2] - 2026-11-25

### Added

- The out of office dialog has Cancel and Set buttons, and removes an out of
  office already on those days (`Alt+R`); so does the card of one. Meetings
  it declined stay declined.

## [0.13.1] - 2026-11-25

### Added

- The card and the right-click menu of an event named as time off have "Set
  out of office…", filled in for its days or hours.

### Fixed

- No line of the picture shows under its fade on an event's card.
- A flight named by an emoji or its number (`✈️ Praha → Londýn (EZY2662)`)
  has its picture; so have other titles that say it by an emoji.

## [0.13.0] - 2026-11-25

### Added

- Out of office (`Shift+O`, the command menu, Settings): the days
  away, a title and a message go to Google as an out of office of the chosen
  account. Google declines new invitations to those days (`Alt+N` turns that
  off); the invitations already there are listed and those left ticked are
  declined with the message, once Google has the out of office.
- Settings → Out of office: what it starts with (title, message, whether new
  invitations and those there are declined), and whether it is offered.
- An event named as time off (vacation, day off, dovolená, Urlaub, sick, …)
  offers an out of office for its days or hours under the toolbar: `Shift+O`
  opens it filled in, `Alt+H` hides the offer. Its days take hours too
  (`fri 13:00`).

## [0.12.1] - 2026-11-25

### Changed

- The ready-made notes of a decline are tiles with an emoji, to click; their
  shortcuts (`Alt+V` and the others) are gone.

## [0.12.0] - 2026-11-25

### Added

- Declining an event of a series offers ready-made notes: `Alt+V` vacation,
  `Alt+D` day off, `Alt+P` parallel meeting, `Alt+S` sick, `Alt+C` can't
  manage. They fill the note, which can be changed before `Enter`.

### Changed

- In the question an answer to a series asks, typing goes straight into the
  note. `Tab` or `↑`/`↓` switches between this event and all events
  (`Alt+T`, `Alt+A` pick one), where `T`, `A` and `N` did; `Esc` drops it.

## [0.11.0] - 2026-11-25

### Added

- The question an answer to a series asks (this event or all of them) has a
  field for a note: `N` goes to it, `Enter` answers with it, `Esc` goes back
  to the choices.

## [0.10.1] - 2026-11-24

### Changed

- The call a new event gets with its first guest is the default call of its
  calendar or account, no longer always Google Meet (which stays the one
  when that is Teams and no Microsoft account is connected). A call typed
  into the location or description is enough: none is added to it.

### Fixed

- `E J` on an event that has a call preselects nothing, so `E J Enter` no
  longer swaps the call by accident: an arrow chooses first.
- A choice of the call list made for a call that has changed meanwhile is
  refused, not applied to the new one.
- A quick add that could not be created is not lost: `Q`, then `Alt+L`
  brings its text back.

## [0.10.0] - 2026-11-24

### Added

- Conferencing: call links of your own (a name and an https address,
  Settings › Conferencing), a default call per account and per calendar,
  and `E J` opens a list of calls, the preferred one first (`E J Enter`),
  to add, swap or remove. Join, the meeting alert and the bar know the
  links too; the form of a new event offers them (`Alt+J`).
- The location and description fields of an open event show a call put in
  or taken out, so leaving the field no longer writes the old text back.
- The event panel docks and floats from the keyboard: `Ctrl+Shift+B`, or
  the command menu. A field being typed in keeps the keyboard.
- The next or previous period, an arrow, Today and a day picked slide the
  days in from their side, as a touchpad swipe does (a quarter second;
  off with Settings › Animations). The period changes at once, so the
  keyboard never waits for it.
- New colours: Google's calendar and event colours show as more refined
  counterparts of the same hue, and events are solid blocks with text in
  ink of their own hue. A selected one has a rim, a declined one a faint
  tint, one not answered yet a dashed outline.
- Working hours (Settings › General): the hours outside them are shaded in
  the grid, 9 to 18 from Monday to Friday by default; the times Meet with
  suggests keep to them.
- The card of an event of a known kind (a flight, a dinner, a concert, the
  dentist, a vacation, … 42 of them) opens with an illustration, told from
  Google's event type and from the title in English, Czech or German. Off
  with Settings › General › Illustrations.
- Faster: only the days and weeks in sight are built, a block is fewer
  elements, and the sidebar is kept from frame to frame while nothing in it
  changes. A frame takes about 40 % less CPU in the week, half in its pan
  and a third of it in the month's. The installed program is optimised as
  a whole (54 to 45 MB), and the local store gives back the room deleted
  events left (61 to 41 MB).
- The bar asks the running calzero on its socket (`next`) instead of
  starting `calzero --next` every half minute; without a running one it
  still does.
- The calendar list is quieter: faded names, a dot of the calendar's colour
  instead of a box. The dot opens the colours (it hid the calendar before;
  the eye does), and three dots (or a right click, `O`) open a menu with
  everything a calendar can have done to it, its settings included (`S`).
- Calendars are dragged into another order within their account (`Alt+↑`/
  `Alt+↓` still move them); rows make room as they go, and a calendar's
  colours unfold and fold.
- The event card's Join is a button as the others, no longer bright blue.
- The all-day lane's "+N" takes a click on its whole width (beside the few
  pixels of its text the click made a new event), and "less" in the gutter
  closes what it opened. The mouse resting on "+N" opens the lane over the
  hours for as long as it stays there.
- The mouse wheel scrolls smoothly everywhere (the hours, lists, dialogs),
  and so do `↑`/`↓` over the hours; a notch sideways slides the week in as
  the keys do, a notch over the month the month, and no longer moves the
  hours a little too. Off with Settings › Animations.
- A new event opens as a whole form: typed times and days, repeat, guests
  with suggestions, Google Meet or Microsoft Teams, location with address
  suggestions, description, Google Drive files, calendar, colour, busy,
  visibility and reminders. `C`, a
  title and `Enter` still make one at once; `Tab` goes through the fields,
  `Ctrl+Enter` creates from any of them, and dropping the question about
  invitations brings the form back as it was.
  `Alt+L` brings back the last one dropped, or not taken by Google. A
  Teams meeting is made once the event is really created; when Microsoft
  makes none, no event is.
- The floating event card has the keyboard until it closes, a click on an
  event included. Its keys are plain letters there (`Y`, `N`, `M` answer,
  `T` title, `L` location, `I` e-mails the guests, …; the `E` chords stay),
  shown on the card and on its Yes, No and Maybe; `Delete`, `Ctrl+D`,
  `Ctrl+Z`, copying and `Alt`+arrows act on its event.
- `J` and `K` no longer change the period: `←`/`→` do, and
  `Shift+←`/`Shift+→` go a whole block where the arrows go a day (2 to 9
  days). In lists `J`/`K` still step.
- The bar says how long it is until the next meeting ("in 12 min · Sync")
  instead of its time, before the title, which the bar may cut.
- Settings › Notifications › Next meeting in the bar: the bar names the
  next meeting only when it starts within 30 minutes to 8 hours (2 hours
  by default) or always; tomorrow morning's meeting no longer sits there
  all night. The bar's panel lists the meetings ahead either way.

- An event's location opens in Google Maps: `E G`, the command menu, or
  the button beside the address in the event card; a video call or a web
  address in the location opens as itself.
- Address suggestions while a location is typed, from Mapy.com: `↑`/`↓`
  choose, `Enter` or a click puts the place in and saves it, `Esc` closes
  the list. Only the typed text is sent; the build needs a
  Mapy.com key (`CALZERO_MAPY_API_KEY`), without it nothing is suggested.
- Settings is a window of sections (General, Calendars, Notifications,
  Conferencing, Accounts, Shortcuts, About): `Tab` or `1`–`7` between
  them, `G S`, `G C`, `G N`, `G M` and the command menu straight to one.
- Microsoft Teams meetings: connect a Microsoft 365 account in Settings ›
  Conferencing, set the default call to Teams, and `E J` creates a Teams
  meeting (Microsoft Graph) and puts its join link in the event — Join and
  the location button then open it. Google Meet stays the other choice.
  The Microsoft refresh token lives only in the keyring; the build needs
  the Entra app's ids (`CALZERO_MS_CLIENT_ID`, `CALZERO_MS_TENANT_ID`).
- Settings › Calendars: every account's calendars, each with whether it
  shows, its colour, the default calendar and its **default reminders**,
  typed as an event's (`10m, 1h email`, `none`) and saved at Google.
- Settings › Notifications: event reminders on or off, the upcoming-meeting
  alert (off, at the start, 1–10 minutes before), its chime, the snooze
  length, and notifications of new invitations with Yes / No / Maybe.

### Changed

- A click beside any dialog closes it: Settings, About, Accounts, Time zones
  and its search, the inbox, a new event (`Alt+L` brings it back), go to
  date, and a question (dropped, nothing is sent). A sign-in waiting for
  the browser is not cancelled by one.
- One scale for the looks: five text sizes, two corner radii (and round),
  one size of icon button, round colour dots everywhere, the same title on
  every dialog and side panel, one red for today and for now.
- The event card, dialogs, menus, the command menu, search and quick add
  stand off the calendar: a surface a step lighter than the days, a rim
  and a shadow that shows on the dark theme. They used to be the very
  colour of the grid (GPUI has no backdrop blur, so elevation does it).

### Fixed

- The lines between the days in the day headers and the all-day lane met
  the hours' lines one or two pixels off; all three rows now cut their
  columns at the same whole pixels.
- The mini month left an empty strip at the sidebar's right edge; its
  week now spans the sidebar.
- A click into a field of the event card (or of a dialog) did not let
  you type there: the card took the keyboard back from the field.
- A location, description or reminders change saved with `Enter` went to
  Google twice (again when the field lost focus), and once more on every
  later visit to the field: the event card now knows what it sent, and
  reads the event again when Google answers.

## [0.9.0] - 2026-11-20

The first numbered release: calzero does the daily work of the app it
replaces, for a personal Google account and a Google Workspace account.

### Added

- Week, day (1–9 days), month and agenda views drawn from a local SQLite
  store; time zone columns, travel (`Z`), hidden weekends, declined events
  shown or left out, zoom of the hours.
- Sync that only reads: each account's calendars, incremental with sync
  tokens and a full resync on 410, polled on a schedule that follows focus
  and backs off, and at once when the network or the machine wakes.
- Recurring series expanded locally (RRULE, RDATE, EXDATE on the wall
  clock), with their exceptions.
- Creating events by key, click, drag, quick add in plain language, and
  the all-day lane; selecting, dragging, stretching, copying, pasting,
  duplicating, deleting and undoing, from the keyboard and the mouse.
- The event card (floating or docked): every field, guests with their
  photos and answers, RSVP with a note, Google Meet, reminders, colour,
  busy and visibility; changes to a series ask which events they touch.
- Writes to Google with `If-Match` etags and an explicit `sendUpdates`:
  a conflict is shown, never retried blindly; guests are e-mailed only
  when the user says so.
- People: guest suggestions from contacts and the Workspace directory,
  free/busy overlay, suggested times, Meet with, teammates, pinning
  another person's calendar to the list.
- Command menu (`Ctrl+K`), shortcuts overlay (`?`), event search, the
  invitation inbox, iCalendar export (`E X`), settings (`Ctrl+,`).
- Accounts dialog (`A`): sign in with PKCE and a loopback redirect, sign
  in again, sign out with or without revoking; refresh tokens only in the
  Secret Service keyring (the login Keychain on macOS).
- Desktop: single instance, `calzero --next` for the bar and the Omarchy
  bar widget, `--join`, `--answer`, notifications, an Arch package.
- Dialogs, menus, panels and the sidebar fade and slide in and out
  (Settings › Animations turns it off); the keyboard never waits for them.
- About (`Ctrl+Shift+I`, or the command menu) and `calzero --version`:
  the version and the commit and date it was built from.
- Releases: semantic versions, this changelog, `just release`, package
  versions from the release tag.

### Fixed

- `Esc` closes the event card a click opened (the keyboard stays in the
  grid after a click); the next `Esc` lets go of the selection.
- A package built without the OAuth clients (the secret store locked) is refused
  instead of installing over a working one.

