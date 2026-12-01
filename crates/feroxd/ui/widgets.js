// The pieces of the home page, and the RAID panel that the disks page shares. Each takes the data it needs and
// returns a panel (or a line of text when there is nothing to show).

import { h, icon, svgEl } from "./dom.js";
import { t } from "./i18n.js";
import * as fmt from "./format.js";
import { panel, properties, progress, notice, grid } from "./components.js";

/** A line chart of percentages, oldest first, drawn as an SVG that fills the width of its panel. */
export function chart(values, intervalSeconds) {
  const width = 300;
  const height = 80;
  if (!values || values.length < 2) return h("p", { class: "muted" }, t("graph.waiting"));
  const step = width / Math.max(values.length - 1, 1);
  const points = values.map((v, i) => `${(i * step).toFixed(1)},${(height - (Math.max(0, Math.min(100, v)) / 100) * height).toFixed(1)}`);
  const svg = svgEl("svg", { viewBox: `0 0 ${width} ${height}`, class: "chart", role: "img", preserveAspectRatio: "none", "aria-label": `${fmt.number(values[values.length - 1], 0)} %` });
  for (const y of [0, 25, 50, 75, 100]) {
    const line = svgEl("line", { x1: "0", x2: String(width), y1: String(height - (y / 100) * height), y2: String(height - (y / 100) * height), class: "grid-line" });
    svg.append(line);
  }
  svg.append(svgEl("polygon", { points: `0,${height} ${points.join(" ")} ${width},${height}`, class: "area" }));
  svg.append(svgEl("polyline", { points: points.join(" "), class: "line", fill: "none" }));
  const minutes = Math.round((values.length * intervalSeconds) / 60);
  return h(
    "div",
    { class: "chart-box" },
    svg,
    h("div", { class: "chart-foot muted small" }, h("span", {}, t("graph.last_minutes", { n: minutes })), h("strong", {}, t("graph.now", { value: `${fmt.number(values[values.length - 1], 0)} %` }))),
  );
}

export function uptimeWidget(summary) {
  const unknown = t("app.unknown");
  return panel(
    t("w.uptime"),
    properties([
      [t("dash.host"), summary.hostname || unknown],
      [t("dash.uptime"), summary.uptime_seconds == null ? unknown : fmt.duration(summary.uptime_seconds)],
      [t("dash.version"), summary.version],
    ]),
  );
}

export function loadWidget(summary) {
  return panel(t("w.load"), properties([[t("dash.load"), summary.load ? summary.load.map((v) => fmt.number(v)).join("   ") : t("app.unknown")]]));
}

export function cpuGraphWidget(metrics) {
  return panel(t("w.cpu_graph"), chart(metrics.cpu, metrics.interval_seconds));
}

export function memoryGraphWidget(metrics) {
  return panel(t("w.memory_graph"), chart(metrics.memory, metrics.interval_seconds));
}

export function cpuBarWidget(metrics) {
  const last = metrics.cpu.length ? metrics.cpu[metrics.cpu.length - 1] : null;
  return panel(t("w.cpu_bar"), last === null ? h("p", { class: "muted" }, t("graph.waiting")) : progress(last / 100, `${fmt.number(last, 0)} %`));
}

export function memoryBarWidget(summary) {
  const m = summary.memory;
  if (!m) return panel(t("w.memory_bar"), h("p", { class: "muted" }, t("app.unknown")));
  return panel(
    t("w.memory_bar"),
    properties([
      [t("dash.ram"), progress(m.used_kib / m.total_kib, t("dash.used_of", { used: fmt.kib(m.used_kib), total: fmt.kib(m.total_kib) }))],
      [t("dash.swap"), m.swap_total_kib > 0 ? progress(m.swap_used_kib / m.swap_total_kib, t("dash.used_of", { used: fmt.kib(m.swap_used_kib), total: fmt.kib(m.swap_total_kib) })) : t("dash.noswap")],
    ]),
  );
}

function volumeRow(v) {
  const room = v.used_bytes + v.available_bytes;
  return h(
    "div",
    { class: "volume" },
    h("div", { class: "volume-head" }, h("strong", {}, v.mount_point), h("span", { class: "muted" }, `${v.source} · ${v.fs_type}`)),
    progress(room ? v.used_bytes / room : 0, t("dash.used_of", { used: fmt.size(v.used_bytes), total: fmt.size(v.total_bytes) })),
    h("div", { class: "muted small" }, t("home.free", { n: fmt.size(v.available_bytes) })),
  );
}

/** The shares the person may open, how full they are, and what they may do there. */
export function mySharesWidget(shares) {
  if (!shares.length) return panel(t("w.my_shares"), h("p", { class: "muted" }, t("home.no_shares")));
  return panel(
    t("w.my_shares"),
    h(
      "div",
      { class: "volumes" },
      shares.map((s) => {
        const room = (s.used_bytes || 0) + (s.available_bytes || 0);
        return h(
          "div",
          { class: "volume" },
          h("div", { class: "volume-head" }, h("strong", {}, s.name), h("span", { class: "muted small" }, s.right === "rw" ? t("access.rw") : t("access.r"))),
          s.total_bytes === null
            ? h("p", { class: "muted small" }, t("home.share_room_unknown"))
            : [progress(room ? s.used_bytes / room : 0, t("dash.used_of", { used: fmt.size(s.used_bytes), total: fmt.size(s.total_bytes) })), h("div", { class: "muted small" }, t("home.free", { n: fmt.size(s.available_bytes) }))],
        );
      }),
    ),
  );
}

export function storageWidget(summary) {
  return panel(t("w.storage_bars"), summary.volumes.length ? h("div", { class: "volumes" }, summary.volumes.map(volumeRow)) : h("p", { class: "muted" }, t("home.no_volumes")));
}

export function disksWidget(summary) {
  return panel(
    t("w.disks"),
    grid(
      [
        { title: t("disks.col.device"), cell: (d) => h("a", { href: "#/disks" }, d.name) },
        { title: t("disks.col.size"), cell: (d) => fmt.size(d.size_bytes), class: "num" },
        { title: t("disks.col.state"), cell: (d) => (d.protected ? h("span", { class: "state protected" }, icon("lock"), t("disks.protected")) : h("span", { class: "state free" }, icon("check"), t("disks.free"))) },
      ],
      summary.disks,
      { empty: t("disks.none") },
    ),
  );
}

function memberText(m) {
  const parts = [m.state === "in_sync" ? "in_sync" : m.state];
  if (m.slot !== null && m.slot !== undefined && m.state !== "spare") parts.push(t("raid.slot", { n: m.slot }));
  if (m.errors) parts.push(t("raid.errors", { n: m.errors }));
  return parts.join(" · ");
}

/** One array: its properties, what it is doing now with a progress bar, and its disks. */
export function raidCard(a) {
  const state = a.degraded ? "bad" : "ok";
  const rows = [
    [t("raid.level"), a.level || t("app.unknown")],
    [t("raid.state"), h("span", { class: `lvl ${a.degraded ? "error" : "info"}` }, a.degraded ? t("raid.degraded", { n: a.degraded }) : t("raid.complete")), a.state ? ` (${a.state})` : ""],
    a.size_sectors ? [t("disks.col.size"), fmt.size(a.size_sectors * 512)] : null,
    a.chunk_kib ? ["chunk", `${a.chunk_kib} KiB`] : null,
  ];
  const body = h("div", { class: `raid ${state}` }, properties(rows.filter(Boolean).map(([k, v, extra]) => [k, extra ? [v, extra] : v])));
  if (a.activity) {
    const act = a.activity;
    const detail = [act.speed_kib ? t("raid.speed", { speed: fmt.size(act.speed_kib * 1024) }) : null, act.eta_seconds != null ? t("raid.eta", { time: fmt.duration(act.eta_seconds) }) : null].filter(Boolean).join(" · ");
    body.append(h("div", { class: "raid-activity" }, h("strong", {}, t(`raid.action.${act.action}`)), progress(act.percent / 100, `${fmt.number(act.percent, 1)} %`), detail ? h("div", { class: "muted small" }, detail) : null));
  }
  body.append(
    h("h4", {}, t("raid.members")),
    h("ul", { class: "plain" }, a.members.map((m) => h("li", {}, h("code", {}, m.device), ` – ${memberText(m)}`))),
  );
  return panel(`${a.name}`, body);
}

export function raidWidget(summary) {
  return summary.raids.length ? h("div", { class: "widget-stack" }, summary.raids.map(raidCard)) : panel(t("w.raid"), h("p", { class: "muted" }, t("raid.none")));
}

/** What a sensor measures, in words: the board, a disk, the processor, or the chip and its label. */
function sensorName(x) {
  if (x.chip === "board") return t("sensors.board");
  if (x.chip === "disk") return t("sensors.disk", { name: x.label });
  if (x.chip === "thermal") return t("sensors.cpu");
  return `${x.chip} – ${x.label}`;
}

export function temperaturesWidget(metrics) {
  if (!metrics.temperatures.length) return panel(t("w.temperatures"), h("p", { class: "muted" }, t("home.no_sensors")));
  return panel(
    t("w.temperatures"),
    grid(
      [
        { title: t("sensors.sensor"), cell: sensorName },
        { title: t("sensors.temperature"), cell: (x) => h("span", { class: x.celsius >= 70 ? "lvl error" : x.celsius >= 55 ? "lvl warn" : "" }, `${fmt.number(x.celsius, 1)} °C`), class: "num" },
      ],
      metrics.temperatures,
    ),
  );
}

export function fansWidget(metrics) {
  // a fan the kernel cannot read (QNAP): a regulator sets its speed, and says which
  const r = metrics.fan_regulation;
  if (!metrics.fans.length && r) {
    if (!r.running) return panel(t("w.fans"), notice("error", t("fans.stopped_title"), h("p", {}, t("fans.stopped"))));
    const level = r.level ? t(`fans.level.${r.level}`) : "—";
    return panel(t("w.fans"), h("p", {}, icon("check"), " ", t("fans.regulated", { level })));
  }
  if (!metrics.fans.length) return panel(t("w.fans"), h("p", { class: "muted" }, t("home.no_sensors")));
  return panel(
    t("w.fans"),
    grid(
      [
        { title: t("sensors.fan"), cell: (x) => `${x.chip} – ${x.label}` },
        { title: t("sensors.speed"), cell: (x) => `${x.rpm} rpm`, class: "num" },
      ],
      metrics.fans,
    ),
  );
}

export function lastAlertWidget(metrics) {
  const a = metrics.last_alert;
  return panel(
    t("w.last_alert"),
    a
      ? notice(a.level === "ERROR" ? "error" : "warn", `${fmt.time(a.time)} · ${a.source}`, h("p", {}, a.message))
      : h("p", { class: "muted" }, t("home.no_alert")),
  );
}

export function lastUpdateWidget(updates) {
  const last = updates && updates.last;
  return panel(
    t("w.last_update"),
    last
      ? properties([
          [t("updates.last"), `${new Date(last.time * 1000).toLocaleString()} – ${last.ok ? t("updates.ok") : t("updates.failed")}`],
          [t("updates.method"), t(`updates.method.${last.method}`)],
          [t("journal.message"), last.summary],
        ])
      : h("p", { class: "muted" }, t("home.update_never")),
  );
}
