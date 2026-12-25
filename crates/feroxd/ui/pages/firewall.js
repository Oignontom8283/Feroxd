// Firewall page: the rules (in order, the first that applies decides) and the window that keeps new rules only if the
// person can still reach the machine with them.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar, properties, notice } from "../components.js";
import { can } from "../perm.js";

let selectedId = null;
let waitingFor = null;

export async function load() {
  return api.firewall();
}

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

/** What a rule is about: the name of its service, or its ports. */
function subject(rule, services) {
  const service = services.find((s) => s.id === rule.service);
  return service ? service.label : rule.ports;
}

function sourceText(source) {
  return source === "any" ? t("firewall.any") : source === "lan" ? t("firewall.lan") : source;
}

function select(id, options, value) {
  const input = h("select", { id }, options.map(([v, label]) => h("option", { value: v }, label)));
  input.value = value;
  return input;
}

function ruleDialog(rule, data, reload) {
  const known = rule ? (rule.source === "any" || rule.source === "lan" ? rule.source : "nets") : "lan";
  const service = select("fw-service", [...data.services.map((s) => [s.id, s.label]), ["", t("firewall.ports_own")]], rule ? rule.service : "smb");
  const ports = h("input", { id: "fw-ports", type: "text", value: rule ? rule.ports : "", placeholder: "8080/tcp, 6000-6010/udp", autocomplete: "off", spellcheck: "false" });
  const from = select("fw-from", [["lan", t("firewall.lan")], ["any", t("firewall.any")], ["nets", t("firewall.nets")]], known);
  const nets = h("input", { id: "fw-nets", type: "text", value: known === "nets" ? rule.source : "", placeholder: "192.168.1.0/24, fd00::/8", autocomplete: "off", spellcheck: "false" });
  const action = select("fw-action", [["allow", t("firewall.allow")], ["deny", t("firewall.deny")]], rule ? rule.action : "allow");
  const label = h("input", { id: "fw-label", type: "text", maxlength: "60", value: rule ? rule.label : "", autocomplete: "off" });
  const enabled = checkbox("fw-enabled", t("firewall.enabled"), rule ? rule.enabled : true);
  const portsRow = field("fw-ports", t("firewall.ports"), ports);
  const netsRow = field("fw-nets", t("firewall.networks"), nets);
  const follow = () => {
    portsRow.hidden = service.value !== "";
    netsRow.hidden = from.value !== "nets";
  };
  service.addEventListener("change", follow);
  from.addEventListener("change", follow);
  follow();
  openDialog({
    title: rule ? t("firewall.edit") : t("firewall.add"),
    body: h("div", {}, field("fw-action", t("firewall.action"), action), field("fw-service", t("firewall.service"), service), portsRow, field("fw-from", t("firewall.source"), from), netsRow, field("fw-label", t("firewall.note"), label), enabled.row),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await api.saveFirewallRule({
            id: rule ? rule.id : 0,
            service: service.value,
            ports: service.value ? "" : ports.value,
            source: from.value === "nets" ? nets.value : from.value,
            action: action.value,
            label: label.value,
            enabled: enabled.input.checked,
          });
          reload();
        },
      },
    ],
  });
}

function settingsDialog(data, reload) {
  const refuse = select("fw-refuse", [["drop", t("firewall.drop")], ["reject", t("firewall.reject")]], data.refuse);
  const ban = h("input", { id: "fw-ban", type: "number", min: "0", max: "10080", value: String(data.ban_minutes) });
  openDialog({
    title: t("firewall.settings"),
    body: h("div", {}, field("fw-refuse", t("firewall.refused"), refuse), field("fw-ban", t("firewall.ban"), ban, t("firewall.ban_help"))),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await api.setFirewall({ refuse: refuse.value, ban_minutes: Number(ban.value) });
          reload();
        },
      },
    ],
  });
}

/**
 * Keeps the rules. The server only believes a connection opened after they were loaded: it closes the older ones one
 * after the other, and the browser ends up opening a new one.
 */
async function keep(id, end) {
  while (Date.now() < end) {
    try {
      await api.confirmFirewall(id);
      toast(t("firewall.kept"));
      return;
    } catch (e) {
      if (e.status !== 425 && e.status !== 0) throw e;
      await sleep(200);
    }
  }
  throw new Error(t("firewall.too_late"));
}

function waitingDialog(pending, reload) {
  if (waitingFor === pending.id) return;
  waitingFor = pending.id;
  const end = Date.now() + pending.seconds * 1000;
  const left = h("strong", {}, String(pending.seconds));
  let timer = 0;
  const { close } = openDialog({
    title: t("firewall.confirm_title"),
    body: h("div", {}, h("p", {}, t("firewall.confirm_text")), h("p", { class: "fw-count", role: "timer" }, left, " s")),
    actions: [
      { label: t("firewall.keep"), kind: "primary", run: () => keep(pending.id, end) },
      { label: t("firewall.revert"), run: () => api.revertFirewall() },
    ],
    onClose: () => {
      clearInterval(timer);
      waitingFor = null;
      reload();
    },
  });
  timer = setInterval(() => {
    const seconds = Math.ceil((end - Date.now()) / 1000);
    left.textContent = String(Math.max(0, seconds));
    // the service looks every two seconds: the old rules are back a little after the end
    if (seconds <= -4) {
      toast(t("firewall.too_late"), "error");
      close();
    }
  }, 500);
}

async function run(work, reload) {
  try {
    await work();
  } catch (e) {
    toast(e.message, "error");
  }
  reload();
}

async function apply(reload) {
  try {
    waitingDialog(await api.applyFirewall(), reload);
  } catch (e) {
    toast(e.message, "error");
    reload();
  }
}

function offDialog(reload) {
  openDialog({
    title: t("firewall.off_title"),
    body: h("p", {}, t("firewall.off_text")),
    actions: [{ label: t("firewall.turn_off"), kind: "danger", run: async () => {
      await api.stopFirewall();
      reload();
    } }],
  });
}

async function showText() {
  try {
    const { text } = await api.firewallText();
    openDialog({ title: t("firewall.text"), body: h("pre", { class: "conf" }, text), actions: [] });
  } catch (e) {
    toast(e.message, "error");
  }
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const manage = can("firewall.manage");
  const { rules, services } = data;
  if (!rules.some((r) => r.id === selectedId)) selectedId = null;
  const selected = rules.find((r) => r.id === selectedId) || null;
  const at = rules.indexOf(selected);
  const remove = (r) => run(() => api.removeFirewallRule(r.id), reload);
  const move = (r, up) => run(() => api.moveFirewallRule(r.id, up), reload);
  const turn = (r) => run(() => api.saveFirewallRule({ ...r, enabled: !r.enabled }), reload);
  if (data.pending && manage) setTimeout(() => waitingDialog(data.pending, reload), 0);
  const state = data.pending ? t("firewall.waiting") : data.on ? t("firewall.on") : t("firewall.off");
  root.append(...[
    pageBar(
      t("firewall.title"),
      data.on
        ? button(t("firewall.turn_off"), { iconName: "power", disabled: !manage, onClick: () => offDialog(reload) })
        : button(t("firewall.turn_on"), { iconName: "power", kind: "primary", disabled: !manage || !data.installed, onClick: () => apply(reload) }),
      data.on ? button(t("firewall.apply"), { iconName: "check", kind: data.changed ? "primary" : "", disabled: !manage || !data.changed, onClick: () => apply(reload) }) : null,
      button(t("app.add"), { iconName: "plus", disabled: !manage, onClick: () => ruleDialog(null, data, reload) }),
      button(t("firewall.edit"), { iconName: "rename", disabled: !(manage && selected), onClick: () => ruleDialog(selected, data, reload) }),
      button(t("firewall.up"), { iconName: "up", disabled: !(manage && selected && at > 0), onClick: () => move(selected, true) }),
      button(t("firewall.down"), { iconName: "down", disabled: !(manage && selected && at < rules.length - 1), onClick: () => move(selected, false) }),
      button(t("app.remove"), { iconName: "trash", disabled: !(manage && selected), onClick: () => remove(selected) }),
      button(t("firewall.settings"), { iconName: "gear", disabled: !manage, onClick: () => settingsDialog(data, reload) }),
      button(t("firewall.text"), { iconName: "filetext", onClick: showText }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
    data.installed ? null : notice("warn", t("firewall.not_installed"), can("settings.manage") ? h("p", {}, button(t("services.install"), { iconName: "plus", onClick: () => run(async () => {
      await api.serviceAct("nftables", "install");
      toast(t("services.started"));
    }, reload) })) : null),
    data.on && data.changed && !data.pending ? notice("warn", t("firewall.changed")) : null,
    h(
      "div",
      { class: "page-props" },
      properties([
        [t("firewall.state"), h("strong", {}, state)],
        [t("firewall.always"), `${data.always} (${t("firewall.private")})`],
        [t("firewall.lan"), data.lan.join(", ") || t("app.unknown")],
        data.vpn ? ["WireGuard", `${data.vpn}/udp (${t("firewall.any")})`] : null,
        [t("firewall.refused"), t(data.refuse === "drop" ? "firewall.drop" : "firewall.reject")],
        data.ban_minutes ? [t("firewall.ban"), String(data.ban_minutes)] : null,
      ]),
    ),
    grid(
      [
        { title: t("firewall.action"), cell: (r) => h("span", { class: r.action === "allow" ? "strong" : "strong bad" }, icon(r.action === "allow" ? "check" : "block"), t(r.action === "allow" ? "firewall.allow" : "firewall.deny"), r.enabled ? null : h("span", { class: "state off" }, t("firewall.rule_off"))) },
        { title: t("firewall.service"), cell: (r) => subject(r, services) },
        { title: t("firewall.ports"), cell: (r) => (r.service ? (services.find((s) => s.id === r.service) || {}).ports || "–" : r.ports) },
        { title: t("firewall.source"), cell: (r) => sourceText(r.source) },
        { title: t("firewall.note"), cell: (r) => r.label },
      ],
      rules,
      {
        empty: t("firewall.none"),
        label: t("firewall.title"),
        onSelect: (r) => {
          selectedId = r.id;
          reload();
        },
        isSelected: (r) => r.id === selectedId,
        menu: (r) => [
          { label: t("firewall.edit"), iconName: "rename", disabled: !manage, reason: t("app.not_allowed"), onClick: () => ruleDialog(r, data, reload) },
          { label: r.enabled ? t("firewall.rule_disable") : t("firewall.rule_enable"), iconName: "power", disabled: !manage, reason: t("app.not_allowed"), onClick: () => turn(r) },
          { label: t("firewall.up"), iconName: "up", disabled: !manage || rules.indexOf(r) === 0, onClick: () => move(r, true) },
          { label: t("firewall.down"), iconName: "down", disabled: !manage || rules.indexOf(r) === rules.length - 1, onClick: () => move(r, false) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage, reason: t("app.not_allowed"), onClick: () => remove(r) },
        ],
      },
    ),
  ].filter(Boolean));
  if (data.banned.length) {
    root.append(
      grid(
        [
          { title: t("firewall.banned"), cell: (ip) => ip },
          { title: "", cell: (ip) => button(t("firewall.unban"), { disabled: !manage, onClick: () => run(() => api.unbanAddress(ip), reload) }) },
        ],
        data.banned,
        { label: t("firewall.banned") },
      ),
    );
  }
  return root;
}
