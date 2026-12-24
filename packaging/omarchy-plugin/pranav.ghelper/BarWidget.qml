import QtQuick
import Quickshell.Io
import Quickshell.Services.UPower
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Helpers.js" as Helpers

BarWidget {
  id: root
  moduleName: "pranav.ghelper"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // Widget state (never shadow Item properties like state/visible/enabled/width/opacity)
  property bool popupOpen: false
  property bool loaded: false
  property bool busy: false
  property string busyLabel: ""
  property string errorMessage: ""

  property string gpuKind: "eco"         // eco | d3cold | active | ultimate | unknown
  property string gpuPolicy: "optimized" // optimized | eco | standard | ultimate
  property string gpuRuntime: "absent"
  property string powerLabel: "Battery"
  property string activeProfile: "quiet"
  property string refreshHz: "120"
  property string batteryLimit: "100"
  property bool boostOn: true
  property bool overdriveOn: true
  property real cpuTempC: 0
  property real igpuTempC: 0
  property real apuPowerW: 0
  property int cpuFanRpm: 0
  property int gpuFanRpm: 0
  property string dgpuAppsText: ""

  function close() {
    popupOpen = false
  }

  Translations {
    id: strings
    directory: Qt.resolvedUrl("i18n")
  }

  readonly property string barGlyph: Helpers.glyphForKind(root.gpuKind)

  readonly property string stateBadgeText: {
    if (root.gpuKind === "eco") return strings.t("state.eco")
    if (root.gpuKind === "d3cold") return strings.t("state.d3cold")
    if (root.gpuKind === "active") return strings.t("state.active")
    if (root.gpuKind === "ultimate") return strings.t("state.ultimate")
    return strings.t("state.unknown")
  }

  readonly property string tooltipSummary: {
    if (!root.loaded) return Helpers.sanitizePlain(strings.t("tooltip.loading"))
    var cpuStr = Commons.I18n.formatNumber(root.cpuTempC, 0)
    var apuStr = Commons.I18n.formatNumber(root.apuPowerW, 1)
    var key = "tooltip.d3cold"
    if (root.gpuKind === "eco") key = "tooltip.eco"
    else if (root.gpuKind === "active") key = "tooltip.active"
    else if (root.gpuKind === "ultimate") key = "tooltip.ultimate"
    return Helpers.sanitizePlain(strings.t(key).arg(cpuStr).arg(apuStr))
  }

  function applyStatusOutput(rawText) {
    var data = Helpers.parseStatusJson(rawText)
    if (!data) return
    root.loaded = true
    root.gpuRuntime = Helpers.sanitizePlain(data.gpu_runtime, 40)
    root.gpuKind = Helpers.classifyGpuKind(data.gpu_runtime, data.gpu_hardware)
    root.gpuPolicy = Helpers.normalizePolicy(data.gpu_policy)
    root.powerLabel = Helpers.sanitizePlain(data.power_source, 48)
    root.activeProfile = Helpers.normalizeProfile(data.profile_asusd)
    root.refreshHz = Helpers.parseRefreshHz(data.display)
    root.batteryLimit = Helpers.normalizeBatteryLimit(data.charge_limit_pct)
    root.boostOn = data.boost === true
    root.overdriveOn = data.panel_overdrive === true
    root.cpuTempC = Number(data.cpu_temp_c) || 0
    root.igpuTempC = Number(data.igpu_temp_c) || 0
    root.apuPowerW = Number(data.apu_power_w) || 0
    root.cpuFanRpm = Math.max(0, Math.round(Number(data.cpu_fan_rpm) || 0))
    root.gpuFanRpm = Math.max(0, Math.round(Number(data.gpu_fan_rpm) || 0))
    root.dgpuAppsText = Helpers.formatAppsList(data.dgpu_apps)
  }

  function requestRefresh() {
    if (!statusProc.running) statusProc.running = true
  }

  function runAction(cmdArgs, label) {
    if (actionProc.running) return
    root.busy = true
    root.busyLabel = Helpers.sanitizePlain(label, 48)
    root.errorMessage = ""
    actionProc.command = cmdArgs
    actionProc.running = true
  }

  function openScratchpadTui() {
    root.popupOpen = false
    if (!tuiProc.running) tuiProc.running = true
  }

  // Re-read status shortly after AC/battery transitions finish via udev.
  Connections {
    target: UPower
    function onOnBatteryChanged() {
      acSettleTimer.restart()
    }
  }

  Timer {
    id: acSettleTimer
    interval: 2500
    repeat: false
    onTriggered: root.requestRefresh()
  }

  // Fast 3s telemetry refresh while popup is open; gentle 15s bar sync otherwise.
  Timer {
    id: pollTimer
    interval: root.popupOpen ? 3000 : 15000
    running: true
    repeat: true
    onTriggered: root.requestRefresh()
  }

  Component.onCompleted: root.requestRefresh()

  onPopupOpenChanged: {
    if (popupOpen) root.requestRefresh()
  }

  Process {
    id: statusProc
    command: ["/usr/local/bin/ghelper", "status", "--json"]
    stdout: StdioCollector {
      waitForEnd: true
      onStreamFinished: root.applyStatusOutput(text)
    }
  }

  Process {
    id: actionProc
    property string lastErr: ""
    stderr: StdioCollector {
      waitForEnd: true
      onStreamFinished: actionProc.lastErr = Helpers.sanitizePlain(text, 120)
    }
    onStarted: actionProc.lastErr = ""
    onExited: function(exitCode) {
      root.busy = false
      root.busyLabel = ""
      if (exitCode !== 0) {
        root.errorMessage = actionProc.lastErr || ("exit " + exitCode)
      } else {
        root.errorMessage = ""
      }
      root.requestRefresh()
    }
  }

  Process {
    id: tuiProc
    command: ["/usr/bin/hyprctl", "dispatch", "hl.dsp.workspace.toggle_special(\"ghelper\")"]
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.barGlyph
    active: root.gpuKind === "active" || root.gpuKind === "ultimate"
    tooltipText: root.tooltipSummary
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.RightButton) {
        root.openScratchpadTui()
      } else {
        root.popupOpen = !root.popupOpen
      }
    }
  }

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(340))
    contentHeight: popup.fittedContentHeight(column.implicitHeight)

    Column {
      id: column
      width: parent.width
      spacing: Style.space(10)

      // Header: title + hardware GPU state
      Row {
        width: parent.width
        spacing: Style.space(8)

        Text {
          textFormat: Text.PlainText
          text: strings.t("title")
          color: Commons.Color.popups.text
          font.family: Style.font.family
          font.pixelSize: Style.font.subtitle
          font.bold: true
        }

        Text {
          textFormat: Text.PlainText
          text: "·  " + root.stateBadgeText
          color: (root.gpuKind === "active" || root.gpuKind === "ultimate")
            ? Commons.Color.accent
            : Commons.Color.popups.text
          opacity: (root.gpuKind === "active" || root.gpuKind === "ultimate") ? 1.0 : 0.78
          font.family: Style.font.family
          font.pixelSize: Style.font.body
          font.bold: root.gpuKind === "active" || root.gpuKind === "ultimate"
          anchors.verticalCenter: parent.verticalCenter
        }
      }

      // Live sensors + fans + active dGPU apps
      Column {
        width: parent.width
        spacing: Style.space(3)

        Text {
          width: parent.width
          textFormat: Text.PlainText
          elide: Text.ElideRight
          text: strings.t("sensors.line")
            .arg(Commons.I18n.formatNumber(root.cpuTempC, 0))
            .arg(Commons.I18n.formatNumber(root.igpuTempC, 0))
            .arg(Commons.I18n.formatNumber(root.apuPowerW, 1))
          color: Commons.Color.popups.text
          opacity: 0.85
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
        }

        Text {
          width: parent.width
          textFormat: Text.PlainText
          elide: Text.ElideRight
          text: strings.t("fans.line")
            .arg(Commons.I18n.formatNumber(root.cpuFanRpm, 0))
            .arg(Commons.I18n.formatNumber(root.gpuFanRpm, 0))
          color: Commons.Color.popups.text
          opacity: 0.72
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
        }

        Text {
          visible: root.dgpuAppsText !== ""
          width: parent.width
          textFormat: Text.PlainText
          elide: Text.ElideRight
          text: strings.t("apps.line").arg(root.dgpuAppsText)
          color: Commons.Color.urgent
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
        }
      }

      // GPU Mode selector
      Column {
        width: parent.width
        spacing: Style.space(4)

        Text {
          textFormat: Text.PlainText
          text: strings.t("section.gpu")
          color: Commons.Color.popups.text
          opacity: 0.7
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
          font.bold: true
        }

        ButtonGroup {
          value: root.gpuPolicy
          foreground: Commons.Color.popups.text
          focusable: false
          options: [
            { value: "optimized", label: strings.t("gpu.optimized") },
            { value: "eco",       label: strings.t("gpu.eco") },
            { value: "standard",  label: strings.t("gpu.standard") },
            { value: "ultimate",  label: strings.t("gpu.ultimate") }
          ]
          onChanged: function(val) {
            if (val === "optimized") root.runAction(["/usr/local/bin/ghelper", "gpu", "optimized"], "Optimized")
            else if (val === "eco") root.runAction(["/usr/local/bin/ghelper", "gpu", "eco"], "Eco")
            else if (val === "standard") root.runAction(["/usr/local/bin/ghelper", "gpu", "standard"], "Standard")
            else if (val === "ultimate") root.runAction(["/usr/local/bin/ghelper", "gpu", "ultimate"], "Ultimate")
          }
        }
      }

      // Performance Profile selector
      Column {
        width: parent.width
        spacing: Style.space(4)

        Text {
          textFormat: Text.PlainText
          text: strings.t("section.profile")
          color: Commons.Color.popups.text
          opacity: 0.7
          font.family: Style.font.family
          font.pixelSize: Style.font.bodySmall
          font.bold: true
        }

        ButtonGroup {
          value: root.activeProfile
          foreground: Commons.Color.popups.text
          focusable: false
          options: [
            { value: "quiet",       label: strings.t("profile.quiet") },
            { value: "balanced",    label: strings.t("profile.balanced") },
            { value: "performance", label: strings.t("profile.performance") }
          ]
          onChanged: function(val) {
            if (val === "quiet") root.runAction(["/usr/local/bin/ghelper", "profile", "quiet"], "Quiet")
            else if (val === "balanced") root.runAction(["/usr/local/bin/ghelper", "profile", "balanced"], "Balanced")
            else if (val === "performance") root.runAction(["/usr/local/bin/ghelper", "profile", "performance"], "Turbo")
          }
        }
      }

      // Display Refresh & Battery Limit row
      Row {
        width: parent.width
        spacing: Style.space(14)

        Column {
          spacing: Style.space(4)

          Text {
            textFormat: Text.PlainText
            text: strings.t("section.display")
            color: Commons.Color.popups.text
            opacity: 0.7
            font.family: Style.font.family
            font.pixelSize: Style.font.bodySmall
            font.bold: true
          }

          ButtonGroup {
            value: root.refreshHz
            foreground: Commons.Color.popups.text
            focusable: false
            options: [
              { value: "60",  label: "60Hz" },
              { value: "120", label: "120Hz" }
            ]
            onChanged: function(val) {
              if (val === "60") root.runAction(["/usr/local/bin/ghelper", "refresh", "60"], "60Hz")
              else if (val === "120") root.runAction(["/usr/local/bin/ghelper", "refresh", "120"], "120Hz")
            }
          }
        }

        Column {
          spacing: Style.space(4)

          Text {
            textFormat: Text.PlainText
            text: strings.t("section.battery")
            color: Commons.Color.popups.text
            opacity: 0.7
            font.family: Style.font.family
            font.pixelSize: Style.font.bodySmall
            font.bold: true
          }

          ButtonGroup {
            value: root.batteryLimit
            foreground: Commons.Color.popups.text
            focusable: false
            options: [
              { value: "60",  label: "60%" },
              { value: "80",  label: "80%" },
              { value: "100", label: "100%" }
            ]
            onChanged: function(val) {
              if (val === "60") root.runAction(["/usr/local/bin/ghelper", "battery", "limit", "60"], "60%")
              else if (val === "80") root.runAction(["/usr/local/bin/ghelper", "battery", "limit", "80"], "80%")
              else if (val === "100") root.runAction(["/usr/local/bin/ghelper", "battery", "limit", "100"], "100%")
            }
          }
        }
      }

      // Quick toggles: CPU Boost + Panel Overdrive
      Row {
        width: parent.width
        spacing: Style.space(8)

        Button {
          bordered: true
          selected: root.boostOn
          foreground: Commons.Color.popups.text
          text: root.boostOn ? strings.t("boost.on") : strings.t("boost.off")
          onClicked: root.runAction(
            ["/usr/local/bin/ghelper", "boost", root.boostOn ? "off" : "on"],
            root.boostOn ? "Boost OFF" : "Boost ON"
          )
        }

        Button {
          bordered: true
          selected: root.overdriveOn
          foreground: Commons.Color.popups.text
          text: root.overdriveOn ? strings.t("overdrive.on") : strings.t("overdrive.off")
          onClicked: root.runAction(
            ["/usr/local/bin/ghelper", "overdrive", root.overdriveOn ? "off" : "on"],
            root.overdriveOn ? "Overdrive OFF" : "Overdrive ON"
          )
        }
      }

      // Footer actions: Open TUI + optional Stop GPU Apps
      Row {
        width: parent.width
        spacing: Style.space(8)

        Button {
          bordered: true
          foreground: Commons.Color.popups.text
          iconText: "󰆍"
          text: strings.t("action.openTui")
          onClicked: root.openScratchpadTui()
        }

        Button {
          visible: root.dgpuAppsText !== ""
          bordered: true
          foreground: Commons.Color.urgent
          text: strings.t("action.stopApps")
          onClicked: root.runAction(["/usr/local/bin/ghelper", "gpu", "kill"], "Stop GPU Apps")
        }
      }

      // Busy / error / hint line
      Text {
        width: parent.width
        textFormat: Text.PlainText
        wrapMode: Text.WordWrap
        text: root.busy
          ? strings.t("status.working").arg(root.busyLabel)
          : (root.errorMessage !== ""
              ? strings.t("status.failed").arg(root.errorMessage)
              : strings.t("hint.clicks"))
        color: root.errorMessage !== "" ? Commons.Color.urgent : Commons.Color.popups.text
        opacity: (root.busy || root.errorMessage !== "") ? 0.95 : 0.55
        font.family: Style.font.family
        font.pixelSize: Style.font.bodySmall
      }
    }
  }
}
