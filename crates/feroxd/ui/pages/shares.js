// Shares page: what Samba serves, and adding or removing the shares Feroxd manages.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, badge, field, checkbox, openDialog, toast } from "../components.js";

export async function load() {
  const [samba, summary] = await Promise.all([api.samba(), api.summary()]);
  return { samba, summary };
}

/** Folders worth suggesting: where something is mounted. */
function suggestions(summary) {
  const found = new Set();
  for (const disk of summary.disks) {
    disk.mounted_at.forEach((m) => found.add(m));
    disk.partitions.forEach((p) => p.mounted_at.forEach((m) => found.add(m)));
  }
  return [...found].filter((m) => m !== "/").sort();
}

function splitUsers(text) {
  return text.split(/[\s,]+/).filter(Boolean);
}

function accessOf(share) {
  const parts = [share.read_only ? t("shares.read_only") : t("shares.read_write")];
  if (share.guest_ok) parts.push(t("shares.guest"));
  return parts.join(", ");
}

function addDialog(data, reload) {
  const cautious = data.samba.status.support === "cautious";
  const name = h("input", { id: "f-name", type: "text", maxlength: "80", autocomplete: "off", required: true, "aria-describedby": "f-name-help" });
  const path = h("input", { id: "f-path", type: "text", list: "f-path-list", autocomplete: "off", required: true, placeholder: "/srv/photos", "aria-describedby": "f-path-help" });
  const list = h("datalist", { id: "f-path-list" }, suggestions(data.summary).map((m) => h("option", { value: m })));
  const comment = h("input", { id: "f-comment", type: "text", maxlength: "200", autocomplete: "off" });
  const users = h("input", { id: "f-users", type: "text", autocomplete: "off", "aria-describedby": "f-users-help" });
  const readOnly = checkbox("f-readonly", t("shares.f.read_only"), false);
  const guest = checkbox("f-guest", t("shares.f.guest"), false);
  const confirm = cautious ? checkbox("f-confirm", t("shares.f.confirm"), false) : null;

  const body = h(
    "form",
    { class: "form", onsubmit: (e) => e.preventDefault() },
    field("f-name", t("shares.f.name"), name, t("shares.f.name_help")),
    field("f-path", t("shares.f.path"), h("span", {}, path, list), t("shares.f.path_help")),
    field("f-comment", t("shares.f.comment"), comment),
    field("f-users", t("shares.f.users"), users, t("shares.f.users_help")),
    readOnly.row,
    guest.row,
    confirm ? confirm.row : null,
  );

  openDialog({
    title: t("shares.add"),
    body,
    actions: [
      {
        label: t("shares.create"),
        kind: "primary",
        run: async () => {
          const shareName = name.value.trim();
          await api.addShare({
            name: shareName,
            path: path.value.trim(),
            comment: comment.value.trim() || null,
            read_only: readOnly.input.checked,
            guest_ok: guest.input.checked,
            valid_users: splitUsers(users.value),
            confirm: confirm ? confirm.input.checked : false,
          });
          toast(t("shares.created", { name: shareName }));
          reload();
        },
      },
    ],
  });
}

function removeDialog(share, cautious, reload) {
  const confirm = cautious ? checkbox("r-confirm", t("shares.f.confirm"), false) : null;
  openDialog({
    title: t("shares.remove_title", { name: share.name }),
    body: h("div", {}, h("p", {}, t("shares.remove_text", { path: share.path })), confirm ? confirm.row : null),
    actions: [
      {
        label: t("app.remove"),
        kind: "danger",
        run: async () => {
          await api.removeShare(share.name, confirm ? confirm.input.checked : false);
          toast(t("shares.removed", { name: share.name }));
          reload();
        },
      },
    ],
  });
}

function prepareNotice(status, reload) {
  const cautious = status.support === "cautious";
  const confirm = cautious ? checkbox("e-confirm", t("shares.f.confirm"), false) : null;
  const button = h("button", { type: "button", class: "btn primary" }, t("shares.prepare"));
  button.addEventListener("click", async () => {
    button.disabled = true;
    try {
      await api.enableSamba(confirm ? confirm.input.checked : false);
      toast(t("shares.prepared"));
      reload();
    } catch (e) {
      toast(e.message, "error");
      button.disabled = false;
    }
  });
  return notice(
    "warn",
    t("shares.prepare_title"),
    h("p", {}, t("shares.prepare_text", { file: status.include_file, config: status.config_file })),
    confirm ? confirm.row : null,
    h("p", {}, button),
  );
}

export function render(data, { reload }) {
  const { samba } = data;
  const status = samba.status;
  const root = h("div", { class: "page" });
  const toolbar = h("div", { class: "toolbar" }, h("h2", {}, t("shares.title")));
  root.append(toolbar);

  if (!status.installed) {
    root.append(notice("warn", "", t("shares.not_installed")));
    return root;
  }
  if (status.support !== "full") {
    root.append(
      notice(status.support === "cautious" ? "warn" : "error", "", t("shares.support", { explanation: status.explanation })),
    );
  }
  if (samba.shares === null) {
    root.append(notice("error", "", t("shares.unreadable", { error: samba.error || t("err.generic") })));
    return root;
  }
  const canChange = status.support === "full" || status.support === "cautious";
  if (canChange && !status.include_enabled) root.append(prepareNotice(status, reload));

  const add = h("button", { type: "button", class: "btn primary", disabled: !(canChange && status.include_enabled) }, icon("plus"), t("shares.add"));
  add.addEventListener("click", () => addDialog(data, reload));
  toolbar.append(add);

  if (!samba.shares.length) {
    root.append(h("p", { class: "muted" }, t("shares.none")));
    return root;
  }

  const rows = samba.shares.map((s) =>
    h(
      "tr",
      {},
      h("th", { scope: "row" }, s.name, s.comment ? h("div", { class: "muted small" }, s.comment) : null),
      h("td", {}, h("code", {}, s.path)),
      h("td", {}, accessOf(s)),
      h("td", {}, s.valid_users.length ? s.valid_users.join(", ") : t("shares.everyone")),
      h(
        "td",
        { class: "actions" },
        s.managed
          ? h(
              "button",
              { type: "button", class: "btn small danger-text", onclick: () => removeDialog(s, status.support === "cautious", reload), "aria-label": `${t("app.remove")} ${s.name}` },
              icon("trash"),
              t("app.remove"),
            )
          : badge("neutral", "smb.conf", "lock"),
      ),
    ),
  );
  root.append(
    h(
      "div",
      { class: "table-wrap" },
      h(
        "table",
        { class: "table" },
        h("thead", {}, h("tr", {}, h("th", {}, t("shares.name")), h("th", {}, t("shares.path")), h("th", {}, t("shares.access")), h("th", {}, t("shares.users")), h("th", {}))),
        h("tbody", {}, rows),
      ),
    ),
    h("p", { class: "muted small" }, t("shares.in_smb_conf")),
  );
  return root;
}
