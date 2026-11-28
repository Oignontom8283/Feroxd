// Disks page: a grid of the disks and their partitions, and for the selected disk its layout as a bar of
// partitions in the manner of a classic partition editor, with what protects each part. Nothing here changes a
// disk.

import { h, icon, clear } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { panel, properties, button, grid, pageBar, progress } from "../components.js";
import { raidCard } from "../widgets.js";
import { actionButtons, volumesPanel } from "./storage-actions.js";
import { api } from "../api.js";

const SECTOR = 512;
let selectedKey = null;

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
  if (total - cursor > 0) pieces.push({ kind: "gap", sectors: total - cursor, start: cursor });
  // a gap smaller than 1 MiB is only the alignment of the partitions
  return pieces.filter((piece) => piece.kind === "part" || piece.sectors > 2048);
}

function stateOf(item) {
  if (item.protected) return "protected";
  if (item.mounted_at.length) return "mounted";
  return "free";
}

/** The rows of the grid: each disk followed by its partitions. */
function rowsOf(summary) {
  const rows = [];
  for (const disk of summary.disks) {
    rows.push({ key: `d:${disk.name}`, kind: "disk", disk, item: disk });
    for (const part of [...disk.partitions].sort((a, b) => a.number - b.number)) {
      rows.push({ key: `p:${part.name}`, kind: "part", disk, item: part });
    }
  }
  return rows;
}

function stateCell(item) {
  return item.protected
    ? h("span", { class: "state protected" }, icon("lock"), t("disks.protected"))
    : item.mounted_at.length
      ? h("span", { class: "state mounted" }, icon("check"), t("disks.mounted"))
      : h("span", { class: "state free" }, icon("check"), t("disks.free"));
}

function segment(state, name, label, sizeText, weight, selected) {
  const el = h(
    "div",
    { class: `seg ${state}${selected ? " selected" : ""}`, title: `${name} ${label} – ${sizeText}`.trim() },
    name ? h("span", { class: "seg-name" }, name) : null,
    h("span", { class: "seg-label" }, label),
    h("span", { class: "seg-size" }, sizeText),
  );
  el.style.setProperty("flex-grow", String(Math.max(weight, 1)));
  el.style.setProperty("flex-basis", "0");
  return el;
}

function layoutBar(disk, selected) {
  const bar = h("div", { class: "diskbar", role: "img", "aria-label": disk.name });
  if (disk.partitions.length === 0) {
    const label = disk.mounted_at.length ? disk.mounted_at.join(" ") : t("disks.no_partitions");
    bar.append(segment(stateOf(disk), disk.name, label, fmt.size(disk.size_bytes), 1, selected === `d:${disk.name}`));
    return bar;
  }
  for (const piece of layout(disk)) {
    if (piece.kind === "gap") {
      bar.append(segment("unalloc", "", t("disks.unallocated"), fmt.size(piece.sectors * SECTOR), piece.sectors, false));
    } else {
      const p = piece.part;
      const label = p.mounted_at.length ? p.mounted_at.join(" ") : t("disks.part", { n: p.number });
      bar.append(segment(stateOf(p), p.name, label, fmt.size(p.size_sectors * SECTOR), p.size_sectors, selected === `p:${p.name}`));
    }
  }
  return bar;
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

function details(row) {
  const { item, kind, disk } = row;
  const isDisk = kind === "disk";
  const size = isDisk ? item.size_bytes : item.size_sectors * SECTOR;
  const props = [
    [t("disks.name"), item.name],
    [t("disks.size"), fmt.size(size)],
    isDisk ? [t("disks.type"), t(`disks.kind.${item.kind}`)] : [t("disks.part", { n: item.number }), disk.name],
    isDisk && item.model ? [t("disks.model"), item.model] : null,
    !isDisk ? [t("disks.start"), String(item.start_sector)] : null,
    isDisk && item.removable ? [t("disks.removable"), t("app.yes")] : null,
    isDisk && item.rotational === true ? [t("disks.rotational"), t("app.yes")] : null,
    item.mounted_at.length ? [t("disks.mounted_at"), item.mounted_at.map((m) => h("code", {}, m)).flatMap((c) => [c, " "])] : null,
    item.held_by.length ? [t("disks.used_by"), item.held_by.join(", ")] : null,
  ];
  const why = item.protected_reasons.length
    ? h("div", {}, h("h4", {}, t("disks.reasons")), h("ul", {}, item.protected_reasons.map((r) => h("li", {}, r))))
    : h("p", { class: "muted" }, t("disks.nothing_protects"));
  return h("div", {}, properties(props), why);
}

export async function load() {
  const [summary, volumes] = await Promise.all([api.summary(), api.volumes().catch(() => [])]);
  return { summary, volumes };
}

export function render(data, { reload }) {
  const { summary, volumes } = data;
  const root = h("div", { class: "page" });
  const bar = pageBar(t("nav.disks"), button(t("app.reload"), { iconName: "refresh", onClick: reload }));
  root.append(bar);
  if (!summary.disks.length) {
    root.append(h("p", { class: "muted pad" }, t("disks.none")));
    return root;
  }
  if (summary.raids.length) root.append(h("div", { class: "widget-stack" }, summary.raids.map(raidCard)));

  const rows = rowsOf(summary);
  const volumeOf = (r) => summary.volumes.find((v) => v.source === `/dev/${r.item.name}`);
  const usageCell = (r) => {
    const v = volumeOf(r);
    if (!v) return "";
    const room = v.used_bytes + v.available_bytes;
    return progress(room ? v.used_bytes / room : 0, `${fmt.size(v.used_bytes)} / ${fmt.size(v.total_bytes)}`);
  };
  if (!rows.some((r) => r.key === selectedKey)) selectedKey = rows[0].key;
  const below = h("div", { class: "disks-below" });
  const tableHolder = h("div", {});

  function draw() {
    const current = rows.find((r) => r.key === selectedKey);
    bar.querySelectorAll(".action").forEach((b) => b.remove());
    actionButtons(summary, current, reload).forEach((b) => {
      b.classList.add("action");
      bar.append(b);
    });
    clear(tableHolder).append(
      grid(
        [
          {
            title: t("disks.col.device"),
            cell: (r) => h("span", { class: r.kind === "part" ? "indent" : "strong" }, icon(r.kind === "disk" ? "disk" : "part"), r.item.name),
          },
          { title: t("disks.col.type"), cell: (r) => (r.kind === "disk" ? t(`disks.kind.${r.item.kind}`) : t("disks.part", { n: r.item.number })) },
          { title: t("disks.col.size"), cell: (r) => fmt.size(r.kind === "disk" ? r.item.size_bytes : r.item.size_sectors * SECTOR), class: "num" },
          { title: t("disks.col.model"), cell: (r) => (r.kind === "disk" ? r.item.model || "" : "") },
          { title: t("disks.col.usage"), cell: usageCell, class: "usage" },
          { title: t("disks.col.mounted"), cell: (r) => r.item.mounted_at.map((m) => h("code", {}, m)).flatMap((c) => [c, " "]) },
          { title: t("disks.col.state"), cell: (r) => stateCell(r.item) },
        ],
        rows,
        {
          onSelect: (r) => {
            selectedKey = r.key;
            draw();
          },
          isSelected: (r) => r.key === selectedKey,
          rowClass: (r) => r.kind,
        },
      ),
    );
    clear(below).append(
      panel(`${t("disks.layout")} – ${current.disk.name}`, legend(), layoutBar(current.disk, selectedKey)),
      panel(t("disks.details"), details(current)),
    );
  }
  draw();
  root.append(tableHolder, below, volumesPanel(volumes, reload));
  return root;
}
