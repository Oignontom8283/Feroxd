// Disks page: every disk as a bar of its partitions, in the manner of a classic partition editor, with what
// protects each one. Nothing here changes a disk.

import { h, clear } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { notice, badge, property } from "../components.js";

const SECTOR = 512;

/** The pieces of a disk in order, with the gaps between partitions as "unallocated" pieces. */
export function layout(disk) {
  const total = Math.floor(disk.size_bytes / SECTOR);
  const pieces = [];
  let cursor = 0;
  const parts = [...disk.partitions].sort((a, b) => a.start_sector - b.start_sector);
  for (const p of parts) {
    if (p.start_sector > cursor) pieces.push({ kind: "gap", sectors: p.start_sector - cursor, start: cursor });
    pieces.push({ kind: "part", sectors: p.size_sectors, start: p.start_sector, part: p });
    cursor = Math.max(cursor, p.start_sector + p.size_sectors);
  }
  // a gap smaller than 1 MiB is only the alignment of the first partition
  if (total - cursor > 2048) pieces.push({ kind: "gap", sectors: total - cursor, start: cursor });
  return pieces.filter((piece) => piece.kind === "part" || piece.sectors > 2048);
}

function stateOf(item) {
  if (item.protected) return "protected";
  if (item.mounted_at.length) return "mounted";
  return "free";
}

function describe(item, name, kind) {
  const rows = [
    property(t("disks.name"), name),
    property(t("disks.size"), fmt.size(item.size_bytes ?? item.size_sectors * SECTOR)),
  ];
  if (kind) rows.push(property(t("disks.type"), kind));
  if (item.model) rows.push(property(t("disks.model"), item.model));
  if (item.start_sector !== undefined) rows.push(property(t("disks.start"), String(item.start_sector)));
  if (item.removable) rows.push(property(t("disks.removable"), t("app.yes")));
  if (item.rotational === true) rows.push(property(t("disks.rotational"), t("app.yes")));
  if (item.mounted_at.length) rows.push(property(t("disks.mounted_at"), item.mounted_at.map((m) => h("code", {}, m)).flatMap((c) => [c, " "])));
  if (item.held_by.length) rows.push(property(t("disks.used_by"), item.held_by.join(", ")));
  const reasons = item.protected_reasons.length
    ? h("div", {}, h("h4", {}, t("disks.reasons")), h("ul", {}, item.protected_reasons.map((r) => h("li", {}, r))))
    : h("p", { class: "muted" }, t("disks.nothing_protects"));
  return h("div", {}, h("dl", { class: "props" }, rows), reasons);
}

function diskBlock(disk, select, selected) {
  const state = stateOf(disk);
  const head = h(
    "div",
    { class: "disk-head" },
    h("strong", {}, disk.name),
    h("span", { class: "muted" }, ` ${t(`disks.kind.${disk.kind}`)} · ${fmt.size(disk.size_bytes)}`, disk.model ? ` · ${disk.model}` : ""),
    disk.protected ? badge("protected", t("disks.protected"), "lock") : badge("free", t("disks.free")),
  );

  const bar = h("div", { class: "diskbar", role: "group", "aria-label": disk.name });
  const pieces = layout(disk);
  const isSelected = (key) => selected && selected === key;

  if (disk.partitions.length === 0) {
    const key = `d:${disk.name}`;
    const label = disk.mounted_at.length ? disk.mounted_at.join(" ") : t("disks.no_partitions");
    bar.append(segment(state, disk.name, label, fmt.size(disk.size_bytes), 1, () => select(key, disk, disk.name, t(`disks.kind.${disk.kind}`)), isSelected(key)));
  } else {
    for (const piece of pieces) {
      if (piece.kind === "gap") {
        bar.append(segment("unalloc", "", t("disks.unallocated"), fmt.size(piece.sectors * SECTOR), piece.sectors, null, false));
      } else {
        const p = piece.part;
        const key = `p:${p.name}`;
        const label = p.mounted_at.length ? p.mounted_at.join(" ") : t("disks.part", { n: p.number });
        bar.append(
          segment(stateOf(p), p.name, label, fmt.size(p.size_sectors * SECTOR), p.size_sectors, () => select(key, { ...p, protected: p.protected }, p.name, null), isSelected(key)),
        );
      }
    }
  }

  const headButton = h("button", { type: "button", class: `disk-select${isSelected(`d:${disk.name}`) ? " selected" : ""}`, onclick: () => select(`d:${disk.name}`, disk, disk.name, t(`disks.kind.${disk.kind}`)) }, head);
  return h("section", { class: "disk" }, headButton, bar);
}

function segment(state, name, label, sizeText, weight, onclick, selected) {
  const el = h(
    onclick ? "button" : "div",
    { class: `seg ${state}${selected ? " selected" : ""}`, type: onclick ? "button" : null, onclick, title: `${name} ${label} – ${sizeText}` },
    name ? h("span", { class: "seg-name" }, name) : null,
    h("span", { class: "seg-label" }, label),
    h("span", { class: "seg-size" }, sizeText),
  );
  el.style.setProperty("flex-grow", String(Math.max(weight, 1)));
  el.style.setProperty("flex-basis", "0");
  return el;
}

function legend() {
  const item = (cls, text) => h("li", {}, h("span", { class: `swatch ${cls}` }), text);
  return h(
    "ul",
    { class: "legend", "aria-label": t("disks.legend") },
    item("protected", t("disks.protected")),
    item("mounted", t("disks.mounted")),
    item("free", t("disks.free")),
    item("unalloc", t("disks.unallocated")),
  );
}

export function render(summary) {
  const root = h("div", { class: "page" }, h("h2", {}, t("disks.title")));
  if (!summary.disks.length) {
    root.append(h("p", { class: "muted" }, t("disks.none")));
    return root;
  }
  root.append(notice("info", "", t("disks.read_only_note")), legend());

  const list = h("div", { class: "disks" });
  const details = h("section", { class: "card details", "aria-live": "polite" }, h("h3", {}, t("disks.details")), h("p", { class: "muted" }, t("disks.select")));
  let selected = null;

  function select(key, item, name, kind) {
    selected = key;
    draw();
    clear(details).append(h("h3", {}, t("disks.details")), describe(item, name, kind));
  }

  function draw() {
    clear(list).append(...summary.disks.map((d) => diskBlock(d, select, selected)));
  }
  draw();
  root.append(list, details);
  return root;
}

