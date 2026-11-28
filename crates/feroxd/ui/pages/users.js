// Users page: the users and groups that can be given access to shares.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, field, checkbox, openDialog, toast, toolbar, button, grid, panel, pageBar } from "../components.js";

let selectedUser = null;
let selectedGroup = null;

export async function load() {
  const [accounts, samba] = await Promise.all([api.accounts(), api.samba()]);
  return { accounts, samba };
}

function confirmRow(cautious, id) {
  return cautious ? checkbox(id, t("shares.f.confirm"), false) : null;
}

function addUserDialog(accounts, cautious, reload) {
  const name = h("input", { id: "u-name", type: "text", maxlength: "32", autocomplete: "off", required: true, "aria-describedby": "u-name-help" });
  const first = h("input", { id: "u-pw1", type: "password", autocomplete: "new-password", "aria-describedby": "u-pw1-help" });
  const second = h("input", { id: "u-pw2", type: "password", autocomplete: "new-password" });
  const groups = accounts.groups.map((g, i) => ({ group: g, box: checkbox(`u-g${i}`, g.name, false) }));
  const confirm = confirmRow(cautious, "u-confirm");
  const body = h(
    "form",
    { onsubmit: (e) => e.preventDefault() },
    field("u-name", t("users.f.name"), name, t("users.f.name_help")),
    field("u-pw1", t("users.f.password"), first, t("users.f.password_help")),
    field("u-pw2", t("users.f.repeat"), second),
    groups.length ? h("div", {}, h("div", { class: "frow" }, h("span", {}, t("users.f.groups")), h("div", { class: "fcontrol" })), ...groups.map((g) => g.box.row)) : null,
    confirm ? confirm.row : null,
  );
  openDialog({
    title: t("users.add"),
    body,
    actions: [
      {
        label: t("users.create"),
        kind: "primary",
        run: async () => {
          if (first.value !== second.value) throw new Error(t("users.f.differ"));
          const userName = name.value.trim();
          await api.addUser({
            name: userName,
            password: first.value,
            groups: groups.filter((g) => g.box.input.checked).map((g) => g.group.name),
            confirm: confirm ? confirm.input.checked : false,
          });
          selectedUser = userName;
          toast(t("users.created", { name: userName }));
          reload();
        },
      },
    ],
  });
}

function passwordDialog(user, cautious, reload) {
  const first = h("input", { id: "p-pw1", type: "password", autocomplete: "new-password", "aria-describedby": "p-pw1-help" });
  const second = h("input", { id: "p-pw2", type: "password", autocomplete: "new-password" });
  const confirm = confirmRow(cautious, "p-confirm");
  openDialog({
    title: t("users.password_title", { name: user.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      field("p-pw1", t("users.f.password"), first, t("users.f.password_help")),
      field("p-pw2", t("users.f.repeat"), second),
      confirm ? confirm.row : null,
    ),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          if (first.value !== second.value) throw new Error(t("users.f.differ"));
          await api.setUserPassword(user.name, first.value, confirm ? confirm.input.checked : false);
          toast(t("users.password_changed", { name: user.name }));
        },
      },
    ],
  });
}

function removeUserDialog(user, cautious, reload) {
  const confirm = confirmRow(cautious, "ru-confirm");
  openDialog({
    title: t("users.remove_title", { name: user.name }),
    body: h("div", {}, h("p", {}, t("users.remove_text")), confirm ? confirm.row : null),
    actions: [
      {
        label: t("users.remove"),
        kind: "danger",
        run: async () => {
          await api.removeUser(user.name, confirm ? confirm.input.checked : false);
          selectedUser = null;
          toast(t("users.removed", { name: user.name }));
          reload();
        },
      },
    ],
  });
}

function addGroupDialog(cautious, reload) {
  const name = h("input", { id: "g-name", type: "text", maxlength: "32", autocomplete: "off", required: true, "aria-describedby": "g-name-help" });
  const confirm = confirmRow(cautious, "g-confirm");
  openDialog({
    title: t("groups.add"),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, field("g-name", t("groups.f.name"), name, t("users.f.name_help")), confirm ? confirm.row : null),
    actions: [
      {
        label: t("groups.create"),
        kind: "primary",
        run: async () => {
          const groupName = name.value.trim();
          await api.addGroup(groupName, confirm ? confirm.input.checked : false);
          selectedGroup = groupName;
          toast(t("groups.created", { name: groupName }));
          reload();
        },
      },
    ],
  });
}

function membersDialog(group, accounts, cautious, reload) {
  const rows = accounts.users.map((u, i) => ({ user: u, box: checkbox(`m-${i}`, u.name, group.members.includes(u.name)) }));
  const confirm = confirmRow(cautious, "m-confirm");
  openDialog({
    title: t("groups.members_title", { name: group.name }),
    body: h("div", {}, rows.length ? rows.map((r) => r.box.row) : h("p", { class: "muted" }, t("users.none")), confirm ? confirm.row : null),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          const sure = confirm ? confirm.input.checked : false;
          for (const r of rows) {
            const now = r.box.input.checked;
            const before = group.members.includes(r.user.name);
            if (now && !before) await api.addMember(group.name, r.user.name, sure);
            if (!now && before) await api.removeMember(group.name, r.user.name, sure);
          }
          toast(t("groups.members_saved", { name: group.name }));
          reload();
        },
      },
    ],
  });
}

function removeGroupDialog(group, cautious, reload) {
  const confirm = confirmRow(cautious, "rg-confirm");
  openDialog({
    title: t("groups.remove_title", { name: group.name }),
    body: h("div", {}, h("p", {}, t("groups.remove_text")), confirm ? confirm.row : null),
    actions: [
      {
        label: t("users.remove"),
        kind: "danger",
        run: async () => {
          await api.removeGroup(group.name, confirm ? confirm.input.checked : false);
          selectedGroup = null;
          toast(t("groups.removed", { name: group.name }));
          reload();
        },
      },
    ],
  });
}

export function render(data, { reload }) {
  const { accounts, samba } = data;
  const status = samba.status;
  const root = h("div", { class: "page" });
  const canChange = status.installed && (status.support === "full" || status.support === "cautious");
  const cautious = status.support === "cautious";
  if (!accounts.users.some((u) => u.name === selectedUser)) selectedUser = null;
  if (!accounts.groups.some((g) => g.name === selectedGroup)) selectedGroup = null;
  const user = accounts.users.find((u) => u.name === selectedUser) || null;
  const group = accounts.groups.find((g) => g.name === selectedGroup) || null;

  root.append(
    pageBar(
      t("users.title"),
      button(t("users.add"), { iconName: "plus", disabled: !canChange, onClick: () => addUserDialog(accounts, cautious, reload) }),
      button(t("users.password"), { iconName: "gear", disabled: !(canChange && user), onClick: () => passwordDialog(user, cautious, reload) }),
      button(t("users.remove"), { iconName: "trash", disabled: !(canChange && user), onClick: () => removeUserDialog(user, cautious, reload) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
    notice("info", "", t("users.note")),
  );
  if (!canChange) root.append(notice("error", "", t("users.unavailable", { error: status.explanation })));

  root.append(
    grid(
      [
        { title: t("users.name"), cell: (u) => h("strong", {}, u.name) },
        { title: t("users.number"), cell: (u) => String(u.uid), class: "num" },
        { title: t("users.samba"), cell: (u) => (u.samba === null ? "?" : u.samba ? t("app.yes") : t("app.no")) },
        { title: t("users.member_of"), cell: (u) => u.groups.join(", ") },
      ],
      accounts.users,
      {
        empty: t("users.none"),
        onSelect: (u) => {
          selectedUser = u.name;
          reload();
        },
        isSelected: (u) => u.name === selectedUser,
      },
    ),
  );

  root.append(
    panel(
      t("users.groups"),
      toolbar(
        button(t("groups.add"), { iconName: "plus", disabled: !canChange, onClick: () => addGroupDialog(cautious, reload) }),
        button(t("groups.edit"), { iconName: "users", disabled: !(canChange && group), onClick: () => membersDialog(group, accounts, cautious, reload) }),
        button(t("users.remove"), { iconName: "trash", disabled: !(canChange && group), onClick: () => removeGroupDialog(group, cautious, reload) }),
      ),
      grid(
        [
          { title: t("users.name"), cell: (g) => h("strong", {}, `@${g.name}`) },
          { title: t("users.number"), cell: (g) => String(g.gid), class: "num" },
          { title: t("users.members"), cell: (g) => g.members.join(", ") },
        ],
        accounts.groups,
        {
          empty: t("groups.none"),
          onSelect: (g) => {
            selectedGroup = g.name;
            reload();
          },
          isSelected: (g) => g.name === selectedGroup,
        },
      ),
    ),
  );
  return root;
}
