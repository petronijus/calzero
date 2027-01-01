<div align="center">

<img src="assets/icon/calzero.svg" width="96" height="96" alt="">

# calzero

### A native, keyboard-first Google Calendar client for the Linux desktop.

[![release](https://img.shields.io/github/v/tag/petronijus/calzero?sort=semver&label=release&color=8957e5)](CHANGELOG.md)
[![Rust](https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org)
[![GPUI](https://img.shields.io/badge/UI-GPUI%20·%20GPU--rendered-1f6feb)](https://www.gpui.rs)
[![platform](https://img.shields.io/badge/Linux-Wayland%20·%20Omarchy%20·%20Hyprland-008b8b?logo=linux&logoColor=white)](#-install)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#-license)

Dense week and day views that show as much as fits, events created and
edited from the keyboard in seconds, guests and their availability, for
several Google accounts at once. It stays open all day in **about a quarter
of the memory** of the Electron calendar it replaces.

[**Install**](#-install) · [**Why**](#-why-calzero) · [**Features**](#-features) · [**Keys**](#️-keys) · [**Changelog**](CHANGELOG.md) · [**Privacy**](https://petronijus.github.io/calzero/privacy.html)

<img src="docs/screenshots/week.png" alt="calzero's week view: a design studio's week with overlapping meetings, a daily stand-up, all-day events and the red now line">

</div>

---

## ✨ Why calzero

Calendar apps on the Linux desktop are web pages in a box: a gigabyte of
memory to show a week, and a mouse for every edit. calzero is the other way
round.

- ⚡ **Native and light.** Rust on [GPUI](https://www.gpui.rs), the
  GPU-rendered framework behind the Zed editor. Every view renders from a
  local copy of your calendars, so the window never waits on the network.
- ⌨️ **Every action has a key.** Create an event in one line with `Q`, change
  any field with an `E` chord, find everything else by name with `Ctrl+K`.
- 🛡 **It never surprises you.** Nothing is written to Google without an
  action of yours, guests get no e-mail you did not confirm, and a change
  made elsewhere in the meantime is shown, never overwritten.
- 👥 **All your accounts in one week.** Personal and Workspace accounts side
  by side, with your guests' availability and suggested times to meet.
- 🔐 **Yours alone.** No server and no analytics: calendars in a local
  database only you can read, sign-in tokens in the system keyring.
- 🐧 **At home on the desktop.** Wayland, desktop notifications you can
  answer, the next meeting in the Omarchy bar.

> Press `Q`, type `Lunch with Alex tomorrow 12`, press `Enter`. It is in
> Google Calendar before you could have found the mouse.

| The event card | The month | The command menu |
|:---:|:---:|:---:|
| [<img src="docs/screenshots/card.png" alt="An event card: times, zone, guests and their answers, Google Meet, description and place, every field with its key">](docs/screenshots/card.png) | [<img src="docs/screenshots/month.png" alt="The month view with timed events and all-day bars">](docs/screenshots/month.png) | [<img src="docs/screenshots/commands.png" alt="The command menu (Ctrl+K) listing actions with their keys">](docs/screenshots/commands.png) |

<sub>Fictional calendars from `just demo`; no real data.</sub>

---

## 🎯 Features

One line per area. The full story (decisions, measurements, live runs) is
in [`CHANGELOG.md`](CHANGELOG.md) and [`docs/PLAN.md`](docs/PLAN.md).

| Area | What you get |
|---|---|
| 🗓 **Views** | day, 2–9 days, week, month and an agenda list; hours zoomed by a pinch or Ctrl + wheel up to the whole day; hidden weekends and declined events |
| 👥 **Accounts** | several Google accounts side by side, personal and Workspace, added and removed in the app (`A`) |
| 🔄 **Sync** | incremental per calendar (`syncToken`), again at once on wake and when the network returns |
| ✍️ **Create and edit** | click, drag or `C`; every field from the keyboard (`E` chords), days from a calendar, an emoji for the title; drag to move and resize with snapping |
| 📝 **Descriptions** | as in Google: bold, italic, underline, links and lists, edited as they look (`Ctrl+B`, `Ctrl+I`, `Ctrl+U`); a click opens a link in the browser you choose |
| 🔁 **Recurring events** | expanded locally from `RRULE`, `RDATE` and `EXDATE`; an edit asks: this, this and following, or all |
| 🛡 **Safe writes** | optimistic with visible rollback; each change carries the event's `etag`, a conflict is shown, never overwritten |
| ✉️ **No surprise e-mail** | guests are notified only when you confirm it in that action |
| 🙋 **Guests** | suggestions from people you met, contacts and the Workspace directory; optional or required; RSVP with a note |
| 🔍 **Availability** | guests' free/busy over the grid (`E F`); Meet with (`F`): their calendars side by side and suggested times |
| 🌍 **Time zones** | up to four zone columns, travel to a zone (`Z`), a prompt when the system's zone changes |
| 📹 **Video calls** | Google Meet or your own link, Microsoft Teams with an app of your own; join with `Ctrl+J` |
| 🏝 **Out of office** | Google's own out-of-office events, declining the invitations they cover (`Shift+O`) |
| 🧭 **Command menu and search** | every action and setting by name with its key (`Ctrl+K`); event search (`/`); one-line quick add (`Q`) |
| 📥 **Invitations** | an inbox of pending invitations (`I`) and desktop notifications with Yes, No and Maybe |
| 🔔 **Reminders** | desktop notifications with snooze; a meeting alert with Join a minute before |
| 🧩 **Omarchy bar** | the next meeting in the bar with join and RSVP (`calzero --next`) |
| 📤 **Export** | selected events as an iCalendar file (`E X`); any event opens in Google Calendar (`O`) |
| 🔑 **Your own clients** | for a Workspace that blocks calzero, Teams meetings or address suggestions: kept in the keyring (`calzero --import-clients`) |
| ⬆️ **Updates** | the macOS app and the tar.gz install a newer release by themselves (signature checked), for the next start; or offer it first (Settings), as the packages do |
| ⚙️ **Settings** | region, week start, clock, date format, theme, the browser links open in, notifications, each calendar's defaults, conferencing (`Ctrl+,`); `/` searches them |

**On the way:** push updates (new meetings within seconds instead of at the
next poll, through a small relay).

---

## ⌨️ Keys

The essentials. `?` in the app lists every key, `Ctrl+K` finds every
action by name, and the full keymap is `key_bindings` in
[`src/ui/mod.rs`](src/ui/mod.rs).

| Key | Does |
|---|---|
| `D` `W` `M` · `2`–`9` | day, week, month · that many days |
| `T` · `Shift+←` `Shift+→` · `.` | today · previous, next period · go to a date |
| `Ctrl+Shift+.` `Ctrl+Shift+,` · `Ctrl+Shift+0` · `Ctrl+Shift+9` | taller, shorter hours · the usual height · the whole day |
| `C` · `Q` | create an event · quick add in one line |
| `N` `B` · `Enter` | next, previous event · open it |
| `E T` `E U` `E S` `E D` `E R` | edit the title, its emoji, start, day, repeat (and more `E` chords) |
| `E P` · `F` | edit guests · Meet with: find a time with people |
| `E Y` `E N` `E M` | answer yes, no, maybe (`Shift` adds a note) |
| `Ctrl+J` · `E J` | join the call · add, swap or remove a call |
| `Ctrl+C` `Ctrl+X` `Ctrl+V` `Ctrl+D` | copy, cut, paste, duplicate events |
| `Delete` · `Ctrl+Z` | delete · undo (the remote delete waits for the undo window) |
| `Ctrl+K` · `/` · `?` | command menu · search · every shortcut |
| `L` · `I` · `A` · `Ctrl+,` | agenda · invitations · accounts · settings |
| `Ctrl+Shift+U` · `Alt+U` | update calzero (or look for one) · not now |

---

## 🧠 How it works

```mermaid
flowchart LR
    G([☁️ Google<br/>Calendar and People API]) -->|incremental sync<br/>syncToken| P[poller<br/>per account]
    P --> S[(🗄 SQLite store<br/>on your disk)]
    S --> V[🖼 views<br/>GPUI, GPU-rendered]
    V -->|keys| E[edit]
    E -->|optimistic| S
    E -->|If-Match etag<br/>explicit sendUpdates| G
    K[(🔐 Secret Service<br/>keyring)] -.->|refresh token| P

    style V fill:#1f6feb,stroke:#1f6feb,color:#fff
    style S fill:#8957e5,stroke:#8957e5,color:#fff
```

- **The window never waits.** Views read the local store; network, disk
  and keyring work run off the UI thread.
- **Sync only reads.** Every write traces back to one action of yours,
  carries the event's `etag`, and says explicitly whether guests are told.
- **Time is exact.** Timed events are UTC instants plus an IANA zone,
  all-day events civil dates with an exclusive end, and series expand on
  the wall clock, so a weekly 9:00 stays at 9:00 across a DST change.

---

## 🚀 Install

Download the package for your system from the
[latest release](https://github.com/petronijus/calzero/releases/latest)
(x86_64 and aarch64; `SHA256SUMS` has their checksums). Google sign-in
works out of the box, with no Google Cloud project of your own.

| System | Package | Install |
|---|---|---|
| Arch / Omarchy | `.pkg.tar.zst` | `sudo pacman -U calzero-*.pkg.tar.zst` |
| Debian 12+ / Ubuntu 24.04+ | `.deb` | `sudo apt install ./calzero_*.deb` |
| Fedora 37+ | `.rpm` | `sudo dnf install ./calzero-*.rpm` |
| Other Linux (glibc 2.36+) | `.tar.gz` | unpack, copy its `usr/` to `~/.local` |
| macOS 12+ | `.dmg` (universal) | open it, drag calzero to Applications |

Start calzero, press `A`, choose **Google account** and sign in in the
browser. Until Google has verified the app, its consent page warns that it
is unverified: **Advanced › Go to calzero**.

### Updates

calzero looks for a newer release once a day (`Ctrl+Shift+U` looks now).
How it arrives depends on the package:

- **macOS app, tar.gz in `~/.local`**: by itself. calzero downloads it,
  checks its signature and checksum and puts it in place while you go on
  working; it runs from the next start, or at once with `Ctrl+Shift+U`.
  Settings › About › Install updates has it offered under the toolbar first.
- **Debian / Ubuntu**: calzero's apt repository, added once; then it
  updates with the system:

  ```sh
  curl -fsSL https://petronijus.github.io/calzero-packages/calzero.gpg \
    | sudo tee /usr/share/keyrings/calzero.gpg >/dev/null
  echo "deb [signed-by=/usr/share/keyrings/calzero.gpg] https://petronijus.github.io/calzero-packages/apt stable main" \
    | sudo tee /etc/apt/sources.list.d/calzero.list
  sudo apt update && sudo apt install calzero
  ```

- **Fedora**: calzero's dnf repository, added once:

  ```sh
  sudo curl -fsSLo /etc/yum.repos.d/calzero.repo \
    https://petronijus.github.io/calzero-packages/calzero.repo
  sudo dnf install calzero
  ```

- **Arch / Omarchy**: calzero's pacman repository, added once; then
  `sudo pacman -Syu` updates it with the system:

  ```sh
  curl -fsSLo /tmp/calzero.asc https://petronijus.github.io/calzero-packages/calzero.asc
  sudo pacman-key --add /tmp/calzero.asc
  sudo pacman-key --lsign-key 164E227E18104D1D4DAC4F9693E42D03170D871E
  printf '\n[calzero]\nSigLevel = Required\nServer = https://petronijus.github.io/calzero-packages/arch/$arch\n' \
    | sudo tee -a /etc/pacman.conf
  sudo pacman -Sy calzero
  ```

**From source** (any distribution): a build from source signs in with a
Google OAuth client of your own, a free Desktop client in your Google Cloud
project, handed to it once:
[Clients of your own](docs/development.md#clients-of-your-own).
On Arch:

```sh
sudo pacman -S rust just lefthook gitleaks uv \
  vulkan-icd-loader wayland libxkbcommon libxkbcommon-x11 fontconfig freetype2 openssl
git clone https://github.com/petronijus/calzero && cd calzero
just setup && just package && just install
calzero --import-clients clients.txt
```

Elsewhere, the same libraries under their names, then `just build`
(`target/release/calzero`).

---

## 🔐 Privacy

calzero has no server. It talks to Google directly from your computer,
keeps your calendars in a local database only your user can read, and the
sign-in tokens in the system keyring. No analytics, no tracking. Access to
contacts and the directory is optional on Google's consent screen.
[Privacy policy](https://petronijus.github.io/calzero/privacy.html).

---

## 🛠 Development

```sh
just setup     # toolchain check, git hooks, dependencies
just check     # formatting, clippy, docs check, unit tests
just ci        # the full gate: check plus an optimised build
just run       # run the app
```

`just` alone lists every recipe. There is no hosted CI: `just ci` is the
CI. The pre-push hook asks for a docs review of the pushed code
(`just docs-review`, [hooks](docs/development.md#git-hooks-lefthook)) and
runs the fast lane.

| Doc | For |
|---|---|
| [`docs/development.md`](docs/development.md) | toolchain, setup per OS, building your own, checks, releases, troubleshooting |
| [`docs/PLAN.md`](docs/PLAN.md) | phases, status, decisions |
| [`CHANGELOG.md`](CHANGELOG.md) | what changed in each release |
| [`AGENTS.md`](AGENTS.md) | the hard rules and the layout, for coding agents and people alike |

The running version: `calzero --version`, or About (`Ctrl+Shift+I`).

**Stack:** Rust 2024 · GPUI and gpui-component · SQLite · Google Calendar
API v3 and People API · oo7 (Secret Service; the Keychain on macOS) · just ·
lefthook · gitleaks.

---

## 📄 License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. Unless you explicitly state
otherwise, any contribution intentionally submitted for inclusion in
calzero by you, as defined in the Apache-2.0 license, shall be dual
licensed as above, without any additional terms or conditions.

calzero is not affiliated with Google. Google Calendar is a trademark of
Google LLC.
