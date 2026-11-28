// The disks page, laid out like the disk manager of Windows: the table of volumes on top, and under it one line per
// disk (or array): the label of the disk at the left, then its partitions side by side as wide as they are big, and the
// unallocated room in black. A separator between the two parts is dragged with the mouse. Right click on anything (or
// the Menu key) opens what can be done to it; what cannot be done stays in the menu, greyed, with the reason.

import { h, icon, clear } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { button } from "../components.js";
import { api } from "../api.js";
import { can } from "../perm.js";
import { diskRows, volumeRows, findBlock, actionsFor, SECTOR } from "../disk-model.js";
import { openMenu } from "../contextmenu.js";
import { splitter } from "../splitter.js";
import { runAction, ACTION_ICON } from "./storage-wizards.js";

let selection = [];
const BLOCKS = ".dblock, .dlabel";

export async function load() {
  const [summary, volumes] = await Promise.all([api.summary(), api.volumes().catch(() => [])]);
  return { summary, volumes };
}

/** What the model says when an entry is not available, as a sentence: a code of ours, or the text of the server. */
function reasonText(reason) {
  const key = `disks.why.${reason}`;
  const text = t(key);
  return text === key ? reason : text;
}

function layoutName(layout) {
  if (layout === "simple") return t("disks.layout.simple");
  return layout.replace("raid", "RAID ");
}

function statusText(status) {
  if (status === "mounted") return t("disks.st.healthy");
  if (status.startsWith("activity:")) {
    const [, action, percent] = status.split(":");
    return t("disks.st.activity", { action: t(`raid.action.${action}`), percent });
  }
  return t(`disks.st.${status}`);
}

/** The three lines in a block of the graphic view: what it is, how big, and how it is doing. */
function blockLines(block) {
  const size = fmt.size(block.sizeSectors * SECTOR);
  if (block.type === "free") return [size, t("disks.unallocated")];
  if (block.type === "blank") return [block.name, `${size}`, t("disks.st.blank")];
  const fs = block.fs ? ` ${block.fs.type}` : "";
  const head = block.fs && block.fs.mount ? `${block.name} (${block.fs.mount})` : block.name;
  let status;
  if (block.type === "array") {
    const a = block.array;
    status = a && a.activity ? statusText(`activity:${a.activity.action}:${Math.round(a.activity.percent ?? 0)}`) : a && a.degraded ? t("disks.st.degraded") : block.state === "system" ? t("disks.st.system") : t("disks.st.healthy");
    return [head, `${size}${fs}`, `${layoutName(a ? `raid${(a.level || "").replace("raid", "")}` : "simple")} – ${status}`];
  }
  if (block.state === "member") status = t("disks.st.member", { array: (block.holders || []).join(", ") });
  else if (block.state === "system") status = t("disks.st.system");
  else if (block.state === "mounted") status = t("disks.st.mounted");
  else status = t("disks.st.unused");
  return [head, `${size}${fs}`, status];
}

function classOf(block) {
  if (block.type === "free") return "unalloc";
  if (block.type === "array") return "raid";
  if (block.state === "member") return "member";
  if (block.type === "blank") return "blank";
  return "part";
}

export function render(data, { reload }) {
  const { summary, volumes } = data;
  const root = h("div", { class: "page diskmgr" });
  const actionsBox = h("span", { class: "dm-actions" });
  const bar = h("div", { class: "toolbar pagebar" }, h("h2", {}, t("nav.disks")), button(t("app.reload"), { iconName: "refresh", onClick: reload }), actionsBox);
  const volPane = h("div", { class: "vol-pane" });
  const graphPane = h("div", { class: "graph-pane" });
  const info = h("div", { class: "dm-info", role: "status" });
  const panes = h("div", { class: "panes" }, volPane, graphPane, info);
  root.append(bar, panes);
  volPane.append(
    splitter({ name: "volumes", label: t("disks.resize"), axis: "y", frame: panes, cssVar: "--vol-h", from: "start", min: 70, maxShare: 0.7, keep: 150, fallback: 170 }),
  );

  if (!summary.disks.length) {
    root.append(h("p", { class: "muted pad" }, t("disks.none")));
    return root;
  }

  const rows = diskRows(summary, volumes);
  const known = new Set(rows.flatMap((r) => [r.id, ...r.blocks.map((b) => b.id)]));
  selection = selection.filter((id) => known.has(id));
  if (!selection.length) {
    const first = rows[0] && rows[0].blocks[0];
    selection = first ? [first.id] : [];
  }

  const ctx = () => ({ summary, volumes, reload, selection: [...selection] });

  function select(id, additive) {
    if (additive) selection = selection.includes(id) ? selection.filter((x) => x !== id) : [...selection, id];
    else selection = [id];
    draw(id);
  }

  function menuItems() {
    const entries = actionsFor(summary, selection, volumes).filter((a) => allowedByRole(a.id));
    const items = entries.map((a) => ({
      label: t(`act.${a.id}`),
      iconName: ACTION_ICON[a.id],
      disabled: !a.enabled,
      reason: a.enabled ? "" : reasonText(a.reason),
      danger: ["deletePartition", "dissolveRaid", "format", "removeVolume"].includes(a.id),
      onClick: () => runAction(a.id, ctx()),
    }));
    if (items.length) items.push({ separator: true });
    items.push({ label: t("act.properties"), iconName: "info", onClick: () => runAction("properties", ctx()) });
    return items;
  }

  function openFor(id, x, y, restore) {
    if (!selection.includes(id)) selection = [id];
    draw(id, true);
    openMenu({ x, y, items: menuItems(), restore: restore && restore.isConnected ? restore : document.querySelector(`[data-focus-key="${CSS.escape(id)}"]`), label: t("disks.actions") });
  }

  function openFromKeyboard(id, el) {
    const box = el.getBoundingClientRect();
    openFor(id, box.left + 8, box.bottom - 4, el);
  }

  function attach(el, id) {
    el.dataset.id = id;
    el.dataset.focusKey = id;
    el.addEventListener("click", (e) => select(id, e.ctrlKey || e.metaKey || e.shiftKey));
    el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      openFor(id, e.clientX, e.clientY, el);
    });
    el.addEventListener("keydown", (e) => {
      if (e.key === "Enter" || e.key === " ") {
        e.preventDefault();
        select(id, e.ctrlKey || e.metaKey);
      } else if (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey)) {
        e.preventDefault();
        openFromKeyboard(id, el);
      }
    });
  }

  function allowedByRole(id) {
    if (["format", "deletePartition", "prepareDisk", "newPartition"].includes(id)) return can("disks.manage");
    if (["createRaid", "addToRaid", "dissolveRaid", "stopRaid"].includes(id)) return can("raid.manage");
    if (["newVolume", "removeVolume"].includes(id)) return can("volumes.manage");
    if (id === "newSimpleVolume") return can("disks.manage");
    return true;
  }

  // ---------------------------------------------------------------------------------------------- the table
  function drawVolumes() {
    const list = volumeRows(summary, volumes);
    const columns = [
      [t("disks.col.volume"), (r) => h("span", { class: "dm-cell" }, icon(r.layout === "simple" ? "disk" : "raid"), r.name)],
      [t("disks.col.device"), (r) => r.device],
      [t("disks.col.layout"), (r) => layoutName(r.layout)],
      [t("disks.col.fs"), (r) => r.fs],
      [t("disks.col.status"), (r) => statusText(r.status)],
      [t("disks.col.capacity"), (r) => fmt.size(r.capacityBytes), "num"],
      [t("disks.col.free"), (r) => (r.availableBytes === null ? "" : fmt.size(r.availableBytes)), "num"],
      [t("disks.col.pct"), (r) => (r.availableBytes === null || !r.capacityBytes ? "" : `${Math.round((r.availableBytes / r.capacityBytes) * 100)} %`), "num"],
    ];
    const head = h("tr", {}, columns.map(([title, , cls]) => h("th", { scope: "col", class: cls || "" }, title)));
    const body = h("tbody", {});
    if (!list.length) body.append(h("tr", {}, h("td", { colspan: String(columns.length), class: "empty" }, t("disks.none"))));
    for (const r of list) {
      const tr = h("tr", { class: selection.includes(r.id) ? "selected" : "", tabindex: "0", "aria-selected": String(selection.includes(r.id)) }, columns.map(([, cell, cls]) => h("td", { class: cls || "", title: "" }, cell(r))));
      attach(tr, r.id);
      body.append(tr);
    }
    const wrap = h("div", { class: "vol-scroll" }, h("table", { class: "grid vol-grid" }, h("thead", {}, head), body));
    volPane.querySelectorAll(".vol-scroll").forEach((n) => n.remove());
    volPane.prepend(wrap);
  }

  // ----------------------------------------------------------------------------------------------- the disks
  function blockEl(block) {
    const lines = blockLines(block);
    const el = h(
      "div",
      { class: `dblock ${classOf(block)}${selection.includes(block.id) ? " selected" : ""}`, tabindex: "-1", role: "button", "aria-pressed": String(selection.includes(block.id)), title: lines.join("\n") },
      h("div", { class: "dhead" }, block.state === "system" ? icon("lock") : null),
      h("div", { class: "dbody" }, lines.map((line, i) => h("div", { class: i === 0 && block.type !== "free" ? "dname" : "dline" }, line))),
    );
    el.style.setProperty("flex", `${Math.max(block.sizeSectors, 1)} 1 0`);
    attach(el, block.id);
    return el;
  }

  function drawDisks() {
    const lines = rows.map((row) => {
      const selected = selection.includes(row.id);
      const kind = row.kind === "array" ? layoutName(`raid${(row.array ? row.array.level : "").replace("raid", "")}`) : t("disks.basic");
      const state = row.kind === "array" ? (row.array && row.array.degraded ? t("disks.st.degraded") : t("disks.online")) : t("disks.online");
      const label = h(
        "div",
        { class: `dlabel${selected ? " selected" : ""}`, tabindex: "-1", role: "button", "aria-pressed": String(selected) },
        h("div", { class: "dlname" }, icon(row.kind === "array" ? "raid" : "disk"), row.kind === "array" ? `${t("disks.array")} ${row.name}` : `${t("disks.disk")} ${row.name}`),
        h("div", {}, kind),
        h("div", {}, fmt.size(row.sizeBytes)),
        h("div", {}, state),
      );
      attach(label, row.id);
      return h("div", { class: "drow", role: "group", "aria-label": row.name }, label, h("div", { class: "dblocks" }, row.blocks.map(blockEl)));
    });
    const legend = h(
      "div",
      { class: "dm-legend" },
      h("span", {}, h("i", { class: "sw unalloc" }), t("disks.unallocated")),
      h("span", {}, h("i", { class: "sw part" }), t("disks.lg.part")),
      h("span", {}, h("i", { class: "sw raid" }), t("disks.lg.raid")),
      h("span", {}, h("i", { class: "sw member" }), t("disks.lg.member")),
      h("span", {}, icon("lock"), t("disks.lg.system")),
    );
    graphPane.replaceChildren(...lines, legend);
  }

  // ------------------------------------------------------------------------------------- toolbar and information
  function drawActions() {
    const entries = actionsFor(summary, selection, volumes).filter((a) => allowedByRole(a.id));
    clear(actionsBox);
    for (const a of entries) {
      const b = button(t(`act.${a.id}`), { iconName: ACTION_ICON[a.id], disabled: !a.enabled, onClick: () => runAction(a.id, ctx()) });
      if (!a.enabled && a.reason) b.title = reasonText(a.reason);
      actionsBox.append(b);
    }
    actionsBox.append(button(t("act.properties"), { iconName: "info", onClick: () => runAction("properties", ctx()), disabled: !selection.length }));
  }

  function drawInfo() {
    const found = selection.map((id) => findBlock(summary, id, volumes)).filter(Boolean);
    if (!found.length) {
      info.textContent = t("disks.pick");
      return;
    }
    if (found.length > 1) {
      info.textContent = t("disks.n_selected", { n: found.length });
      return;
    }
    const { row, block } = found[0];
    const item = block ? block.item : row.item;
    const why = item && item.protected_reasons && item.protected_reasons.length ? ` – ${t("disks.protected")}: ${item.protected_reasons.join("; ")}` : "";
    const what = block ? blockLines(block).join(" · ") : `${row.name} · ${fmt.size(row.sizeBytes)}`;
    info.textContent = `${what}${why}`;
  }

  function draw(focusId, keepFocusOn) {
    drawVolumes();
    drawDisks();
    drawActions();
    drawInfo();
    const first = graphPane.querySelector(".dblock, .dlabel");
    if (first && !graphPane.querySelector("[tabindex='0']")) first.tabIndex = 0;
    if (focusId && !keepFocusOn) {
      const el = root.querySelector(`.graph-pane [data-focus-key="${CSS.escape(focusId)}"]`) || root.querySelector(`[data-focus-key="${CSS.escape(focusId)}"]`);
      if (el) el.focus({ preventScroll: true });
    }
  }

  // arrows move between the blocks (left and right along a disk, up and down between disks)
  graphPane.addEventListener("keydown", (e) => {
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) return;
    const here = document.activeElement;
    if (!here || !graphPane.contains(here)) return;
    const lines = [...graphPane.querySelectorAll(".drow")].map((r) => [...r.querySelectorAll(".dlabel, .dblock")]);
    const y = lines.findIndex((l) => l.includes(here));
    if (y < 0) return;
    const x = lines[y].indexOf(here);
    let next = null;
    if (e.key === "ArrowLeft") next = lines[y][x - 1];
    else if (e.key === "ArrowRight") next = lines[y][x + 1];
    else if (e.key === "ArrowUp") next = lines[y - 1] && lines[y - 1][Math.min(x, lines[y - 1].length - 1)];
    else next = lines[y + 1] && lines[y + 1][Math.min(x, lines[y + 1].length - 1)];
    if (next) {
      e.preventDefault();
      next.focus();
    }
  });
  // a right click on the empty part of the graphic view opens nothing: Windows does not either
  graphPane.addEventListener("contextmenu", (e) => {
    if (!e.target.closest(BLOCKS)) e.preventDefault();
  });

  draw();
  return root;
}
