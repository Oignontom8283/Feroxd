// Settings page: the settings of the configuration file, changed in place (they are written into the file, comments
// kept), Samba, and the automatic updates.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, notice, pageBar, button, toast, field, openDialog } from "../components.js";
import { can } from "../perm.js";

export async function load() {
  const [settings, samba, updates] = await Promise.all([api.settings(), api.samba(), can("updates.view") ? api.updates().catch(() => null) : Promise.resolve(null)]);
  return { settings, samba, updates };
}

/** The settings that can be changed, as the form shows them: [key, kind, label, help]. */
const FIELDS = [
  ["bind", "text", "settings.bind", "settings.h.bind"],
  ["web", "bool", "settings.web", "settings.h.web"],
  ["session_hours", "number", "settings.session_h", "settings.h.session"],
  ["password_min_length", "number", "settings.pw_min", "settings.h.pw"],
  ["password_max_length", "number", "settings.pw_max", "settings.h.pw"],
  ["login_failures_per_address", "number", "settings.fail_address", "settings.h.fail"],
  ["login_failures_total", "number", "settings.fail_total", "settings.h.fail"],
  ["log_dir", "text", "settings.log_dir", ""],
  ["log_retention_days", "number", "settings.log_days", "settings.h.zero"],
  ["log_max_megabytes", "number", "settings.log_mb", "settings.h.zero"],
  ["state_dir", "text", "settings.state_dir", ""],
  ["updates.enabled", "bool", "updates.enabled", ""],
  ["updates.interval_days", "number", "settings.upd_days", ""],
  ["updates.hour", "number", "settings.upd_hour", "settings.h.hour"],
  ["updates.command", "list", "settings.upd_command", "settings.h.command"],
];

function valueOf(settings, key) {
  const dot = key.indexOf(".");
  const [a, b] = dot < 0 ? [key, null] : [key.slice(0, dot), key.slice(dot + 1)];
  return b ? (settings[a] || {})[b] : settings[a];
}

function configPanel(info, reload) {
  const s = info.settings;
  const editable = can("settings.manage");
  const inputs = new Map();
  // a setting the server does not show is not offered: an empty box would write a wrong value
  const rows = FIELDS.filter(([key]) => (info.editable || []).includes(key) && valueOf(s, key) !== undefined).map(([key, kind, label, help]) => {
    const id = `set-${key.replaceAll(".", "-")}`;
    const now = valueOf(s, key);
    let input;
    if (kind === "bool") {
      input = h("input", { id, type: "checkbox" });
      input.checked = Boolean(now);
    } else {
      input = h("input", { id, type: kind === "number" ? "number" : "text", autocomplete: "off", spellcheck: "false" });
      input.value = kind === "list" ? (now || []).join(" ") : now ?? "";
    }
    input.disabled = !editable;
    inputs.set(key, { input, kind, now });
    const restart = (info.restart_needed || []).includes(key);
    return field(id, t(label), h("span", {}, input, restart ? h("span", { class: "state warn small" }, " ", t("settings.after_restart")) : null), help ? t(help) : "");
  });
  const save = button(t("settings.save"), {
    kind: "primary",
    disabled: !editable,
    onClick: async () => {
      const changes = {};
      for (const [key, { input, kind, now }] of inputs) {
        let value;
        if (kind === "bool") value = input.checked;
        else if (kind === "number") value = Number(input.value);
        else if (kind === "list") value = input.value.trim() ? input.value.trim().split(/\s+/) : [];
        else value = input.value.trim();
        const same = kind === "list" ? JSON.stringify(value) === JSON.stringify(now || []) : value === now;
        if (!same) changes[key] = value;
      }
      if (!Object.keys(changes).length) return toast(t("settings.nothing"));
      const send = async () => {
        const answer = await api.changeSettings(changes);
        toast(answer.warning || t("settings.saved"), answer.warning ? "error" : "ok");
        reload();
      };
      if (changes.web === false) {
        // without the web interface, only the command line on the machine can turn it back on
        openDialog({
          title: t("settings.web_off_title"),
          body: notice("warn", "", t("settings.web_off_text", { file: s.config_file })),
          actions: [{ label: t("settings.web_off_ok"), kind: "danger", run: send }],
        });
        return undefined;
      }
      save.disabled = true;
      try {
        await send();
      } catch (e) {
        toast(e.message, "error");
        save.disabled = false;
      }
      return undefined;
    },
  });
  return panel(
    t("settings.feroxd"),
    properties([
      [t("dash.version"), info.version],
      [t("settings.file"), h("code", {}, s.config_file)],
      [t("settings.auth"), s.auth === "none" ? t("settings.auth.none") : t("settings.auth.password")],
      [t("settings.https"), s.cert ? h("code", {}, s.cert) : t("settings.https_off")],
    ]),
    h("form", { class: "settings-form", onsubmit: (e) => e.preventDefault() }, ...rows),
    editable ? h("p", {}, save) : null,
    h("p", { class: "muted small" }, t(editable ? "settings.edit_hint2" : "settings.edit_hint")),
  );
}

function sambaPanel(samba) {
  const st = samba.status;
  return panel(
    t("settings.samba"),
    st.installed
      ? properties([
          [t("settings.samba.version"), st.version || t("app.unknown")],
          [t("settings.samba.support"), st.explanation],
          [t("settings.samba.config"), h("code", {}, st.config_file)],
          [t("settings.samba.include"), `${st.include_enabled ? t("settings.samba.included") : t("settings.samba.not_included")} (${st.include_file})`],
        ])
      : h("p", { class: "muted" }, t("shares.not_installed")),
  );
}

function updatesPanel(updates, reload) {
  if (!updates) return null;
  const last = updates.last;
  const run = button(t("updates.run"), { iconName: "refresh", disabled: !(can("updates.manage") && updates.capable) || updates.running });
  run.addEventListener("click", async () => {
    run.disabled = true;
    try {
      await api.runUpdate();
      toast(t("updates.started"));
    } catch (e) {
      toast(e.message, "error");
    }
    setTimeout(reload, 1500);
  });
  return panel(
    t("updates.title"),
    properties([
      [t("updates.enabled"), updates.enabled ? t("updates.on") : t("updates.off")],
      [t("updates.method"), updates.command.length ? `${t("updates.method.command")}: ${updates.command.join(" ")}` : t("updates.method.apt")],
      [t("updates.capable"), updates.capable ? t("updates.can") : updates.problem],
      [t("updates.every"), t("updates.every_value", { n: updates.interval_days, hour: String(updates.hour).padStart(2, "0") })],
      [t("updates.last"), last ? `${new Date(last.time * 1000).toLocaleString()} – ${last.ok ? t("updates.ok") : t("updates.failed")}: ${last.summary}` : t("updates.never")],
    ]),
    updates.running ? h("p", { class: "muted" }, t("updates.running")) : null,
    h("p", {}, run),
    h("p", { class: "muted small" }, t("updates.hint")),
  );
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" }, pageBar(t("settings.title")));
  if (data.samba.status.support === "refused" || data.samba.status.support === "unknown") {
    root.append(notice("warn", "", data.samba.status.explanation));
  }
  root.append(
    h(
      "div",
      { class: "cols" },
      h("div", { class: "col" }, configPanel(data.settings, reload)),
      h("div", { class: "col" }, sambaPanel(data.samba), updatesPanel(data.updates, reload)),
    ),
  );
  return root;
}
