// The windows about one device: its details and history, ping, ports, route, what is written about it.

import { h, svgEl } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { button, checkbox, field, grid, notice, openDialog, openFloating, properties, toast } from "../components.js";

/** The names of the usual ports. */
export const PORT_NAMES = {
  21: "FTP", 22: "SSH", 23: "Telnet", 25: "SMTP", 53: "DNS", 80: "HTTP", 110: "POP3", 111: "RPC", 139: "NetBIOS", 143: "IMAP", 443: "HTTPS", 445: "SMB", 515: "LPD", 548: "AFP", 554: "RTSP", 631: "IPP", 873: "rsync", 1883: "MQTT", 2049: "NFS", 3000: "HTTP", 3306: "MySQL", 3389: "RDP", 5000: "HTTP", 5001: "HTTPS", 5432: "PostgreSQL", 5900: "VNC", 6379: "Redis", 8000: "HTTP", 8006: "Proxmox", 8080: "HTTP", 8123: "Home Assistant", 8443: "HTTPS", 9090: "HTTP", 32400: "Plex",
};
const HTTP = [80, 8080, 8123, 32400, 3000, 5000, 8000, 9090];
const HTTPS = [443, 8443, 8006, 5001];

/** The addresses of the web pages a device serves, from its open ports. */
export function webAddresses(d) {
  const ip = d.ips[0];
  if (!ip) return [];
  const host = ip.includes(":") ? `[${ip}]` : ip;
  const of = (list, scheme, usual) => list.filter((p) => d.ports.includes(p)).map((p) => `${scheme}://${host}${p === usual ? "" : `:${p}`}${p === 32400 ? "/web" : ""}`);
  return [...of(HTTPS, "https", 443), ...of(HTTP, "http", 80)];
}

export function ago(seconds) {
  if (!seconds) return t("devices.never");
  const gone = Math.max(0, Date.now() / 1000 - seconds);
  return gone < 60 ? t("devices.now") : t("devices.ago", { time: fmt.duration(gone) });
}

const date = (seconds) => (seconds ? new Date(seconds * 1000).toLocaleString(undefined, { hour12: false }) : t("devices.never"));
export const percent = (ratio) => (ratio === null || ratio === undefined ? "–" : `${Math.round(ratio * 100)} %`);
export const portText = (p) => (PORT_NAMES[p] ? `${PORT_NAMES[p]} (${p})` : String(p));

/** A week of half hours: one line per day, the oldest on top. */
function historyChart(history) {
  const perDay = 48;
  const days = Math.ceil(history.slots.length / perDay);
  const svg = svgEl("svg", { viewBox: `0 0 ${perDay * 10} ${days * 14}`, class: "presence", role: "img", "aria-label": t("devices.history") });
  [...history.slots].forEach((state, n) => {
    const end = history.until - (history.slots.length - 1 - n) * history.slot_seconds;
    const start = new Date((end - history.slot_seconds) * 1000);
    const word = state === "1" ? t("devices.online") : state === "0" ? t("devices.offline") : "–";
    const cell = svgEl("rect", { x: (n % perDay) * 10, y: Math.floor(n / perDay) * 14, width: 9, height: 12, class: state === "1" ? "there" : state === "0" ? "away" : "unseen" });
    cell.append(svgEl("title", {}, `${start.toLocaleString(undefined, { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false })} · ${word}`));
    svg.append(cell);
  });
  return svg;
}

export async function detailsWindow(device) {
  let data;
  try {
    data = await api.device(device.id);
  } catch (e) {
    toast(e.message, "error");
    return;
  }
  const d = data.device;
  const web = webAddresses(d);
  openFloating({
    title: d.title,
    width: 620,
    height: 560,
    body: h(
      "div",
      { class: "pad device-details" },
      properties([
        [t("devices.state"), d.online ? t("devices.online") : t("devices.offline")],
        [t("devices.kind"), t(`devices.kind.${d.kind}`)],
        [t("devices.addresses"), d.ips.length ? d.ips.map((ip) => h("div", {}, h("code", {}, ip))) : "–"],
        [t("devices.mac"), d.mac ? [h("code", {}, d.mac), d.private_mac ? ` (${t("devices.private_mac")})` : ""] : "–"],
        d.vendor ? [t("devices.vendor"), d.vendor] : null,
        d.model ? [t("devices.model"), d.model] : null,
        d.hostname ? [t("devices.hostname"), d.hostname] : null,
        d.label ? [t("devices.label"), d.label] : null,
        [t("devices.ports"), d.ports.length ? d.ports.map(portText).join(", ") : "–"],
        d.services.length ? [t("devices.services"), d.services.join(", ")] : null,
        web.length ? [t("devices.web"), web.map((url) => h("div", {}, h("a", { href: url, target: "_blank", rel: "noopener noreferrer" }, url)))] : null,
        d.latency_ms !== null ? [t("devices.latency"), `${fmt.number(d.latency_ms, 1)} ms`] : null,
        d.traffic ? [t("devices.traffic"), `↑ ${fmt.size(d.traffic[0])}  ↓ ${fmt.size(d.traffic[1])}`] : null,
        [t("devices.first"), date(d.first_seen)],
        [t("devices.last"), date(d.last_seen)],
        [t("devices.presence"), `24 h: ${percent(d.day)} · 7 d: ${percent(d.week)}`],
        d.tags.length ? [t("devices.tags"), d.tags.join(", ")] : null,
        d.notes ? [t("devices.notes"), h("div", { class: "prewrap" }, d.notes)] : null,
      ]),
      h("h3", { class: "form-h" }, t("devices.history")),
      historyChart(data.history),
    ),
  });
}

export function editDialog(d, reload) {
  const name = h("input", { id: "dev-name", type: "text", maxlength: "64", value: d.name, placeholder: d.name ? "" : d.title, autocomplete: "off" });
  const tags = h("input", { id: "dev-tags", type: "text", value: d.tags.join(", "), autocomplete: "off" });
  const notes = h("textarea", { id: "dev-notes", rows: "4", maxlength: "500" });
  notes.value = d.notes;
  const known = checkbox("dev-known", t("devices.known"), d.known);
  const ignored = checkbox("dev-ignored", t("devices.ignored"), d.ignored);
  openDialog({
    title: d.title,
    body: h("div", {}, field("dev-name", t("devices.name"), name), field("dev-tags", t("devices.tags"), tags), field("dev-notes", t("devices.notes"), notes), known.row, ignored.row),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          await api.changeDevice(d.id, { name: name.value.trim(), tags: tags.value.split(",").map((x) => x.trim()).filter(Boolean), notes: notes.value, known: known.input.checked, ignored: ignored.input.checked });
          reload();
        },
      },
    ],
  });
}

export function addDialog(reload) {
  const input = (id, placeholder = "") => h("input", { id, type: "text", placeholder, autocomplete: "off", spellcheck: "false" });
  const name = input("dev-name");
  const ip = input("dev-ip", "192.168.1.20");
  const mac = input("dev-mac", "00:1b:21:aa:bb:cc");
  const tags = input("dev-tags");
  openDialog({
    title: t("devices.add"),
    body: h("div", {}, field("dev-name", t("devices.name"), name), field("dev-ip", t("devices.ip"), ip), field("dev-mac", t("devices.mac"), mac), field("dev-tags", t("devices.tags"), tags)),
    actions: [
      {
        label: t("app.add"),
        kind: "primary",
        run: async () => {
          await api.addDevice({ name: name.value.trim(), ip: ip.value.trim(), mac: mac.value.trim(), tags: tags.value.split(",") });
          reload();
        },
      },
    ],
  });
}

export function forgetDialog(d, reload) {
  openDialog({
    title: t("devices.forget"),
    body: h("p", {}, t("devices.forget_text", { name: d.title })),
    actions: [{ label: t("devices.forget"), kind: "danger", run: async () => {
      await api.forgetDevice(d.id);
      reload();
    } }],
  });
}

/** A window that asks something of the server and shows the answer; its button asks again. */
function askingWindow({ title, label, controls = [], ask, show, width = 520, height = 380 }) {
  const out = h("div", { class: "pad" });
  const go = button(label, { iconName: "refresh" });
  let run = 0;
  const start = async (confirmed = false) => {
    const mine = ++run;
    go.disabled = true;
    out.replaceChildren(h("p", { class: "muted" }, t("devices.wait")));
    try {
      const answer = await ask(confirmed);
      if (mine === run) out.replaceChildren(...[show(answer)].flat());
    } catch (e) {
      if (e.status === 409 && !confirmed) out.replaceChildren(notice("warn", "", e.message), h("p", {}, button(t("devices.continue"), { onClick: () => start(true) })));
      else out.replaceChildren(notice("error", "", e.message));
    }
    go.disabled = false;
  };
  go.addEventListener("click", () => start());
  openFloating({ title, body: out, tools: [...controls, go], width, height });
  return start;
}

export function pingWindow(d) {
  const start = askingWindow({
    title: `${t("devices.ping")} – ${d.title}`,
    label: t("devices.again"),
    ask: () => api.pingDevice(d.id, 5),
    show: (p) => {
      const lost = Math.round(((p.sent - p.received) / p.sent) * 100);
      const ms = (v) => `${fmt.number(v, 2)} ms`;
      const sum = p.times.reduce((a, b) => a + b, 0);
      return properties([
        [t("devices.ip"), h("code", {}, p.address)],
        [t("devices.answers"), `${p.received} / ${p.sent}`],
        [t("devices.lost"), h("span", { class: lost ? "bad" : "" }, `${lost} %`)],
        p.times.length ? [t("devices.min_avg_max"), `${ms(Math.min(...p.times))} / ${ms(sum / p.times.length)} / ${ms(Math.max(...p.times))}`] : null,
        p.times.length ? [t("devices.times"), p.times.map(ms).join(", ")] : null,
        [t("devices.method"), p.method === "icmp" ? "ICMP" : "TCP"],
      ]);
    },
  });
  start();
}

export function portsWindow(d, reload) {
  const ports = h("input", { type: "text", value: "1-1024", "aria-label": t("devices.ports"), autocomplete: "off", spellcheck: "false" });
  const start = askingWindow({
    title: `${t("devices.scan_ports")} – ${d.title}`,
    label: t("devices.look"),
    controls: [ports],
    ask: (confirmed) => api.devicePorts(d.id, ports.value.trim(), confirmed),
    show: (r) => {
      reload();
      return [
        h("p", { class: "muted small" }, t("devices.looked", { count: r.looked })),
        grid([{ title: t("devices.port"), cell: (p) => String(p) }, { title: t("devices.service"), cell: (p) => PORT_NAMES[p] || "" }], r.open, { empty: t("devices.no_port") }),
      ];
    },
  });
  ports.addEventListener("keydown", (e) => e.key === "Enter" && start());
}

export function traceWindow(d) {
  const start = askingWindow({
    title: `${t("devices.trace")} – ${d.title}`,
    label: t("devices.again"),
    ask: () => api.traceDevice(d.id),
    show: (hops) => grid([{ title: "#", cell: (x) => String(x.step) }, { title: t("devices.ip"), cell: (x) => x.address || "*" }, { title: t("devices.latency"), cell: (x) => x.time }], hops, { empty: "–" }),
  });
  start();
}
