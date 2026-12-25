// iSCSI page: disk images of the volumes given over the network as disks. The password of a target is shown when it is
// made, never after.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar, notice } from "../components.js";
import { can } from "../perm.js";
import { size as bytes } from "../format.js";

let selectedName = null;

export async function load() {
  return api.iscsi();
}

function textBox(id, value = "", more = {}) {
  return h("input", { id, type: "text", value, autocomplete: "off", spellcheck: "false", ...more });
}

/** The fields that say who may connect. */
function whoFields(target) {
  const list = h("textarea", { id: "is-initiators", rows: "3", spellcheck: "false", placeholder: "iqn.1991-05.com.microsoft:pc" });
  list.value = target ? target.initiators.join("\n") : "";
  const any = checkbox("is-any", t("iscsi.allow_any"), Boolean(target) && target.initiators.length === 0);
  const follow = () => (list.disabled = any.input.checked);
  any.input.addEventListener("change", follow);
  follow();
  return {
    rows: [field("is-initiators", t("iscsi.initiators"), list), any.row],
    value: () => ({ initiators: any.input.checked ? [] : list.value.split(/[\s,]+/).filter(Boolean), allow_any: any.input.checked }),
  };
}

function told(result) {
  if (result.warning) toast(result.warning, "error");
}

function showSecret(name, made) {
  const row = (id, label, value) => {
    const box = textBox(id, value, { readonly: "readonly" });
    box.addEventListener("focus", () => box.select());
    return field(id, label, box);
  };
  openDialog({
    title: name,
    body: h("div", {}, notice("warn", t("iscsi.once")), row("is-iqn", t("iscsi.iqn"), made.iqn), row("is-shown-user", t("iscsi.user"), made.user), row("is-secret", t("iscsi.secret"), made.secret)),
    actions: [],
  });
}

function createDialog(data, reload) {
  const name = textBox("is-name", "", { maxlength: "32" });
  const volume = h("select", { id: "is-volume" }, data.volumes.map((v) => h("option", { value: v }, v)));
  const gib = h("input", { id: "is-size", type: "number", min: "1", max: "16384", value: "20" });
  const existing = checkbox("is-existing", t("iscsi.existing"));
  existing.input.addEventListener("change", () => (gib.disabled = existing.input.checked));
  const user = textBox("is-user", "", { maxlength: "64" });
  name.addEventListener("input", () => (user.placeholder = name.value.trim()));
  const who = whoFields(null);
  openDialog({
    title: t("iscsi.add"),
    body: h("div", {}, field("is-name", t("iscsi.name"), name), field("is-volume", t("iscsi.volume"), volume), field("is-size", t("iscsi.size_gib"), gib), existing.row, ...who.rows, field("is-user", t("iscsi.user"), user)),
    actions: [
      {
        label: t("iscsi.create"),
        kind: "primary",
        run: async () => {
          const wanted = name.value.trim();
          const made = await api.createIscsi({
            name: wanted,
            volume: volume.value,
            size: existing.input.checked ? 0 : Math.round(Number(gib.value) * 1024) * 1024 * 1024,
            existing: existing.input.checked,
            user: user.value.trim(),
            ...who.value(),
          });
          told(made);
          selectedName = wanted;
          reload();
          showSecret(wanted, made);
        },
      },
    ],
  });
}

function whoDialog(target, reload) {
  const who = whoFields(target);
  openDialog({
    title: target.name,
    body: h("div", {}, ...who.rows, cutOff(target)),
    actions: [{ label: t("shares.save"), kind: "primary", run: async () => {
      told(await api.changeIscsi(target.name, who.value()));
      reload();
    } }],
  });
}

/** Who loses its disk if the target is changed now. */
function cutOff(target) {
  return target.connected.length ? notice("warn", t("iscsi.cut_off"), target.connected.join(", ")) : null;
}

function secretDialog(target, reload) {
  openDialog({
    title: t("iscsi.new_secret"),
    body: h("div", {}, h("p", {}, t("iscsi.new_secret_text", { name: target.name })), cutOff(target)),
    actions: [{ label: t("iscsi.new_secret"), kind: "primary", run: async () => {
      const made = await api.renewIscsiSecret(target.name);
      told(made);
      reload();
      showSecret(target.name, made);
    } }],
  });
}

function toggle(target, reload) {
  const run = async () => {
    told(await api.changeIscsi(target.name, { enabled: !target.enabled }));
    reload();
  };
  if (target.enabled && target.connected.length) {
    openDialog({ title: target.name, body: cutOff(target), actions: [{ label: t("iscsi.turn_off"), kind: "danger", run }] });
  } else {
    run().catch((e) => toast(e.message, "error"));
  }
}

function removeDialog(target, reload) {
  const image = checkbox("is-delete-image", t("iscsi.delete_image", { file: target.file }));
  openDialog({
    title: t("app.remove"),
    body: h("div", {}, h("p", {}, t("iscsi.remove_text", { name: target.name })), cutOff(target), image.row),
    actions: [{ label: t("app.remove"), kind: "danger", run: async () => {
      await api.removeIscsi(target.name, image.input.checked);
      selectedName = null;
      reload();
    } }],
  });
}

function stateOf(target) {
  if (!target.enabled) return h("span", { class: "state off" }, t("iscsi.off"));
  if (target.used === null) return h("span", { class: "bad" }, t("iscsi.no_image"));
  return target.served ? t("iscsi.served") : h("span", { class: "bad" }, t("iscsi.not_served"));
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const manage = can("iscsi.manage");
  const targets = data.targets;
  const selected = targets.find((x) => x.name === selectedName) || null;
  if (!selected) selectedName = null;
  const switchLabel = (x) => t(x && !x.enabled ? "iscsi.turn_on" : "iscsi.turn_off");
  root.append(
    pageBar(
      t("iscsi.title"),
      button(t("app.add"), { iconName: "plus", disabled: !(manage && data.installed && data.volumes.length), onClick: () => createDialog(data, reload) }),
      button(t("iscsi.who"), { iconName: "users", disabled: !(manage && selected), onClick: () => whoDialog(selected, reload) }),
      button(t("iscsi.new_secret"), { iconName: "lock", disabled: !(manage && selected), onClick: () => secretDialog(selected, reload) }),
      button(switchLabel(selected), { iconName: "power", disabled: !(manage && selected), onClick: () => toggle(selected, reload) }),
      button(t("app.remove"), { iconName: "trash", disabled: !(manage && selected), onClick: () => removeDialog(selected, reload) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
  );
  if (!data.installed) root.append(notice("info", t("iscsi.not_installed")));
  else if (!data.active) root.append(notice("warn", t("iscsi.stopped")));
  root.append(
    grid(
      [
        { title: t("iscsi.name"), cell: (x) => h("span", { class: "strong" }, icon("disk"), x.name) },
        { title: t("iscsi.iqn"), cell: (x) => h("code", {}, x.iqn) },
        { title: t("iscsi.size"), cell: (x) => (x.used === null ? bytes(x.size) : t("iscsi.used", { size: bytes(x.size), used: bytes(x.used) })) },
        { title: t("iscsi.initiators"), cell: (x) => x.initiators.join(", ") || t("iscsi.any") },
        { title: t("iscsi.user"), cell: (x) => x.user },
        { title: t("iscsi.connected"), cell: (x) => x.connected.join(", ") || "–" },
        { title: t("iscsi.state"), cell: stateOf },
      ],
      targets,
      {
        empty: t("iscsi.none"),
        label: t("iscsi.title"),
        onSelect: (x) => {
          selectedName = x.name;
          reload();
        },
        isSelected: (x) => x.name === selectedName,
        menu: (x) => [
          { label: t("iscsi.who"), iconName: "users", disabled: !manage, reason: t("app.not_allowed"), onClick: () => whoDialog(x, reload) },
          { label: t("iscsi.new_secret"), iconName: "lock", disabled: !manage, reason: t("app.not_allowed"), onClick: () => secretDialog(x, reload) },
          { label: switchLabel(x), iconName: "power", disabled: !manage, reason: t("app.not_allowed"), onClick: () => toggle(x, reload) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage, reason: t("app.not_allowed"), onClick: () => removeDialog(x, reload) },
        ],
      },
    ),
  );
  return root;
}
