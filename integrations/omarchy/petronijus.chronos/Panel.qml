import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Quickshell
import qs.Commons
import qs.Ui

// chronos in the Omarchy bar: the meeting on now, or the next one, as a
// line of text ("10:00 Sync · in 12 min"); urgent when it starts within a
// quarter of an hour. The panel lists the coming meetings with their call
// and, for an invitation not answered yet, Yes/No/Maybe.
//
// Bar text: left = panel, right = chronos's window, middle = join the call
// of the meeting on now or next.
// Panel keys: j/k move, Enter = join the row's call (else open chronos),
// y/n/m answer the row's invitation (this event), Shift+Y/N/M answer every
// event of its series, o = open chronos, Esc closes.
Panel {
  id: root
  moduleName: "petronijus.chronos"
  ipcTarget: "petronijus.chronos"
  manageIpc: false

  readonly property color foreground: bar ? bar.foreground : Color.foreground
  readonly property color urgent: bar ? bar.urgent : Color.urgent
  readonly property color accent: Color.accent
  readonly property color dim: Qt.darker(foreground, 1.55)
  readonly property string fontFamily: bar ? bar.fontFamily : Style.font.family

  readonly property string glyphCalendar: String.fromCodePoint(0xF00ED)
  readonly property string glyphVideo: String.fromCodePoint(0xF0567)

  readonly property var next: calendar.next
  readonly property var meetings: next && Array.isArray(next.meetings) ? next.meetings : []
  readonly property string line: next && next.text ? String(next.text) : ""

  property int cursorIndex: 0
  property bool cursorActive: false

  function moveCursor(dy) {
    if (!cursorActive) { cursorActive = true; return }
    cursorIndex = Math.max(0, Math.min(meetings.length - 1, cursorIndex + dy))
  }

  function activateCursor() {
    var m = cursorActive ? meetings[cursorIndex] : null
    if (m && m.join) { calendar.join(m.join); root.close() }
    else { calendar.openApp(); root.close() }
  }

  function answerCursor(reply, all) {
    var m = cursorActive ? meetings[cursorIndex] : null
    if (!m || !m.unanswered) return
    if (all && !m.repeats) return
    calendar.answer(m.cal, m.id, reply, all)
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  onOpenedChanged: if (opened) {
    cursorActive = false
    cursorIndex = 0
    Qt.callLater(function() { keyCatcher.forceActiveFocus() })
  }
  onMeetingsChanged: if (cursorIndex >= meetings.length) cursorIndex = Math.max(0, meetings.length - 1)

  TextMetrics {
    id: lineMetrics
    font.family: root.fontFamily
    font.pixelSize: Style.bar.iconFont
    text: root.line
    // A long title is cut, not the bar: the tooltip and the panel have it whole.
    elide: Text.ElideRight
    elideWidth: Style.space(280)
  }

  Service {
    id: calendar
    fast: root.opened
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    // The glyph is the icon; the meeting is the label beside it (a bar
    // icon button draws one glyph in `text` and widens only as told).
    text: root.glyphCalendar
    labelText: vertical ? "" : lineMetrics.elidedText
    slotSize: labelText === "" ? Style.bar.iconSlot
      : Style.bar.iconSlot + Math.ceil(Math.min(lineMetrics.advanceWidth, lineMetrics.elideWidth)) + Style.space(8)
    foreground: root.next && root.next.class === "soon" ? root.urgent
      : root.next && root.next.class === "now" ? root.accent
      : root.barForeground
    tooltipText: calendar.lastError !== "" ? "chronos — " + calendar.lastError
      : (root.next && root.next.tooltip ? String(root.next.tooltip) : "No meeting ahead")
    onPressed: function(buttonCode) {
      if (buttonCode === Qt.RightButton) calendar.openApp()
      else if (buttonCode === Qt.MiddleButton) calendar.join(root.next ? root.next.join : "")
      else root.toggle()
    }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    focusTarget: keyCatcher
    contentWidth: panel.fittedContentWidth(Style.space(420))
    contentHeight: panel.fittedContentHeight(column.implicitHeight, Style.space(560))

    PanelKeyCatcher {
      id: keyCatcher
      anchors.fill: parent
      onMoveRequested: function(dx, dy) { if (dy !== 0) root.moveCursor(dy) }
      onActivateRequested: root.activateCursor()
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }
      onTextKey: function(t) {
        var raw = String(t)
        var k = raw.toLowerCase()
        var all = raw !== k
        if (k === "y") root.answerCursor("yes", all)
        else if (k === "n") root.answerCursor("no", all)
        else if (k === "m") root.answerCursor("maybe", all)
        else if (k === "o") { calendar.openApp(); root.close() }
      }

      Flickable {
        id: flick
        anchors.fill: parent
        contentWidth: width
        contentHeight: column.implicitHeight
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        flickableDirection: Flickable.VerticalFlick
        interactive: contentHeight > height
        ScrollBar.vertical: ScrollBar { policy: ScrollBar.AsNeeded }

        Column {
          id: column
          width: flick.width
          spacing: Style.space(10)

          PanelHero {
            width: parent.width
            title: "chronos"
            meta: root.meetings.length === 0 ? "No meeting ahead" : root.line
            foreground: root.foreground
            fontFamily: root.fontFamily
            iconComponent: Component {
              Text {
                textFormat: Text.PlainText
                text: root.glyphCalendar
                color: root.foreground
                font.family: root.fontFamily
                font.pixelSize: Style.font.display
              }
            }
          }

          Text {
            textFormat: Text.PlainText
            visible: calendar.lastError !== ""
            width: parent.width
            text: calendar.lastError
            color: root.urgent
            font.family: root.fontFamily
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.WordWrap
          }

          Repeater {
            model: root.meetings
            MeetingRow {
              required property var modelData
              required property int index
              width: column.width
              meeting: modelData
              rowIndex: index
            }
          }

          Text {
            textFormat: Text.PlainText
            width: parent.width
            text: "Enter joins · y/n/m answers · Shift: all events · o opens chronos"
            color: root.dim
            font.family: root.fontFamily
            font.pixelSize: Style.font.caption
          }
        }
      }
    }
  }

  // A meeting: its time and title, its calendar, its call, and the
  // answers when it is an invitation not answered yet.
  component MeetingRow: CursorSurface {
    id: row
    property var meeting: null
    property int rowIndex: 0

    hasCursor: root.cursorActive && root.cursorIndex === rowIndex
    foreground: root.foreground
    implicitHeight: body.implicitHeight + Style.space(14)

    MouseArea {
      anchors.fill: parent
      hoverEnabled: true
      cursorShape: Qt.PointingHandCursor
      onEntered: { root.cursorActive = true; root.cursorIndex = row.rowIndex }
      onClicked: root.activateCursor()
    }

    ColumnLayout {
      id: body
      anchors.left: parent.left
      anchors.right: parent.right
      anchors.verticalCenter: parent.verticalCenter
      anchors.leftMargin: Style.space(10)
      anchors.rightMargin: Style.space(10)
      spacing: Style.space(2)

      RowLayout {
        Layout.fillWidth: true
        spacing: Style.space(8)

        Text {
          textFormat: Text.PlainText
          text: row.meeting ? row.meeting.when : ""
          color: root.dim
          font.family: root.fontFamily
          font.pixelSize: Style.font.bodySmall
        }

        Text {
          textFormat: Text.PlainText
          Layout.fillWidth: true
          text: row.meeting ? row.meeting.title : ""
          color: root.foreground
          font.family: root.fontFamily
          font.pixelSize: Style.font.body
          font.bold: true
          elide: Text.ElideRight
        }

        Text {
          textFormat: Text.PlainText
          visible: !!(row.meeting && row.meeting.join)
          text: root.glyphVideo
          color: root.accent
          font.family: root.fontFamily
          font.pixelSize: Style.font.icon
        }
      }

      RowLayout {
        Layout.fillWidth: true
        spacing: Style.space(8)

        Text {
          textFormat: Text.PlainText
          Layout.fillWidth: true
          text: row.meeting ? row.meeting.day + " · " + row.meeting.calendar : ""
          color: root.dim
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
          elide: Text.ElideRight
        }

        Text {
          textFormat: Text.PlainText
          visible: !!(row.meeting && row.meeting.unanswered)
          text: row.meeting && row.meeting.repeats ? "Going?  y/n/m this · Y/N/M all" : "Going?  y · n · m"
          color: root.urgent
          font.family: root.fontFamily
          font.pixelSize: Style.font.caption
        }
      }
    }
  }
}
