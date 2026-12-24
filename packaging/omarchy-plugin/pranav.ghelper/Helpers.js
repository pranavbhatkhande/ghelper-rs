.pragma library

function sanitizePlain(value, maxLen) {
  var limit = maxLen || 160
  var s = String(value === undefined || value === null ? "" : value)
  s = s.replace(/[\r\n\t]+/g, " ")
       .replace(/[<>&]/g, "")
       .replace(/[\x00-\x1f\x7f]/g, "")
       .trim()
  if (s.length > limit) s = s.slice(0, limit - 1) + "…"
  return s
}

function parseStatusJson(raw) {
  var text = String(raw || "").trim()
  if (!text || text.length > 65536) return null
  try {
    var obj = JSON.parse(text)
    if (!obj || typeof obj !== "object") return null
    return obj
  } catch (e) {
    return null
  }
}

function classifyGpuKind(gpuRuntime, gpuHardware) {
  var hw = String(gpuHardware || "")
  var rt = String(gpuRuntime || "")
  if (hw.indexOf("Ultimate") === 0) return "ultimate"
  if (rt === "absent" || hw.indexOf("Eco") === 0) return "eco"
  if (rt.indexOf("suspended") === 0) return "d3cold"
  if (rt.indexOf("active") === 0) return "active"
  return "unknown"
}

function glyphForKind(kind) {
  if (kind === "eco") return "󰌪"
  if (kind === "d3cold") return "󰘚"
  if (kind === "active") return "󰢮"
  if (kind === "ultimate") return "󱓞"
  return "󰘚"
}

function normalizePolicy(policy) {
  var p = String(policy || "").toLowerCase()
  if (p === "optimized" || p === "eco" || p === "standard" || p === "ultimate") return p
  return "optimized"
}

function normalizeProfile(profile) {
  var p = String(profile || "").toLowerCase()
  if (p === "quiet" || p === "silent" || p === "power-saver") return "quiet"
  if (p === "balanced") return "balanced"
  if (p === "performance" || p === "turbo") return "performance"
  return "balanced"
}

function parseRefreshHz(displayText) {
  var s = String(displayText || "")
  if (s.indexOf("@60") !== -1) return "60"
  if (s.indexOf("@120") !== -1) return "120"
  return "120"
}

function normalizeBatteryLimit(limitPct) {
  var n = Number(limitPct)
  if (isNaN(n) || n <= 0) return "100"
  if (n <= 65) return "60"
  if (n <= 90) return "80"
  return "100"
}

function formatAppsList(apps) {
  if (!Array.isArray(apps) || apps.length === 0) return ""
  var cleaned = []
  var count = Math.min(apps.length, 6)
  for (var i = 0; i < count; i++) {
    var item = sanitizePlain(apps[i], 32)
    if (item) cleaned.push(item)
  }
  return cleaned.join(", ")
}
