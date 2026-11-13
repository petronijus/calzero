---
paths:
  - "src/**"
  - "tests/**"
---
# App code (src/, tests/)

- The library (`src/lib.rs` and its modules) holds every piece of logic that
  can run without a window: layout, time arithmetic, parsing, sync
  decisions. GPUI views only map state to elements and input to actions, so
  logic stays testable without a display.
- Never block the UI thread: network (Google API), disk (the local store)
  and the keyring run on background executors; views read the store.
- Times: UTC instants plus an IANA zone for timed events (no `timeZone` on
  the event → the calendar's zone), civil dates with an exclusive end for
  all-day events. No naive local wall-clock arithmetic.
- Every user-facing action is a named action with a key binding (and a
  command-menu entry once the menu exists); check the keymap for
  collisions when adding one.
- Every write to Google sets `sendUpdates` explicitly (`none` unless the
  user confirmed notifying guests), RSVPs and `events.move` included.
  Updates, patches, moves and deletes send `If-Match: <etag>`; a 412 is a
  conflict for the user, never a blind retry.
- `clippy -D warnings` is the bar (`just lint`); no `unwrap()` on data that
  comes from the network or disk.
