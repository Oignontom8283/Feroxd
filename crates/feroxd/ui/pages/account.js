// My account: who I am, what I may do, and my password.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { panel, properties, field, button, toast, pageBar, openDialog } from "../components.js";
import { totpSetup, recoveryCodes } from "../totp.js";
import { passwordLimits, permissionCatalog } from "../perm.js";
import { keysEditor } from "../sshkeys.js";
import { appKeysPanel, rsyncKeyPanel, s3KeysPanel } from "../appkeys.js";
import { passwordGenerator } from "../passgen.js";

export async function load() {
  const [me, health] = await Promise.all([api.me(), api.health()]);
  const totp = health.auth === "password" ? await api.totpStatus().catch(() => null) : null;
  const rsync = health.auth === "none" ? null : await api.rsyncKey().catch(() => null);
  return { me, health, totp, rsync };
}

/** The one-time code of the account: set up, turned off, new recovery codes. */
function totpPanel(status, reload) {
  const askPassword = (title, label, run) => {
    const password = h("input", { id: "totp-pw", type: "password", autocomplete: "current-password" });
    openDialog({
      title,
      body: field("totp-pw", t("account.password.current"), password),
      actions: [{ label, kind: "primary", run: () => run(password.value) }],
    });
  };
  const setup = () => {
    const holder = openDialog({ title: t("totp.title"), body: h("div", {}), actions: [] });
    const body = holder.dialog.querySelector(".win-body");
    body.replaceChildren(
      totpSetup(() => {
        holder.close();
        reload();
      }),
    );
  };
  const off = () =>
    askPassword(t("totp.off"), t("totp.off"), async (pw) => {
      await api.totpDisable(pw);
      toast(t("totp.turned_off"));
      reload();
    });
  const again = () =>
    askPassword(t("totp.new_recovery"), t("totp.new_recovery"), async (pw) => {
      const answer = await api.totpRecovery(pw);
      setTimeout(() => openDialog({ title: t("totp.recovery_title"), body: recoveryCodes(answer.recovery), actions: [] }), 0);
      reload();
    });
  const state = status.enabled ? t("totp.state_on", { left: status.recovery_left }) : t("totp.state_off");
  return panel(
    t("totp.title"),
    properties([[t("totp.state"), state]]),
    h(
      "p",
      {},
      status.enabled ? button(t("totp.new_recovery"), { onClick: again }) : button(t("totp.setup"), { kind: "primary", onClick: setup }),
      " ",
      status.enabled ? button(t("totp.off"), { onClick: off, disabled: status.required }) : null,
    ),
  );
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
    h("div", { class: "frow" }, h("span", {}), h("div", { class: "fcontrol" }, passwordGenerator([first, second], passwordLimits()))),
    error,
    h("div", { class: "form-actions" }, submit),
  );
  return panel(t("account.password"), form);
}

export function render({ me, health, totp, rsync }, { reload }) {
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
        totp ? totpPanel(totp, reload) : null,
        health.auth === "none" ? null : appKeysPanel(),
        rsyncKeyPanel(rsync, reload),
        me.s3 ? s3KeysPanel() : null,
        me.sftp ? panel(t("keys.title"), keysEditor({ load: api.ownKeys, save: api.setOwnKeys })) : null,
      ),
    ),
  );
  return root;
}
