// Shares page: a toolbar (Add, Remove, Reload) above the grid of the shares Samba serves.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, field, checkbox, openDialog, toast, button, grid, pageBar, accessPicker } from "../components.js";
import { can } from "../perm.js";

let selectedName = null;

export async function load() {
  // the folders worth suggesting come from the summary, which not everybody may see
  const [samba, summary, accounts] = await Promise.all([api.samba(), api.summary().catch(() => null), api.accounts().catch(() => null)]);
  return { samba, summary, accounts };
}

/** Folders worth suggesting: where something is mounted. */
function suggestions(summary) {
  const found = new Set();
  if (!summary) return [];
  for (const disk of summary.disks) {
    disk.mounted_at.forEach((m) => found.add(m));
    disk.partitions.forEach((p) => p.mounted_at.forEach((m) => found.add(m)));
  }
  return [...found].filter((m) => m !== "/").sort();
}

function pickerLabels() {
  return {
    help: t("shares.f.access_help"),
    other: t("shares.f.other"),
    otherHelp: t("shares.f.other_help"),
    nobody: t("shares.f.mode_nobody"),
    everyone: t("shares.f.mode_everyone"),
    users: t("shares.f.mode_users"),
  };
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
  const access = accessPicker(data.accounts, { everyone: false, users: [] }, pickerLabels());
  const readOnly = checkbox("f-readonly", t("shares.f.read_only"), false);
  const guest = checkbox("f-guest", t("shares.f.guest"), false);
  const confirm = cautious ? checkbox("f-confirm", t("shares.f.confirm"), false) : null;

  const body = h(
    "form",
    { onsubmit: (e) => e.preventDefault() },
    field("f-name", t("shares.f.name"), name, t("shares.f.name_help")),
    field("f-path", t("shares.f.path"), h("span", {}, path, list), t("shares.f.path_help")),
    field("f-comment", t("shares.f.comment"), comment),
    field("f-access", t("shares.f.access_mode"), access.node),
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
            ...access.value(),
            confirm: confirm ? confirm.input.checked : false,
          });
          selectedName = shareName;
          toast(t("shares.created", { name: shareName }));
          reload();
        },
      },
    ],
  });
}

function editDialog(share, data, cautious, reload) {
  const comment = h("input", { id: "e-comment", type: "text", maxlength: "200", autocomplete: "off" });
  comment.value = share.comment || "";
  const access = accessPicker(data.accounts, { everyone: share.everyone, users: share.valid_users }, pickerLabels());
  const readOnly = checkbox("e-readonly", t("shares.f.read_only"), share.read_only);
  const guest = checkbox("e-guest", t("shares.f.guest"), share.guest_ok);
  const confirm = cautious ? checkbox("e-confirm", t("shares.f.confirm"), false) : null;
  openDialog({
    title: t("shares.edit_title", { name: share.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      field("e-comment", t("shares.f.comment"), comment),
      field("e-access", t("shares.f.access_mode"), access.node),
      readOnly.row,
      guest.row,
      confirm ? confirm.row : null,
    ),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          await api.updateShare(share.name, {
            comment: comment.value.trim(),
            read_only: readOnly.input.checked,
            guest_ok: guest.input.checked,
            ...access.value(),
            confirm: confirm ? confirm.input.checked : false,
          });
          toast(t("shares.saved", { name: share.name }));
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
          selectedName = null;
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
  const run = button(t("shares.prepare"), { kind: "primary" });
  run.addEventListener("click", async () => {
    run.disabled = true;
    try {
      await api.enableSamba(confirm ? confirm.input.checked : false);
      toast(t("shares.prepared"));
      reload();
    } catch (e) {
      toast(e.message, "error");
      run.disabled = false;
    }
  });
  return notice(
    "warn",
    t("shares.prepare_title"),
    h("p", {}, t("shares.prepare_text", { file: status.include_file, config: status.config_file })),
    confirm ? confirm.row : null,
    h("p", {}, run),
  );
}

export function render(data, { reload }) {
  const { samba } = data;
  const status = samba.status;
  const root = h("div", { class: "page" });

  const canChange = status.installed && (status.support === "full" || status.support === "cautious");
  const ready = canChange && status.include_enabled && samba.shares !== null && can("shares.manage");
  const shares = samba.shares || [];
  if (!shares.some((s) => s.name === selectedName)) selectedName = null;
  const selected = shares.find((s) => s.name === selectedName) || null;
  const cautious = status.support === "cautious";

  const add = button(t("app.add"), { iconName: "plus", disabled: !ready, onClick: () => addDialog(data, reload) });
  const canEdit = ready && selected && selected.managed;
  const edit = button(t("shares.edit"), { iconName: "gear", disabled: !canEdit, onClick: () => editDialog(selected, data, cautious, reload) });
  const remove = button(t("app.remove"), {
    iconName: "trash",
    disabled: !(ready && selected && selected.managed),
    onClick: () => removeDialog(selected, cautious, reload),
  });
  root.append(pageBar(t("shares.title"), add, edit, remove, button(t("app.reload"), { iconName: "refresh", onClick: reload })));

  if (!status.installed) {
    root.append(notice("warn", "", t("shares.not_installed")));
    return root;
  }
  if (status.support !== "full") {
    root.append(notice(status.support === "cautious" ? "warn" : "error", "", t("shares.support", { explanation: status.explanation })));
  }
  if (samba.shares === null) {
    root.append(notice("error", "", t("shares.unreadable", { error: samba.error || t("err.generic") })));
    return root;
  }
  if (canChange && !status.include_enabled) root.append(prepareNotice(status, reload));

  const table = () =>
    grid(
      [
        {
          title: t("shares.name"),
          cell: (s) => h("span", { class: "strong" }, icon("folder"), s.name),
        },
        { title: t("shares.path"), cell: (s) => h("code", {}, s.path) },
        { title: t("shares.access"), cell: (s) => accessOf(s) },
        { title: t("shares.users"), cell: (s) => (s.everyone ? t("shares.everyone_all") : s.valid_users.length && s.available ? s.valid_users.join(", ") : h("span", { class: "muted" }, t("shares.nobody"))) },
        { title: t("shares.comment"), cell: (s) => s.comment || "" },
        {
          title: t("shares.origin"),
          cell: (s) =>
            s.managed
              ? h("span", {}, t("shares.origin.feroxd"))
              : h("span", { class: "muted" }, icon("lock"), " ", t("shares.origin.smb")),
        },
      ],
      shares,
      {
        empty: t("shares.none"),
        onSelect: (s) => {
          selectedName = s.name;
          reload();
        },
        isSelected: (s) => s.name === selectedName,
      },
    );
  root.append(table());
  if (selected && !selected.managed) root.append(h("p", { class: "muted" }, t("shares.in_smb_conf")));
  return root;
}
