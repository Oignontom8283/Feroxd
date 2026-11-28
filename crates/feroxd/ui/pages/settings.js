// Settings page: what the configuration says (read only, it is a file), Samba, what Feroxd protects, and the
// administrator password.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, notice, pageBar, button, toast } from "../components.js";
import { can } from "../perm.js";

export async function load() {
  const [settings, samba, updates] = await Promise.all([api.settings(), api.samba(), can("updates.view") ? api.updates().catch(() => null) : Promise.resolve(null)]);
  return { settings, samba, updates };
}

function configPanel(info, version) {
  const s = info.settings;
  return panel(
    t("settings.feroxd"),
    properties([
      [t("dash.version"), version],
      [t("settings.file"), h("code", {}, s.config_file)],
      [t("settings.bind"), h("code", {}, s.bind)],
      [t("settings.auth"), s.auth === "none" ? t("settings.auth.none") : t("settings.auth.password")],
      [t("settings.session"), t("settings.hours", { n: s.session_hours })],
      [t("settings.password_length"), t("settings.characters", { min: s.password_min_length, max: s.password_max_length })],
      [t("settings.login_limits"), t("settings.login_limits_value", { address: s.login_failures_per_address, total: s.login_failures_total })],
      [t("settings.https"), s.cert ? h("code", {}, s.cert) : t("settings.https_off")],
      [t("settings.log_dir"), h("code", {}, s.log_dir)],
      [t("settings.log_retention"), s.log_retention_days ? t("settings.days", { n: s.log_retention_days }) : t("settings.unlimited")],
      [t("settings.log_size"), s.log_max_megabytes ? t("settings.megabytes", { n: s.log_max_megabytes }) : t("settings.unlimited")],
    ]),
    h("p", { class: "muted small" }, t("settings.edit_hint")),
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
      h("div", { class: "col" }, configPanel(data.settings, data.settings.version)),
      h("div", { class: "col" }, sambaPanel(data.samba), updatesPanel(data.updates, reload)),
    ),
  );
  return root;
}
