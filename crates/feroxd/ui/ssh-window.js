// An SSH connection in a floating window: the window with its settings, then the terminal of the interface (terminal.html)
// on a session that runs ssh. Passwords are typed in that terminal, and are not kept.

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { button, checkbox, field, openDialog, openFloating, toast } from "./components.js";
import { whoAmI } from "./perm.js";

const KEPT = "feroxd.ssh";

function readKept() {
  try {
    return JSON.parse(localStorage.getItem(KEPT)) || {};
  } catch {
    return {};
  }
}

/** Remembers the settings of a device in this browser (the hundred used last). */
function keep(id, settings) {
  const all = readKept();
  delete all[id];
  all[id] = settings;
  const entries = Object.entries(all).slice(-100);
  try {
    localStorage.setItem(KEPT, JSON.stringify(Object.fromEntries(entries)));
  } catch {
    // not remembered, the connection still opens
  }
}

const title = (s) => `${s.user}@${s.host}${s.port === 22 ? "" : `:${s.port}`}`;

/** Opens the window of a connection. */
export async function openSsh(settings) {
  const open = async () => (await api.openTerminal({ cols: 100, rows: 30, ssh: settings })).id;
  let id = await open();
  const frame = () => {
    const f = h("iframe", { class: "term-frame", src: `/terminal.html?session=${id}`, title: title(settings), allow: "clipboard-read; clipboard-write" });
    f.addEventListener("feroxd:ended", () => {
      id = null;
      again.disabled = false;
    });
    return f;
  };
  const again = button(t("devices.ssh.again"), {
    iconName: "refresh",
    disabled: true,
    onClick: async () => {
      again.disabled = true;
      try {
        id = await open();
        win.body.replaceChildren(frame());
      } catch (e) {
        again.disabled = false;
        toast(e.message, "error");
      }
    },
  });
  // the page is closed with the window open: the connection ends too
  const leave = () => id && fetch(`/api/terminal/${id}`, { method: "DELETE", credentials: "same-origin", keepalive: true });
  window.addEventListener("pagehide", leave);
  const win = openFloating({
    title: title(settings),
    body: frame(),
    tools: again,
    width: 820,
    height: 520,
    onClose: () => {
      window.removeEventListener("pagehide", leave);
      if (id) api.closeTerminal(id).catch(() => {});
      id = null;
    },
  });
  win.win.classList.add("term-win");
}

/** Asks for the settings of the connection to a device, then opens it. */
export async function sshDialog(device) {
  const keys = await api.sshKeyNames().catch(() => []);
  const me = whoAmI();
  const kept = readKept()[device.id] || {};
  const was = { port: 22, identity: "default", user: me.admin ? "root" : me.user, host: device.ips[0] || device.hostname, ...kept, options: { connect_timeout: 10, keep_alive: 30, host_key: "accept-new", ...kept.options } };
  // the address of a device can change: the one it has now, unless another was typed
  if (kept.host && kept.known_as && !device.ips.includes(kept.host) && kept.known_as === kept.host) was.host = device.ips[0] || kept.host;
  const o = was.options;
  const text = (id, value, more = {}) => h("input", { id, type: "text", value: value ?? "", autocomplete: "off", autocapitalize: "none", spellcheck: "false", ...more });
  const number = (id, value, min, max) => h("input", { id, type: "number", class: "num-input", min: String(min), max: String(max), value: String(value) });
  const choice = (id, list, value) => {
    const s = h("select", { id }, list.map(([v, label]) => h("option", { value: v }, label)));
    s.value = list.some(([v]) => v === value) ? value : list[0][0];
    return s;
  };
  const hosts = h("datalist", { id: "ssh-hosts" }, [...device.ips, device.hostname].filter(Boolean).map((v) => h("option", { value: v })));
  const host = text("ssh-host", was.host, { list: "ssh-hosts" });
  const port = number("ssh-port", was.port, 1, 65535);
  const user = text("ssh-user", was.user);
  const identity = choice("ssh-identity", [["default", t("devices.ssh.id.default")], ["password", t("devices.ssh.id.password")], ...keys.map((k) => [k, k])], was.identity);
  const jump = text("ssh-jump", was.jump, { placeholder: "user@host:22" });
  const hostKey = choice("ssh-hostkey", [["accept-new", t("devices.ssh.hk.accept")], ["ask", t("devices.ssh.hk.ask")], ["yes", t("devices.ssh.hk.yes")]], o.host_key);
  const wait = number("ssh-wait", o.connect_timeout, 1, 300);
  const alive = number("ssh-alive", o.keep_alive, 0, 3600);
  const compression = checkbox("ssh-compression", t("devices.ssh.compression"), Boolean(o.compression));
  const agent = checkbox("ssh-agent", t("devices.ssh.agent"), Boolean(o.forward_agent));
  const local = h("input", { id: "ssh-local", type: "number", class: "num-input", min: "1024", max: "65535", value: o.forward ? String(o.forward.local) : "" });
  const to = text("ssh-to", o.forward ? `${o.forward.host}:${o.forward.port}` : "", { placeholder: "127.0.0.1:80" });
  const forward = () => {
    if (!local.value && !to.value.trim()) return null;
    const at = to.value.trim().lastIndexOf(":");
    return { local: Number(local.value), host: to.value.trim().slice(0, Math.max(at, 0)).replace(/^\[|\]$/g, ""), port: Number(to.value.trim().slice(at + 1)) || 0 };
  };
  const dialog = openDialog({
    title: t("devices.ssh.title"),
    body: h(
      "div",
      {},
      hosts,
      field("ssh-host", t("devices.ssh.host"), host),
      field("ssh-port", t("devices.ssh.port"), port),
      field("ssh-user", t("devices.ssh.user"), user),
      field("ssh-identity", t("devices.ssh.identity"), identity),
      h(
        "details",
        { class: "more-options" },
        h("summary", {}, t("devices.ssh.more")),
        field("ssh-jump", t("devices.ssh.jump"), jump),
        field("ssh-hostkey", t("devices.ssh.hostkey"), hostKey),
        field("ssh-wait", t("devices.ssh.wait"), wait),
        field("ssh-alive", t("devices.ssh.alive"), alive),
        field("ssh-local", t("devices.ssh.local"), local),
        field("ssh-to", t("devices.ssh.to"), to),
        compression.row,
        agent.row,
      ),
    ),
    actions: [
      {
        label: t("devices.ssh.connect"),
        kind: "primary",
        run: async () => {
          const settings = {
            host: host.value.trim(),
            port: Number(port.value),
            user: user.value.trim(),
            identity: identity.value,
            jump: jump.value.trim() || null,
            options: { connect_timeout: Number(wait.value), keep_alive: Number(alive.value), host_key: hostKey.value, forward_agent: agent.input.checked, compression: compression.input.checked, forward: forward() },
          };
          await openSsh(settings);
          keep(device.id, { ...settings, known_as: device.ips.includes(settings.host) ? settings.host : null });
        },
      },
    ],
  });
  dialog.dialog.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && e.target.matches("input")) {
      e.preventDefault();
      dialog.dialog.querySelector("footer .btn.primary").click();
    }
  });
}
