import QtQuick
import Quickshell
import Quickshell.Io

// The widget's data, asked again on a timer: every 10 s while the panel is
// open, every 30 s behind the bar text. The running calzero answers on its
// socket, so the bar starts no process; when none answers, `calzero --next`
// reads calzero's local store instead. The actions go to
// calzero itself: `--join` opens the call, `--answer` answers through the
// running calzero (nobody is e-mailed), a plain `calzero` brings its
// window forward.
Item {
  id: root

  property bool fast: false
  readonly property int interval: fast ? 10000 : 30000

  // null until the first answer, and again when calzero cannot answer.
  property var next: null
  property string lastError: ""

  // A question to the running calzero that has no answer yet.
  property bool asking: false

  function refresh() {
    if (asking || poller.running) return
    if (app.path === "") { poller.running = true; return }
    asking = true
    app.connected = true
    patience.restart()
  }

  // Its answer: one line of JSON. Anything else (`error: …`, as an older
  // calzero answers) leaves it to the store.
  function answered(line) {
    if (!asking) return
    asking = false
    patience.stop()
    app.connected = false
    if (!take(String(line))) poller.running = true
  }

  function unanswered() {
    if (!asking) return
    asking = false
    patience.stop()
    app.connected = false
    poller.running = true
  }

  // A meetings list, from either; whether it reads as one.
  function take(out) {
    var parsed
    try { parsed = JSON.parse(out) } catch (e) { return false }
    if (!parsed || !Array.isArray(parsed.meetings)) return false
    // Bounded: the bar shows a line, the panel at most a dozen rows.
    parsed.meetings = parsed.meetings.slice(0, 12)
    if (typeof parsed.text === "string") parsed.text = parsed.text.slice(0, 120)
    if (typeof parsed.tooltip === "string") parsed.tooltip = parsed.tooltip.slice(0, 1000)
    root.next = parsed
    root.lastError = ""
    return true
  }

  function accept(exitCode) {
    var out = String(nextOut.text || "").trim()
    if (exitCode === 0 && out !== "") {
      if (take(out)) return
      root.lastError = "Unreadable answer from calzero"
    } else {
      root.lastError = exitCode === 127 ? "calzero is not installed"
        : (String(nextErr.text || "").trim().split("\n").pop().slice(0, 200) || ("calzero --next failed (" + exitCode + ")"))
    }
    root.next = null
  }

  function openApp() { Quickshell.execDetached(["calzero"]) }

  function join(url) {
    // Only web links: the URL comes from an event anyone can send.
    if (url && /^https:\/\//.test(String(url))) Quickshell.execDetached(["xdg-open", String(url)])
  }

  // Answers wait their turn: a quick "y" then "n" sends both, in order.
  property var answers: []

  // all: every event of the series (Google Calendar's "All events"),
  // else this event alone.
  function answer(cal, id, reply, all) {
    if (["yes", "no", "maybe"].indexOf(reply) < 0) return
    if (!/^[0-9]+$/.test(String(cal)) || !/^[A-Za-z0-9_]{1,1024}$/.test(String(id))) return
    root.answers = root.answers.concat([[String(cal), String(id), reply, all === true]])
    sendNext()
  }

  function sendNext() {
    if (answerer.running || root.answers.length === 0) return
    var a = root.answers[0]
    root.answers = root.answers.slice(1)
    answerer.command = ["calzero", "--answer", a[0], a[1], a[2]].concat(a[3] ? ["--all"] : [])
    answerer.running = true
  }

  onFastChanged: if (fast) refresh()

  Socket {
    id: app
    path: {
      var dir = Quickshell.env("XDG_RUNTIME_DIR")
      return dir ? dir + "/calzero.sock" : ""
    }
    parser: SplitParser { onRead: function(line) { root.answered(line) } }
    onConnectedChanged: {
      if (connected) { write("next\n"); flush() }
      else root.unanswered()
    }
    onError: root.unanswered()
  }

  Timer {
    id: patience
    interval: 3000
    onTriggered: root.unanswered()
  }

  Process {
    id: poller
    command: ["calzero", "--next"]
    stdout: StdioCollector { id: nextOut }
    stderr: StdioCollector { id: nextErr }
    onExited: function(exitCode) { root.accept(exitCode) }
  }

  Process {
    id: answerer
    stderr: StdioCollector { id: answerErr }
    onExited: function(exitCode) {
      root.lastError = exitCode === 0 ? "" : (String(answerErr.text || "").trim().slice(0, 200) || "The answer was not sent")
      root.refresh()
      root.sendNext()
    }
  }

  Timer {
    interval: root.interval
    running: true
    repeat: true
    triggeredOnStart: true
    onTriggered: root.refresh()
  }
}
