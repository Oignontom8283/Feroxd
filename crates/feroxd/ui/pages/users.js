// Users page: the users and groups that can be given access to shares.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, field, checkbox, openDialog, openFloating, toast, toolbar, button, grid, panel, pageBar } from "../components.js";
import { can, passwordLimits, permissionCatalog } from "../perm.js";
import { keysEditor } from "../sshkeys.js";
import { passwordGenerator } from "../passgen.js";
import { openOperations } from "./operations.js";
import { countByUser } from "./operations-model.js";

let selectedUser = null;
let selectedGroup = null;

export async function load() {
  const [accounts, samba, settings, operations] = await Promise.all([
    api.accounts(),
    api.samba(),
    can("*") ? api.settings().catch(() => null) : null,
    can("users.manage") ? api.operations().catch(() => []) : [],
  ]);
  return { accounts, samba, operations, configFile: settings && settings.settings ? settings.settings.config_file : "config.toml" };
}

function permissionsText(list) {
  return list.length ? list.map((p) => (p === "*" ? t("users.permissions_all") : p)).join(", ") : t("users.permissions_none");
}

/** The permissions of somebody, as tick boxes. What you do not hold yourself is shown but cannot be changed. */
function permissionsDialog(target, reload) {
  const rows = [];
  if (can("*")) rows.push({ id: "*", label: t("perm.*") });
  permissionCatalog().forEach((p) => rows.push({ id: p.id, label: t(`perm.${p.id}`) }));
  const boxes = rows.map((r, i) => {
    const box = checkbox(`perm-${i}`, `${r.label} (${r.id})`, target.permissions.includes(r.id));
    box.input.disabled = !can(r.id);
    return { id: r.id, box, text: `${r.label} (${r.id})` };
  });
  // words that have no box (a group such as shares.*) stay as they are
  const kept = target.permissions.filter((p) => !rows.some((r) => r.id === p));
  const defaults = new Set(permissionCatalog().filter((p) => p.default).map((p) => p.id));
  const reset = button(t("users.permissions_defaults"), {
    iconName: "refresh",
    onClick: () =>
      boxes.forEach((b) => {
        if (!b.box.input.disabled) b.box.input.checked = defaults.has(b.id);
      }),
  });
  openDialog({
    title: t("users.permissions_title", { name: target.name }),
    body: h(
      "div",
      { class: "access" },
      ...boxes.map((b) => h("div", { class: "check" }, b.box.input, h("label", { for: b.box.input.id }, b.text), defaults.has(b.id) ? h("span", { class: "muted small" }, ` – ${t("users.permission_default")}`) : null)),
      h("p", {}, reset),
    ),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await api.setUserPermissions(target.name, [...kept, ...boxes.filter((b) => b.box.input.checked).map((b) => b.id)]);
          toast(t("users.permissions_saved", { name: target.name }));
          reload();
        },
      },
    ],
  });
}

/** What this account is asked beside its permissions (not a permission): the level of its password. */
function requirementsDialog(target, global, reload) {
  const level = h(
    "select",
    { id: "req-level" },
    h("option", { value: "" }, t("req.follow_global", { level: t(`level.${global.password_level}`) })),
    h("option", { value: "medium" }, t("level.medium")),
    h("option", { value: "high" }, t("level.high")),
    h("option", { value: "exempt", disabled: global.password_level === "weak" }, t("req.exempt")),
  );
  level.value = target.password_level && target.password_level !== "weak" ? target.password_level : "";
  // the one-time code: required of this account whatever the global setting, or exempt (only where it is global)
  const totp = h(
    "select",
    { id: "req-totp" },
    h("option", { value: "" }, t(global.totp ? "req.totp_global_on" : "req.totp_global_off")),
    h("option", { value: "required" }, t("req.totp_required")),
    h("option", { value: "exempt", disabled: !global.totp }, t("req.totp_exempt")),
  );
  totp.value = target.totp || "";
  // the web interface: allowed unless refused (Samba, SFTP and WebDAV are not concerned)
  const web = h("select", { id: "req-web" }, h("option", { value: "allowed" }, t("req.web_allowed")), h("option", { value: "denied" }, t("req.web_denied")));
  web.value = target.web_allowed === false ? "denied" : "allowed";
  openDialog({
    title: t("req.title", { name: target.name }),
    body: h("div", {}, field("req-level", t("req.password_level"), level), field("req-totp", t("req.totp"), totp), field("req-web", t("req.web"), web)),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await api.setUserRequirements(target.name, { password_level: level.value || null, totp: totp.value || null, web: web.value === "allowed" });
          toast(t("req.saved", { name: target.name }));
          reload();
        },
      },
    ],
  });
}

/** A one-time link to choose a new password: how long it works, the address it is built on, then the link and its QR code. */
function linkDialog(target) {
  const minutes = h("input", { id: "link-min", type: "number", min: "1", max: "10080", step: "1", value: "15", class: "num-input" });
  const base = h("input", { id: "link-base", type: "text", value: location.origin, autocomplete: "off", spellcheck: "false" });
  const totp = checkbox("link-totp", t("link.reset_totp"), false);
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const make = button(t("link.make"), { kind: "primary" });
  const body = h("div", {}, field("link-min", t("link.minutes"), minutes), field("link-base", t("link.base"), base), totp.row, error, h("p", {}, make));
  make.addEventListener("click", async () => {
    error.hidden = true;
    make.disabled = true;
    try {
      const made = await api.makeLink(target.name, { minutes: Number(minutes.value), base: base.value.trim(), reset_totp: totp.input.checked });
      const url = h("input", { id: "link-url", type: "text", readonly: true, value: made.url, class: "link-url" });
      url.addEventListener("focus", () => url.select());
      const qr = h("img", { class: "qr", alt: t("link.qr"), src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(made.qr)}` });
      const until = new Date(made.expires * 1000).toLocaleTimeString();
      const copy = button(t("totp.copy"), {
        onClick: async () => {
          try {
            await navigator.clipboard.writeText(made.url);
            toast(t("totp.copied"));
          } catch {
            url.select();
          }
        },
      });
      body.replaceChildren(field("link-url", t("link.url"), url), qr, h("p", { class: "muted small" }, t("link.until", { time: until })), h("p", {}, copy));
    } catch (e) {
      error.textContent = e.message;
      error.hidden = false;
      make.disabled = false;
    }
  });
  openDialog({ title: t("link.title", { name: target.name }), body, actions: [] });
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
    field("u-pw1", t("users.f.password"), first, t("users.f.password_help", passwordLimits())),
    field("u-pw2", t("users.f.repeat"), second),
    h("div", { class: "frow" }, h("span", {}), h("div", { class: "fcontrol" }, passwordGenerator([first, second], passwordLimits()))),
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
      field("p-pw1", t("users.f.password"), first, t("users.f.password_help", passwordLimits())),
      field("p-pw2", t("users.f.repeat"), second),
      h("div", { class: "frow" }, h("span", {}), h("div", { class: "fcontrol" }, passwordGenerator([first, second], passwordLimits()))),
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

/** The account `admin` of the configuration file, shown first in the list. */
const ADMIN_ROW = { name: "admin", admin: true, uid: null, samba: false, groups: [], web_login: true, permissions: ["*"] };

/** Three windows, one after the other; each says what removing the administrator means. */
function removeAdminDialog(file, reload) {
  const steps = ["users.admin_remove_1", "users.admin_remove_2", "users.admin_remove_3"];
  const ask = (i) =>
    openDialog({
      title: t("users.admin_remove_title", { n: i + 1 }),
      body: h("div", {}, h("p", {}, h("strong", {}, t(steps[i]))), notice("warn", "", t("users.admin_remove_warn", { file }))),
      actions: [
        {
          label: i < 2 ? t("users.admin_remove_next") : t("users.admin_remove_last"),
          kind: "danger",
          run: async () => {
            if (i < 2) {
              setTimeout(() => ask(i + 1), 0);
              return;
            }
            await api.removeAdmin(3);
            toast(t("users.admin_removed"));
            setTimeout(() => location.reload(), 1500);
          },
        },
      ],
    });
  ask(0);
  void reload;
}

export function render(data, { reload }) {
  const { accounts, samba } = data;
  const status = samba.status;
  const root = h("div", { class: "page" });
  const canChange = status.installed && (status.support === "full" || status.support === "cautious") && can("users.manage");
  const cautious = status.support === "cautious";
  const rows = can("*") ? [ADMIN_ROW, ...accounts.users] : accounts.users;
  const counts = countByUser(data.operations || []);
  const showOperations = (name) => openOperations({ user: name, changed: reload });
  if (!rows.some((u) => u.name === selectedUser)) selectedUser = null;
  if (!accounts.groups.some((g) => g.name === selectedGroup)) selectedGroup = null;
  const picked = rows.find((u) => u.name === selectedUser) || null;
  const isAdmin = Boolean(picked && picked.admin);
  const user = isAdmin ? null : picked;
  const group = accounts.groups.find((g) => g.name === selectedGroup) || null;

  root.append(
    pageBar(
      t("users.title"),
      button(t("users.add"), { iconName: "plus", disabled: !canChange, onClick: () => addUserDialog(accounts, cautious, reload) }),
      button(t("users.password"), { iconName: "gear", disabled: !(canChange && user), onClick: () => passwordDialog(user, cautious, reload) }),
      button(t("users.remove"), {
        iconName: "trash",
        disabled: !(isAdmin ? can("*") : canChange && user),
        onClick: () => (isAdmin ? removeAdminDialog(data.configFile, reload) : removeUserDialog(user, cautious, reload)),
      }),
      button(t("users.permissions_button"), { iconName: "lock", disabled: !(canChange && user && user.web_login), onClick: () => permissionsDialog(user, reload) }),
      button(t("req.button"), { iconName: "lock", disabled: !(canChange && user && user.web_login), onClick: () => requirementsDialog(user, accounts.global, reload) }),
      button(t("link.button"), { iconName: "gear", disabled: !(isAdmin ? can("*") : canChange && user && user.web_login), onClick: () => linkDialog(picked) }),
      button(t("users.operations_all"), { iconName: "gear", disabled: !can("users.manage"), onClick: () => showOperations(null) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
  );
  if (!canChange) root.append(notice("error", "", t("users.unavailable", { error: status.explanation })));

  root.append(
    grid(
      [
        { title: t("users.name"), cell: (u) => (u.admin ? h("span", {}, h("strong", {}, u.name), " ", h("span", { class: "muted small" }, t("users.admin_note"))) : h("strong", {}, u.name)) },
        { title: t("users.number"), cell: (u) => (u.uid === null ? "" : String(u.uid)), class: "num" },
        { title: t("users.samba"), cell: (u) => (u.admin ? "" : u.samba === null ? "?" : u.samba ? t("app.yes") : t("app.no")) },
        { title: t("users.member_of"), cell: (u) => u.groups.join(", ") },
        { title: t("users.login"), cell: (u) => (u.web_login ? t("users.can_login") : h("span", { class: "muted" }, t("users.no_login"))) },
        { title: t("users.permissions"), cell: (u) => permissionsText(u.permissions) },
        {
          title: t("users.operations"),
          class: "num",
          cell: (u) => {
            const n = counts.get(u.name) || 0;
            if (!n || !can("users.manage")) return n ? String(n) : "";
            const open = h("button", { type: "button", class: "opcount", title: t("ops.of", { name: u.name }) }, String(n));
            open.addEventListener("click", (e) => {
              e.stopPropagation();
              showOperations(u.name);
            });
            return open;
          },
        },
      ],
      rows,
      {
        empty: t("users.none"),
        label: t("users.title"),
        onSelect: (u) => {
          selectedUser = u.name;
          reload();
        },
        isSelected: (u) => u.name === selectedUser,
        menu: (u) =>
          u.admin
            ? [{ label: t("users.remove"), iconName: "trash", danger: true, disabled: !can("*"), reason: t("app.not_allowed"), onClick: () => removeAdminDialog(data.configFile, reload) }]
            : [
                { label: t("users.password"), iconName: "gear", disabled: !canChange, reason: t("app.not_allowed"), onClick: () => passwordDialog(u, cautious, reload) },
                { label: t("users.permissions_button"), iconName: "lock", disabled: !(canChange && u.web_login), reason: canChange ? t("users.no_login") : t("app.not_allowed"), onClick: () => permissionsDialog(u, reload) },
                { label: t("req.button"), iconName: "lock", disabled: !(canChange && u.web_login), reason: canChange ? t("users.no_login") : t("app.not_allowed"), onClick: () => requirementsDialog(u, accounts.global, reload) },
                { label: t("link.button"), iconName: "gear", disabled: !(canChange && u.web_login), reason: canChange ? t("users.no_login") : t("app.not_allowed"), onClick: () => linkDialog(u) },
                { label: t("keys.edit"), iconName: "lock", onClick: () => keysDialog(u, canChange) },
                { label: t("users.operations_of"), iconName: "gear", disabled: !can("users.manage"), reason: t("app.not_allowed"), onClick: () => showOperations(u.name) },
                { separator: true },
                { label: t("users.remove"), iconName: "trash", danger: true, disabled: !canChange, reason: t("app.not_allowed"), onClick: () => removeUserDialog(u, cautious, reload) },
              ],
        emptyMenu: () => [
          { label: t("users.add"), iconName: "plus", disabled: !canChange, reason: t("app.not_allowed"), onClick: () => addUserDialog(accounts, cautious, reload) },
          { label: t("app.reload"), iconName: "refresh", onClick: reload },
        ],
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
          label: t("users.groups"),
          onSelect: (g) => {
            selectedGroup = g.name;
            reload();
          },
          isSelected: (g) => g.name === selectedGroup,
          menu: (g) => [
            { label: t("groups.edit"), iconName: "users", disabled: !canChange, reason: t("app.not_allowed"), onClick: () => membersDialog(g, accounts, cautious, reload) },
            { separator: true },
            { label: t("users.remove"), iconName: "trash", danger: true, disabled: !canChange, reason: t("app.not_allowed"), onClick: () => removeGroupDialog(g, cautious, reload) },
          ],
          emptyMenu: () => [{ label: t("groups.add"), iconName: "plus", disabled: !canChange, reason: t("app.not_allowed"), onClick: () => addGroupDialog(cautious, reload) }],
        },
      ),
    ),
  );
  return root;
}

/** The SSH keys of a user, for SFTP. */
function keysDialog(user, canChange) {
  openFloating({
    title: `${t("keys.title")} · ${user.name}`,
    width: 640,
    height: 380,
    body: h("div", { class: "pad" }, keysEditor({ load: () => api.userKeys(user.name), save: (text) => api.setUserKeys(user.name, text), readOnly: !canChange })),
  });
}
