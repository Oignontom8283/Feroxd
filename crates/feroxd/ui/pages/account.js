// My account: who I am, what I may do, and my password.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, field, button, toast, pageBar } from "../components.js";
import { passwordLimits, permissionCatalog } from "../perm.js";
import { keysEditor } from "../sshkeys.js";

export async function load() {
  const [me, health] = await Promise.all([api.me(), api.health()]);
  return { me, health };
}

function describe(permission) {
  const known = permissionCatalog().some((p) => p.id === permission);
  const key = `perm.${permission}`;
  return known || permission === "*" ? t(key) : permission;
}

function passwordPanel() {
  const current = h("input", { id: "own-current", type: "password", autocomplete: "current-password" });
  const first = h("input", { id: "own-new", type: "password", autocomplete: "new-password", "aria-describedby": "own-new-help" });
  const second = h("input", { id: "own-repeat", type: "password", autocomplete: "new-password" });
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const submit = button(t("account.password.change"), { kind: "primary" });
  submit.type = "submit";
  const form = h(
    "form",
    {
      class: "inline-form",
      onsubmit: async (event) => {
        event.preventDefault();
        error.hidden = true;
        if (first.value !== second.value) {
          error.textContent = t("account.password.differ");
          error.hidden = false;
          return;
        }
        submit.disabled = true;
        try {
          await api.changeOwnPassword(current.value, first.value);
          current.value = "";
          first.value = "";
          second.value = "";
          toast(t("account.password.changed"));
        } catch (e) {
          error.textContent = e.message;
          error.hidden = false;
        }
        submit.disabled = false;
      },
    },
    field("own-current", t("account.password.current"), current),
    field("own-new", t("account.password.new"), first, t("account.password.help", passwordLimits())),
    field("own-repeat", t("account.password.repeat"), second),
    error,
    h("div", { class: "form-actions" }, submit),
  );
  return panel(t("account.password"), form);
}

export function render({ me, health }) {
  const root = h("div", { class: "page" }, pageBar(t("account.title")));
  const perms = me.permissions.length
    ? h("ul", { class: "plain" }, me.permissions.map((p) => h("li", {}, describe(p))))
    : h("span", { class: "muted" }, t("account.no_permissions"));
  root.append(
    h(
      "div",
      { class: "cols" },
      h(
        "div",
        { class: "col" },
        panel(
          t("account.title"),
          properties([
            [t("account.user"), h("strong", {}, me.user)],
            [t("account.role"), me.admin ? t("account.role.admin") : t("account.role.user")],
            [t("account.permissions"), perms],
          ]),
        ),
      ),
      h(
        "div",
        { class: "col" },
        health.auth === "none" ? panel(t("account.password"), h("p", { class: "muted" }, t("account.password.none"))) : passwordPanel(),
        me.sftp ? panel(t("keys.title"), keysEditor({ load: api.ownKeys, save: api.setOwnKeys })) : null,
      ),
    ),
  );
  return root;
}
