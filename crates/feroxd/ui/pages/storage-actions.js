// What can be done to the disks from the disks page: partition, format, RAID arrays and volumes. Everything here
// destroys data, so each window asks to type the name of what is about to be wiped; the server checks again and
// refuses anything that carries the system, whatever the interface says.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { notice, field, openDialog, toast, button } from "../components.js";

/** A note that says what is unmounted first, when something is mounted from the device (`device.mounted`). */
/** What a device holds that nothing uses (`fs:ext2/3/4`, `swap`), said before it is erased. */
export function holdsNotice(device) {
  if (!device || !device.holds) return null;
  const [kind, what] = device.holds.split(/:(.*)/);
  const text = kind === "fs" ? t("disks.st.held_fs", { kind: what }) : kind === "raid" ? t("disks.st.held_raid", { array: what }) : t(`disks.st.held_${kind}`);
  return notice("warn", "", t("storage.holds_warn", { name: device.name, what: text.toLowerCase() }));
}

export function unmountNotice(device) {
  return device && device.mounted && device.mounted.length ? notice("info", "", t("storage.will_unmount", { paths: device.mounted.join(", ") })) : null;
}

/** A text box to type the name of what will be erased. Returns {row, check(): throws if it is not typed}. */
export function confirmField(name, id = "confirm-name") {
  const input = h("input", { id, type: "text", autocomplete: "off", spellcheck: "false", "aria-describedby": `${id}-help` });
  return {
    row: field(id, t("storage.confirm", { name }), input, t("storage.confirm_help")),
    value: () => input.value.trim(),
    check: () => {
      if (input.value.trim() !== name) throw new Error(t("storage.confirm_wrong", { name }));
    },
  };
}

function started(reload) {
  toast(t("storage.started"));
  setTimeout(reload, 1500);
}

/** The disks and partitions nothing uses. */
export function freeDevices(summary) {
  const list = [];
  for (const d of summary.disks) {
    if (d.kind === "raid") continue;
    if (!d.protected) list.push({ name: d.name, size: d.size_bytes, whole: true });
    for (const p of d.partitions) if (!p.protected) list.push({ name: p.name, size: p.size_sectors * 512, whole: false });
  }
  return list;
}

export function partitionDialog(disk, reload) {
  const confirm = confirmField(disk.name);
  const rows = h("div", { class: "part-rows" });
  const sizes = [""];
  function draw() {
    rows.replaceChildren(
      ...sizes.map((size, i) => {
        const last = i === sizes.length - 1;
        const input = h("input", { type: "text", inputmode: "numeric", value: size, placeholder: last ? t("storage.rest") : "", "aria-label": t("storage.part_size", { n: i + 1 }) });
        input.addEventListener("input", () => (sizes[i] = input.value));
        return h("div", { class: "part-row" }, h("span", {}, t("storage.part_n", { n: i + 1 })), input, h("span", { class: "muted" }, "MiB"), sizes.length > 1 ? button("", { iconName: "close", onClick: () => { sizes.splice(i, 1); draw(); } }) : null);
      }),
    );
  }
  draw();
  openDialog({
    title: t("storage.partition_title", { name: disk.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      notice("warn", "", t("storage.partition_warn", { name: disk.name, size: fmt.size(disk.size_bytes) })),
      unmountNotice(disk),
      rows,
      h("p", {}, button(t("storage.add_part"), { iconName: "plus", onClick: () => { sizes.splice(sizes.length - 1, 0, ""); draw(); } })),
      confirm.row,
    ),
    actions: [
      {
        label: t("storage.partition"),
        kind: "danger",
        run: async () => {
          confirm.check();
          const partitions = sizes.map((s, i) => {
            const text = s.trim();
            if (!text) {
              if (i !== sizes.length - 1) throw new Error(t("storage.only_last"));
              return {};
            }
            const n = Number(text);
            if (!Number.isInteger(n) || n <= 0) throw new Error(t("storage.bad_size"));
            return { size_mib: n };
          });
          await api.partitionDisk(disk.name, partitions, confirm.value());
          started(reload);
        },
      },
    ],
  });
}

export function formatDialog(device, reload) {
  const confirm = confirmField(device.name);
  const label = h("input", { id: "fmt-label", type: "text", maxlength: "16", autocomplete: "off" });
  openDialog({
    title: t("storage.format_title", { name: device.name }),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, notice("warn", "", t("storage.format_warn", { name: device.name })), holdsNotice(device), unmountNotice(device), field("fmt-label", t("storage.label"), label, t("storage.label_help")), confirm.row),
    actions: [{ label: t("storage.format"), kind: "danger", run: async () => { confirm.check(); await api.formatDevice(device.name, label.value.trim(), confirm.value()); started(reload); } }],
  });
}

function nextArrayName(summary) {
  const used = new Set([...summary.raids.map((r) => r.name), ...summary.disks.map((d) => d.name)]);
  for (let i = 0; i < 100; i += 1) if (!used.has(`md${i}`)) return `md${i}`;
  return "md99";
}

function raidDialog(summary, reload, preselected) {
  const free = freeDevices(summary);
  const name = h("input", { id: "raid-name", type: "text", value: nextArrayName(summary), autocomplete: "off" });
  const level = h("select", { id: "raid-level" }, ["1", "0", "5", "6", "10"].map((l) => h("option", { value: l }, `RAID ${l}`)));
  const boxes = free.map((d, i) => {
    const input = h("input", { type: "checkbox", id: `raid-dev-${i}` });
    input.checked = d.name === preselected;
    return { d, input, row: h("div", { class: "check" }, input, h("label", { for: `raid-dev-${i}` }, `${d.name} – ${fmt.size(d.size)}`)) };
  });
  const typed = h("input", { id: "raid-confirm", type: "text", autocomplete: "off", spellcheck: "false", "aria-describedby": "raid-confirm-help" });
  openDialog({
    title: t("storage.raid_title"),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      notice("warn", "", t("storage.raid_warn")),
      field("raid-name", t("storage.raid_name"), name),
      field("raid-level", t("raid.level"), level),
      h("div", { class: "frow" }, h("span", {}, t("raid.members")), h("div", { class: "fcontrol access-list" }, boxes.length ? boxes.map((b) => b.row) : h("span", { class: "muted" }, t("storage.no_free")))),
      field("raid-confirm", t("storage.confirm_array"), typed, t("storage.confirm_array_help")),
    ),
    actions: [
      {
        label: t("storage.raid_create"),
        kind: "danger",
        run: async () => {
          if (typed.value.trim() !== name.value.trim()) throw new Error(t("storage.confirm_wrong", { name: name.value.trim() }));
          await api.createRaid(name.value.trim(), level.value, boxes.filter((b) => b.input.checked).map((b) => b.d.name), typed.value.trim());
          started(reload);
        },
      },
    ],
  });
}

export function raidAddDialog(summary, device, reload) {
  const confirm = confirmField(device.name);
  const array = h("select", { id: "add-array" }, summary.raids.map((r) => h("option", { value: r.name }, `${r.name} (${r.level || "?"})`)));
  openDialog({
    title: t("storage.raid_add_title", { name: device.name }),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, notice("warn", "", t("storage.raid_add_warn", { name: device.name })), holdsNotice(device), unmountNotice(device), field("add-array", t("storage.array"), array), confirm.row),
    actions: [{ label: t("storage.raid_add"), kind: "danger", run: async () => { confirm.check(); await api.addToRaid(array.value, device.name, confirm.value()); started(reload); } }],
  });
}

export function raidStopDialog(array, reload) {
  openDialog({
    title: t("storage.raid_stop_title", { name: array.name }),
    body: h("p", {}, t("storage.raid_stop_text", { name: array.name })),
    actions: [{ label: t("storage.raid_stop"), kind: "danger", run: async () => { await api.stopRaid(array.name); started(reload); } }],
  });
}

export function volumeDialog(device, reload) {
  const confirm = confirmField(device.name);
  const name = h("input", { id: "vol-name", type: "text", maxlength: "16", autocomplete: "off" });
  // an ext file system nothing mounts (a volume removed before): it can come back with its files
  const canKeep = Boolean(device.holds && /^fs:ext/.test(device.holds));
  const keep = h("input", { id: "vol-keep", type: "checkbox" });
  keep.checked = canKeep;
  const erases = h("div", {}, notice("warn", "", t("storage.format_warn", { name: device.name })), holdsNotice(device));
  const sync = () => (erases.hidden = keep.checked);
  keep.addEventListener("change", sync);
  sync();
  openDialog({
    title: t("storage.volume_title", { name: device.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      canKeep ? h("label", { class: "check" }, keep, " ", t("storage.keep_files")) : null,
      erases,
      unmountNotice(device),
      field("vol-name", t("storage.volume_name"), name, t("storage.volume_help")),
      confirm.row,
    ),
    actions: [{ label: t("storage.volume_create"), kind: "danger", run: async () => { confirm.check(); await api.createVolume(name.value.trim(), device.name, confirm.value(), keep.checked); started(reload); } }],
  });
}
