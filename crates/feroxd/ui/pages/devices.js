// Devices page: who is on the local network, since when, how fast they answer, and what can be done with each one.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { badge, button, copyText, dropdown, grid, openDialog, pageBar, toast } from "../components.js";
import { can } from "../perm.js";
import { sshDialog } from "../ssh-window.js";
import { PORT_NAMES, addDialog, ago, detailsWindow, editDialog, forgetDialog, percent, pingWindow, portText, portsWindow, traceWindow, webAddresses } from "./device-tools.js";

const KEPT = "feroxd.devices";
const ICONS = { router: "router", nas: "server", server: "server", computer: "pc", phone: "phone", printer: "printer", camera: "camera", media: "tv", iot: "chip", unknown: "network" };

// what the person chose, kept while the page refreshes; the order and the filter are remembered by the browser
const view = { selected: null, search: "", show: "all", group: "", sort: "ip", down: false, ...readKept() };
let searchBox = null;

function readKept() {
  try {
    const { show, group, sort, down } = JSON.parse(localStorage.getItem(KEPT)) || {};
    return Object.fromEntries(Object.entries({ show, group, sort, down }).filter(([, v]) => v !== undefined));
  } catch {
    return {};
  }
}

function keep() {
  try {
    const { show, group, sort, down } = view;
    localStorage.setItem(KEPT, JSON.stringify({ show, group, sort, down }));
  } catch {
    // only remembered until the page is closed
  }
}

export async function load() {
  return api.devices();
}

/** An address as a text that sorts in the order of its numbers. */
function ipKey(d) {
  const ip = d.ips[0] || "";
  if (!ip) return "~";
  return ip.includes(":") ? `z${ip}` : ip.split(/\./).map((n) => n.padStart(3, "0")).join(".");
}

const SORTS = {
  title: (d) => d.title.toLowerCase(),
  ip: ipKey,
  mac: (d) => d.mac || "~",
  latency: (d) => d.latency_ms ?? Infinity,
  presence: (d) => -(d.week ?? -1),
  last: (d) => -d.last_seen,
};

const FILTERS = {
  all: (d) => !d.ignored,
  online: (d) => d.online && !d.ignored,
  offline: (d) => !d.online && !d.ignored,
  unknown: (d) => !d.known && !d.ignored,
  ignored: (d) => d.ignored,
};

function shown(devices) {
  const words = view.search.toLowerCase().split(/\s+/).filter(Boolean);
  const text = (d) => [d.title, d.hostname, d.label, d.model, d.vendor, d.mac, d.notes, ...d.ips, ...d.tags, ...d.services, ...d.ports.map(portText), t(`devices.kind.${d.kind}`)].join(" ").toLowerCase();
  const key = SORTS[view.sort] || SORTS.ip;
  const list = devices.filter(FILTERS[view.show] || FILTERS.all).filter((d) => {
    const all = text(d);
    return words.every((w) => all.includes(w));
  });
  list.sort((a, b) => {
    const [x, y] = [key(a), key(b)];
    const order = x < y ? -1 : x > y ? 1 : ipKey(a) < ipKey(b) ? -1 : 1;
    return view.down ? -order : order;
  });
  return list;
}

async function attempt(work, done) {
  try {
    await work();
    if (done) toast(done);
  } catch (e) {
    toast(e.message, "error");
  }
}

/** What can be done with a device: the menu of a right click, and the bar above the table. */
function actionsOf(d, reload) {
  const manage = can("devices.manage");
  const no = { disabled: !manage, reason: t("app.not_allowed") };
  const web = webAddresses(d);
  const ssh = can("devices.ssh") && can("terminal.use");
  const copy = (label, text) => ({ label: `${label}: ${text}`, iconName: "copy", onClick: async () => toast((await copyText(text)) ? t("devices.copied") : t("err.generic")) });
  const change = (body) => attempt(async () => {
    await api.changeDevice(d.id, body);
    reload();
  });
  const noAddress = !d.ips.length ? { disabled: true, reason: t("devices.no_address") } : {};
  return [
    { label: t("devices.ssh.open"), iconName: "terminal", onClick: () => sshDialog(d), disabled: !ssh, reason: t("app.not_allowed") },
    { label: t("devices.open"), iconName: "external", disabled: !web.length, reason: t("devices.no_web"), onClick: () => {}, items: web.map((url) => ({ label: url, iconName: "external", onClick: () => window.open(url, "_blank", "noopener,noreferrer") })) },
    { separator: true },
    { label: t("devices.wake"), iconName: "power", ...(d.mac ? no : { disabled: true, reason: t("devices.no_mac") }), onClick: () => attempt(() => api.wakeDevice(d.id), t("devices.woken", { name: d.title })) },
    { label: t("devices.ping"), iconName: "move", ...no, ...noAddress, onClick: () => pingWindow(d) },
    { label: t("devices.scan_ports"), iconName: "search", ...no, ...noAddress, onClick: () => portsWindow(d, reload) },
    { label: t("devices.trace"), iconName: "network", ...no, ...noAddress, onClick: () => traceWindow(d) },
    { separator: true },
    { label: t("devices.details"), iconName: "info", onClick: () => detailsWindow(d) },
    { label: t("devices.edit"), iconName: "rename", ...no, onClick: () => editDialog(d, reload) },
    d.known ? { label: t("devices.unaccept"), iconName: "block", ...no, onClick: () => change({ known: false }) } : { label: t("devices.accept"), iconName: "check", ...no, onClick: () => change({ known: true }) },
    { label: d.ignored ? t("devices.unignore") : t("devices.ignore"), iconName: "close", ...no, onClick: () => change({ ignored: !d.ignored }) },
    { label: t("devices.copy"), iconName: "copy", onClick: () => {}, items: [copy(t("devices.name"), d.title), ...d.ips.slice(0, 3).map((ip) => copy("IP", ip)), d.mac ? copy("MAC", d.mac) : null].filter(Boolean) },
    { separator: true },
    { label: t("devices.forget"), iconName: "trash", danger: true, ...no, onClick: () => forgetDialog(d, reload) },
  ];
}

function nameCell(d) {
  const under = [d.vendor, d.model].filter((x) => x && x !== d.title).join(" · ");
  return h(
    "div",
    { class: "dev-name" },
    h("span", { class: `dot ${d.online ? "on" : ""}`, role: "img", "aria-label": d.online ? t("devices.online") : t("devices.offline"), title: d.online ? t("devices.online") : t("devices.offline") }),
    h("span", { class: "dev-icon", title: t(`devices.kind.${d.kind}`) }, icon(ICONS[d.kind] || "network")),
    h(
      "div",
      {},
      h("div", {}, h("strong", {}, d.title), d.this ? badge("", t("devices.this")) : null, d.known ? null : badge("warn", t("devices.unknown"))),
      under ? h("div", { class: "muted small" }, under) : null,
    ),
  );
}

export function render(data, { reload }) {
  const root = h("div", { class: "page devices-page" });
  const manage = can("devices.manage");
  const bar = h("div", { class: "toolbar" });
  const table = h("div", { class: "dev-table" });
  const count = h("span", { class: "muted small" });

  const header = (key, label) =>
    h("button", {
      type: "button",
      class: "th-sort",
      onclick: () => {
        view.down = view.sort === key ? !view.down : false;
        view.sort = key;
        keep();
        draw();
      },
    }, label, view.sort === key ? icon(view.down ? "down" : "up") : null);

  const columns = () => [
    { title: header("title", t("devices.device")), cell: nameCell },
    { title: header("ip", t("devices.ip")), class: "nowrap", cell: (d) => h("span", { title: d.ips.join("\n") }, d.ips[0] || "–") },
    { title: header("mac", t("devices.mac")), class: "nowrap mono", cell: (d) => h("span", { title: d.private_mac ? t("devices.private_mac") : null }, d.mac || "–") },
    { title: header("latency", t("devices.latency")), class: "nowrap", cell: (d) => (d.latency_ms === null ? "" : `${fmt.number(d.latency_ms, 1)} ms`) },
    { title: t("devices.ports"), cell: (d) => h("span", { class: "tags small" }, d.ports.slice(0, 6).map((p) => h("span", { class: "dev-port", title: String(p) }, PORT_NAMES[p] || String(p))), d.ports.length > 6 ? h("span", { class: "muted", title: d.ports.map(portText).join(", ") }, `+${d.ports.length - 6}`) : null) },
    { title: header("presence", t("devices.presence_short")), class: "nowrap", cell: (d) => `${percent(d.day)} / ${percent(d.week)}` },
    data.devices.some((d) => d.traffic) ? { title: t("devices.traffic"), class: "nowrap", cell: (d) => (d.traffic ? `↑ ${fmt.size(d.traffic[0])} ↓ ${fmt.size(d.traffic[1])}` : "") } : null,
    { title: header("last", t("devices.last")), class: "nowrap", cell: (d) => h("span", { title: d.last_seen ? new Date(d.last_seen * 1000).toLocaleString() : "" }, d.online ? t("devices.now") : ago(d.last_seen)) },
    { title: t("devices.tags"), cell: (d) => h("span", { class: "tags small" }, d.tags.map((x) => h("button", { type: "button", class: "dev-tag", onclick: (e) => {
      e.stopPropagation();
      searchBox.value = view.search = x;
      draw();
    } }, x))) },
  ].filter(Boolean);

  const tableOf = (rows) =>
    grid(columns(), rows, {
      empty: data.scanned ? t("devices.none") : t("devices.not_yet"),
      label: t("devices.title"),
      onSelect: (d) => {
        view.selected = d.id;
        draw();
      },
      isSelected: (d) => d.id === view.selected,
      rowClass: (d) => (d.online ? "" : "dev-away"),
      menu: (d) => actionsOf(d, reload),
    });

  function groups(list) {
    if (!view.group) return [["", list]];
    const names = view.group === "tag" ? (d) => (d.tags.length ? d.tags : [t("devices.no_tag")]) : (d) => [t(`devices.kind.${d.kind}`)];
    const map = new Map();
    for (const d of list) for (const n of names(d)) map.set(n, [...(map.get(n) || []), d]);
    return [...map].sort(([a], [b]) => a.localeCompare(b));
  }

  function draw() {
    const inTable = table.contains(document.activeElement);
    const list = shown(data.devices);
    const selected = data.devices.find((d) => d.id === view.selected) || null;
    const actions = selected ? actionsOf(selected, reload) : [];
    const act = (label, iconName, kind = "") => {
      const a = actions.find((x) => x.label === label);
      return button(label, { iconName, kind, disabled: !a || Boolean(a.disabled), onClick: () => a.onClick() });
    };
    const more = dropdown([t("devices.more")], [
      { label: t("devices.accept_all"), iconName: "check", disabled: !manage || data.devices.every((d) => d.known), onClick: () => openDialog({
        title: t("devices.accept_all"),
        body: h("p", {}, t("devices.accept_all_text", { count: data.devices.filter((d) => !d.known).length })),
        actions: [{ label: t("devices.accept"), kind: "primary", run: async () => {
          await api.acceptDevices();
          reload();
        } }],
      }) },
      { separator: true },
      { label: t("devices.export_csv"), iconName: "download", onClick: () => location.assign("/api/network/export/csv") },
      { label: t("devices.export_json"), iconName: "download", onClick: () => location.assign("/api/network/export/json") },
    ]);
    bar.replaceChildren(
      act(t("devices.ssh.open"), "terminal"),
      act(t("devices.wake"), "power"),
      act(t("devices.ping"), "move"),
      act(t("devices.scan_ports"), "search"),
      act(t("devices.details"), "info"),
      act(t("devices.edit"), "rename"),
      more,
    );
    count.textContent = t("devices.count", { online: data.devices.filter((d) => d.online && !d.ignored).length, all: data.devices.filter((d) => !d.ignored).length });
    table.replaceChildren(...groups(list).flatMap(([name, rows]) => [name ? h("h3", { class: "dev-group" }, name) : null, tableOf(rows)].filter(Boolean)));
    if (inTable) table.querySelector("tr.selected")?.focus({ preventScroll: true });
  }

  const select = (label, value, options, set) => {
    const s = h("select", { "aria-label": label }, options.map(([v, text]) => h("option", { value: v }, text)));
    s.value = value;
    s.addEventListener("change", () => {
      set(s.value);
      keep();
      draw();
    });
    return s;
  };
  // the same field from one refresh to the next: what is being typed and the cursor stay
  if (!searchBox) {
    searchBox = h("input", { type: "search", class: "dev-search", autocomplete: "off", spellcheck: "false", dataset: { focusKey: "devices-search" } });
  }
  searchBox.placeholder = t("devices.search");
  searchBox.setAttribute("aria-label", t("devices.search"));
  searchBox.value !== view.search && (searchBox.value = view.search);
  searchBox.oninput = () => {
    view.search = searchBox.value;
    draw();
  };

  const scan = button(data.scanning ? t("devices.scanning") : t("devices.scan"), {
    iconName: "refresh",
    disabled: !manage || data.scanning,
    onClick: () => attempt(async () => {
      await api.scanDevices();
      reload();
    }),
  });
  root.append(
    pageBar(
      t("devices.title"),
      scan,
      button(t("app.add"), { iconName: "plus", disabled: !manage, onClick: () => addDialog(reload) }),
      searchBox,
      select(t("devices.show"), view.show, Object.keys(FILTERS).map((k) => [k, t(`devices.show.${k}`)]), (v) => (view.show = v)),
      select(t("devices.group"), view.group, [["", t("devices.group.none")], ["tag", t("devices.group.tag")], ["kind", t("devices.group.kind")]], (v) => (view.group = v)),
      count,
    ),
    bar,
    table,
    h("p", { class: "muted small" }, [data.networks.join(", "), data.scanned ? t("devices.scanned", { when: ago(data.scanned) }) : ""].filter(Boolean).join(" · ")),
  );
  draw();
  return root;
}
