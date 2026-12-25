// VPN page: the WireGuard server and its clients. The file of a client holds its private key, which the server does not
// keep: it is shown when it is made, and never again.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar, properties, notice } from "../components.js";
import { copyText } from "../components.js";
import { can } from "../perm.js";

let selectedName = null;

export async function load() {
  return api.vpn();
}

const SCOPES = ["nas", "lan", "full"];

function text(id, value, more = {}) {
  return h("input", { id, type: "text", value, autocomplete: "off", spellcheck: "false", ...more });
}

function save(name, content) {
  const url = URL.createObjectURL(new Blob([content], { type: "text/plain" }));
  const link = h("a", { href: url, download: `${name}.conf` });
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function configDialog(name, config, qr, reload) {
  openDialog({
    title: name,
    body: h(
      "div",
      {},
      qr ? notice("warn", t("vpn.once")) : null,
      qr ? h("img", { class: "qr", alt: t("vpn.qr"), src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(qr)}` }) : null,
      h("pre", { class: "conf" }, config),
      h(
        "p",
        {},
        button(t("vpn.download"), { iconName: "download", onClick: () => save(name, config) }),
        " ",
        button(t("vpn.copy"), { iconName: "copy", onClick: async () => {
          if (await copyText(config)) toast(t("totp.copied"));
        } }),
      ),
    ),
    actions: [],
    onClose: reload,
  });
}

function addDialog(data, reload) {
  const name = text("vpn-name", "", { maxlength: "32" });
  const account = text("vpn-account", "", { maxlength: "60" });
  const scope = h("select", { id: "vpn-scope" }, SCOPES.map((s) => h("option", { value: s, disabled: s !== "nas" && !data.route }, t(`vpn.scope.${s}`))));
  openDialog({
    title: t("vpn.add"),
    body: h("div", {}, field("vpn-name", t("vpn.name"), name), field("vpn-account", t("vpn.account"), account), field("vpn-scope", t("vpn.scope"), scope, data.route ? null : t("vpn.scope_help"))),
    actions: [
      {
        label: t("vpn.create"),
        kind: "primary",
        run: async () => {
          const made = await api.addVpnPeer({ name: name.value.trim(), account: account.value, scope: scope.value });
          selectedName = made.name;
          setTimeout(() => configDialog(made.name, made.config, made.qr, reload), 0);
        },
      },
    ],
  });
}

function settingsDialog(data, reload) {
  const endpoint = text("vpn-endpoint", data.endpoint, { placeholder: data.hostname });
  const port = h("input", { id: "vpn-port", type: "number", min: "1", max: "65535", value: String(data.port) });
  const subnet = text("vpn-subnet", data.subnet, { disabled: data.peers.length > 0 });
  const dns = text("vpn-dns", data.dns, { placeholder: "192.168.1.1" });
  const route = checkbox("vpn-route", t("vpn.route"), data.route);
  route.input.disabled = !data.can_route && !data.route;
  openDialog({
    title: t("vpn.settings"),
    body: h(
      "div",
      {},
      field("vpn-endpoint", t("vpn.endpoint"), endpoint, t("vpn.endpoint_help")),
      field("vpn-port", t("vpn.port"), port),
      field("vpn-subnet", t("vpn.subnet"), subnet),
      field("vpn-dns", t("vpn.dns"), dns),
      route.row,
      data.can_route ? null : h("p", { class: "help" }, t("vpn.route_needs")),
    ),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await change(data, { endpoint: endpoint.value, port: Number(port.value), subnet: subnet.value, dns: dns.value, route: route.input.checked });
          reload();
        },
      },
    ],
  });
}

async function change(data, changes) {
  const now = { enabled: data.enabled, port: data.port, subnet: data.subnet, endpoint: data.endpoint, dns: data.dns, route: data.route };
  const answer = await api.setVpn({ ...now, ...changes });
  if (answer.warning) toast(answer.warning, "error");
}

async function run(work, reload) {
  try {
    await work();
  } catch (e) {
    toast(e.message, "error");
  }
  reload();
}

function askDialog(title, message, label, work, reload) {
  openDialog({ title, body: h("p", {}, message), actions: [{ label, kind: "danger", run: async () => {
    await work();
    reload();
  } }] });
}

function seen(peer) {
  if (!peer.handshake) return t("vpn.never");
  const ago = Math.max(0, Math.floor(Date.now() / 1000) - peer.handshake);
  // a client that is connected shakes hands again every two minutes or so
  return h("span", {}, ago < 180 ? h("span", { class: "state mounted" }, icon("check"), t("vpn.connected")) : t("vpn.ago", { time: fmt.duration(ago) }));
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const manage = can("vpn.manage");
  const { peers } = data;
  if (!peers.some((p) => p.name === selectedName)) selectedName = null;
  const selected = peers.find((p) => p.name === selectedName) || null;
  const state = !data.enabled ? t("vpn.off") : data.running ? t("vpn.on") : t("vpn.down");
  const ready = manage && data.installed;
  const renew = (p) =>
    openDialog({
      title: t("vpn.renew"),
      body: h("p", {}, t("vpn.renew_text", { name: p.name })),
      actions: [{ label: t("vpn.renew"), kind: "danger", run: async () => {
        const made = await api.renewVpnPeer(p.name);
        setTimeout(() => configDialog(made.name, made.config, made.qr, reload), 0);
      } }],
    });
  const show = async (p) => {
    try {
      configDialog(p.name, (await api.vpnPeerConfig(p.name)).config, null, null);
    } catch (e) {
      toast(e.message, "error");
    }
  };
  const turn = (p) => run(() => api.enableVpnPeer(p.name, !p.enabled), reload);
  const remove = (p) => askDialog(t("app.remove"), t("vpn.remove_text", { name: p.name }), t("app.remove"), () => api.removeVpnPeer(p.name), reload);
  root.append(...[
    pageBar(
      t("vpn.title"),
      data.enabled
        ? button(t("vpn.turn_off"), { iconName: "power", disabled: !manage, onClick: () => askDialog(t("vpn.turn_off"), t("vpn.off_text"), t("vpn.turn_off"), () => change(data, { enabled: false }), reload) })
        : button(t("vpn.turn_on"), { iconName: "power", kind: "primary", disabled: !ready, onClick: () => run(() => change(data, { enabled: true }), reload) }),
      button(t("app.add"), { iconName: "plus", disabled: !(ready && data.public), onClick: () => addDialog(data, reload) }),
      button(t("vpn.renew"), { iconName: "refresh", disabled: !(ready && selected), onClick: () => renew(selected) }),
      button(t("app.remove"), { iconName: "trash", disabled: !(manage && selected), onClick: () => remove(selected) }),
      button(t("vpn.settings"), { iconName: "gear", disabled: !manage, onClick: () => settingsDialog(data, reload) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
    data.installed ? null : notice("warn", t("vpn.not_installed"), can("settings.manage") ? h("p", {}, button(t("services.install"), { iconName: "plus", onClick: () => run(async () => {
      await api.serviceAct("wireguard", "install");
      toast(t("services.started"));
    }, reload) })) : null),
    h(
      "div",
      { class: "page-props" },
      properties([
        [t("vpn.state"), h("strong", {}, state)],
        [t("vpn.endpoint"), data.endpoint || data.hostname],
        [t("vpn.port"), `${data.port}/udp`],
        [t("vpn.subnet"), data.subnet],
        [t("vpn.route"), data.route ? t("app.yes") : t("app.no")],
      ]),
    ),
    grid(
      [
        { title: t("vpn.name"), cell: (p) => h("span", { class: "strong" }, icon("pc"), p.name, p.enabled ? null : h("span", { class: "state off" }, t("vpn.peer_off"))) },
        { title: t("vpn.account"), cell: (p) => p.account },
        { title: t("vpn.address"), cell: (p) => p.address },
        { title: t("vpn.scope"), cell: (p) => t(`vpn.scope.${p.scope}`) },
        { title: t("vpn.seen"), cell: seen },
        { title: t("vpn.from"), cell: (p) => p.endpoint || "–" },
        { title: t("vpn.traffic"), cell: (p) => `↓ ${fmt.size(p.received)}  ↑ ${fmt.size(p.sent)}` },
      ],
      peers,
      {
        empty: t("vpn.none"),
        label: t("vpn.title"),
        onSelect: (p) => {
          selectedName = p.name;
          reload();
        },
        isSelected: (p) => p.name === selectedName,
        menu: (p) => [
          { label: t("vpn.show"), iconName: "filetext", disabled: !manage, reason: t("app.not_allowed"), onClick: () => show(p) },
          { label: t("vpn.renew"), iconName: "refresh", disabled: !ready, reason: t("app.not_allowed"), onClick: () => renew(p) },
          { label: p.enabled ? t("vpn.disable") : t("vpn.enable"), iconName: "power", disabled: !manage, reason: t("app.not_allowed"), onClick: () => turn(p) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage, reason: t("app.not_allowed"), onClick: () => remove(p) },
        ],
      },
    ),
  ].filter(Boolean));
  return root;
}
