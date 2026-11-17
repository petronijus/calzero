import QtQuick
import Quickshell
import Quickshell.Io

// The widget's data: `chronos --next`, which reads chronos's local store
// (no running chronos needed), asked again on a timer: every 10 s while
// the panel is open, every 30 s behind the bar text. The actions go to
// chronos itself: `--join` opens the call, `--answer` answers through the
// running chronos (nobody is e-mailed), a plain `chronos` brings its
// window forward.
Item {
  id: root

  property bool fast: false
  readonly property int interval: fast ? 10000 : 30000

  // null until the first answer, and again when chronos cannot answer.
  property var next: null
  property string lastError: ""

  function refresh() {
    if (poller.running) return
    poller.running = true
  }

  function accept(exitCode) {
    var out = String(nextOut.text || "").trim()
    if (exitCode === 0 && out !== "") {
      try {
        var parsed = JSON.parse(out)
        // Bounded: the bar shows a line, the panel at most a dozen rows.
        if (parsed && Array.isArray(parsed.meetings)) parsed.meetings = parsed.meetings.slice(0, 12)
        if (parsed && typeof parsed.text === "string") parsed.text = parsed.text.slice(0, 120)
        if (parsed && typeof parsed.tooltip === "string") parsed.tooltip = parsed.tooltip.slice(0, 1000)
        root.next = parsed
        root.lastError = ""
        return
      } catch (e) {
        root.lastError = "Unreadable answer from chronos"
      }
    } else {
      root.lastError = exitCode === 127 ? "chronos is not installed"
        : (String(nextErr.text || "").trim().split("\n").pop().slice(0, 200) || ("chronos --next failed (" + exitCode + ")"))
    }
    root.next = null
  }

  function openApp() { Quickshell.execDetached(["chronos"]) }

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
    answerer.command = ["chronos", "--answer", a[0], a[1], a[2]].concat(a[3] ? ["--all"] : [])
    answerer.running = true
  }

  onFastChanged: if (fast) refresh()

  Process {
    id: poller
    command: ["chronos", "--next"]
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
