// Settings page: what the configuration says (read only, it is a file), Samba, what Feroxd protects, and the
// administrator password.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, grid, field, button, toast, notice, pageBar } from "../components.js";

export async function load() {
  const [settings, samba, summary] = await Promise.all([api.settings(), api.samba(), api.summary()]);
  return { settings, samba, summary };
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

function protectionPanel(summary) {
  return panel(
    t("dash.places"),
    grid(
      [
        { title: t("shares.path"), cell: (p) => h("code", {}, p.path) },
        { title: t("journal.message"), cell: (p) => p.reason },
      ],
      summary.protected_places,
    ),
  );
}

function passwordPanel(info) {
  if (info.settings.auth === "none") return panel(t("settings.password.title"), h("p", { class: "muted" }, t("settings.password.none")));
  const first = h("input", { id: "pw1", type: "password", autocomplete: "new-password" });
  const second = h("input", { id: "pw2", type: "password", autocomplete: "new-password" });
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const submit = button(t("settings.password.change"), { kind: "primary" });
  const form = h(
    "form",
    {
      class: "inline-form",
      onsubmit: async (event) => {
        event.preventDefault();
        error.hidden = true;
        if (first.value !== second.value) {
          error.textContent = t("settings.password.differ");
          error.hidden = false;
          return;
        }
        submit.disabled = true;
        try {
          await api.changePassword(first.value);
          first.value = "";
          second.value = "";
          toast(t("settings.password.changed"));
        } catch (e) {
          error.textContent = e.message;
          error.hidden = false;
        }
        submit.disabled = false;
      },
    },
    field("pw1", t("settings.password.new"), first, t("settings.password.help")),
    field("pw2", t("settings.password.repeat"), second),
    error,
    h("div", { class: "form-actions" }, submit),
  );
  submit.type = "submit";
  return panel(t("settings.password.title"), form);
}

export function render(data) {
  const root = h("div", { class: "page" }, pageBar(t("settings.title")));
  if (data.samba.status.support === "refused" || data.samba.status.support === "unknown") {
    root.append(notice("warn", "", data.samba.status.explanation));
  }
  root.append(
    h(
      "div",
      { class: "cols" },
      h("div", { class: "col" }, configPanel(data.settings, data.settings.version), passwordPanel(data.settings)),
      h("div", { class: "col" }, sambaPanel(data.samba), protectionPanel(data.summary)),
    ),
  );
  return root;
}
