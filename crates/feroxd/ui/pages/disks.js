// The disks page, laid out like the disk manager of Windows: the table of volumes on top, and under it one line per
// disk (or array): the label of the disk at the left, then its partitions side by side as wide as they are big, and the
// unallocated room in black. A separator between the two parts is dragged with the mouse. Right click on anything (or
// the Menu key) opens what can be done to it; what cannot be done stays in the menu, greyed, with the reason.

import { h, icon, clear } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { button, openDialog, field, toast } from "../components.js";
import { api } from "../api.js";
import { can } from "../perm.js";
import { diskRows, treeRows, findBlock, actionsFor, layoutOfArray, natureOf, usageOf, SECTOR } from "../disk-model.js";
import { openMenu } from "../contextmenu.js";
import { splitter } from "../splitter.js";
import { runAction, ACTION_ICON } from "./storage-wizards.js";
import { smartDialog, hasSmart } from "./smart-dialog.js";

let selection = [];
const BLOCKS = ".dblock, .dlabel";

export async function load() {
  const [summary, volumes, names] = await Promise.all([api.summary(), api.volumes().catch(() => []), api.names().catch(() => ({}))]);
  return { summary, volumes, names };
}

/** A small bar of how full a file system is, with its percentage. */
function usageBar(ratio) {
  if (ratio === null) return null;
  const pct = Math.round(ratio * 100);
  const fill = h("i", { class: `ufill ${pct >= 90 ? "high" : pct >= 75 ? "mid" : "low"}` });
  fill.style.width = `${pct}%`;
  return h("span", { class: "ubar", title: `${pct} %`, role: "img", "aria-label": `${pct} %` }, fill);
}

/** The window to give a disk, an array or a partition a name of one's own. */
function nameDialog(item, current, reload) {
  const input = h("input", { id: "dm-name", type: "text", maxlength: "40", autocomplete: "off" });
  input.value = current || "";
  openDialog({
    title: t("disks.name_title", { name: item.name }),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, field("dm-name", t("disks.name_label"), input)),
    actions: [
      {
        label: t("settings.save"),
        kind: "primary",
        run: async () => {
          await api.setName(item.id, input.value.trim());
          toast(t("disks.name_saved"));
          reload();
        },
      },
    ],
  });
}

/** What the model says when an entry is not available, as a sentence: a code of ours, or the text of the server. */
function reasonText(reason) {
  const key = `disks.why.${reason}`;
  const text = t(key);
  return text === key ? reason : text;
}

function layoutName(layout) {
  if (layout === "simple") return t("disks.layout.simple");
  return layout.replace("raid", "RAID ").trim();
}

function statusText(status) {
  if (status === "mounted") return t("disks.st.healthy");
  if (status.startsWith("activity:")) {
    const [, action, percent] = status.split(":");
    return t("disks.st.activity", { action: t(`raid.action.${action}`), percent });
  }
  return t(`disks.st.${status}`);
}

/** What a partition nothing here uses holds: `raid:md9`, `fs:ext2/3/4`, `swap`, `lvm`, `luks`. */
function holdsText(code) {
  const [kind, what] = code.split(/:(.*)/);
  if (kind === "raid") return t("disks.st.held_raid", { array: what });
  if (kind === "fs") return t("disks.st.held_fs", { kind: what });
  return t(`disks.st.held_${kind}`);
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
    return [head, `${size}${fs}`, `${layoutName(a ? layoutOfArray(a) : "simple")} – ${status}`];
  }
  if (block.state === "member") status = t("disks.st.member", { array: (block.holders || []).join(", ") });
  else if (block.state === "held" || block.state === "dormant") status = holdsText(block.item.holds);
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
  const names = data.names || {};
  const nameOf = (item) => (item && item.id ? names[item.id] || "" : "");
  const root = h("div", { class: "page diskmgr" });
  const actionsBox = h("span", { class: "dm-actions" });
  const bar = h("div", { class: "toolbar pagebar" }, h("h2", {}, t("nav.disks")), button(t("app.reload"), { iconName: "refresh", onClick: reload }), actionsBox);
  const volPane = h("div", { class: "vol-pane" });
  const graphPane = h("div", { class: "graph-pane" });
  const info = h("div", { class: "dm-info", role: "status" });
  const panes = h("div", { class: "panes" }, volPane, graphPane, info);
  root.append(bar, panes);
  // the graphic view sits at the bottom; its handle sets how tall it may get, the table takes the rest
  graphPane.append(
    splitter({ name: "graph", label: t("disks.resize"), axis: "y", frame: panes, cssVar: "--graph-h", from: "end", min: 90, maxShare: 0.8, keep: 90, fallback: 340 }),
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

  // what the server says uses each mounted device selected (asked once, when it is selected)
  const usages = {};
  const askUsage = () => {
    if (selection.length !== 1) return;
    const found = findBlock(summary, selection[0], volumes);
    const block = found && found.block;
    if (!block || usages[block.name] !== undefined || !(block.item && block.item.mounted_at && block.item.mounted_at.length)) return;
    usages[block.name] = null;
    api
      .deviceUsage(block.name)
      .then((u) => {
        usages[block.name] = u;
        if (selection.length === 1 && selection[0] === found.block.id) {
          drawActions();
        }
      })
      .catch(() => {
        delete usages[block.name];
      });
  };

  const ctx = () => ({ summary, volumes, reload, selection: [...selection], usages });

  function select(id, additive) {
    if (additive) selection = selection.includes(id) ? selection.filter((x) => x !== id) : [...selection, id];
    else selection = [id];
    draw(id);
  }

  /** The disk whose health can be read, when exactly one is selected. */
  function smartTarget() {
    if (selection.length !== 1 || !can("disks.view")) return null;
    const found = findBlock(summary, selection[0], volumes);
    const name = found && (found.block ? found.block.name : found.row.item.name);
    return hasSmart(name) ? name : null;
  }

  function menuItems() {
    const entries = actionsFor(summary, selection, volumes, usages).filter((a) => allowedByRole(a.id));
    const items = entries.map((a) => ({
      label: t(`act.${a.id}`),
      iconName: ACTION_ICON[a.id],
      disabled: !a.enabled,
      reason: a.enabled ? "" : reasonText(a.reason),
      danger: a.blocked || ["deletePartition", "dissolveRaid", "format", "removeVolume"].includes(a.id),
      onClick: () => runAction(a.id, ctx()),
    }));
    if (items.length) items.push({ separator: true });
    const smart = smartTarget();
    if (smart) items.push({ label: t("smart.title"), iconName: "info", onClick: () => smartDialog(smart) });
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
    if (["format", "deletePartition", "prepareDisk", "newPartition", "resize"].includes(id)) return can("disks.manage");
    if (["createRaid", "addToRaid", "dissolveRaid", "stopRaid"].includes(id)) return can("raid.manage");
    if (["newVolume", "removeVolume", "unmount", "mountVolume"].includes(id)) return can("volumes.manage");
    if (id === "newSimpleVolume") return can("disks.manage");
    return true;
  }

  // ---------------------------------------------------------------------------------------------- the table
  // devices, disks and partitions one inside the other, in the manner of lsblk
  function typeText(r) {
    if (r.depth === 0) return r.kind === "array" ? layoutName(layoutOfArray(r.row && r.row.array)) : t("disks.kind.disk");
    if (r.kind === "free") return t("disks.unallocated");
    return t("disks.lg.part");
  }
  function stateText(r) {
    if (!r.block) return r.heldBy && r.heldBy.length ? t("disks.st.member", { array: r.heldBy.join(", ") }) : r.depth === 0 ? t("disks.online") : "";
    return blockLines(r.block)[2] || blockLines(r.block)[1];
  }
  function drawVolumes() {
    const list = treeRows(summary, volumes);
    const columns = [
      [t("disks.col.device"), (r) => {
        const branch = r.depth ? h("span", { class: "tree" }, r.last ? "└─" : "├─") : null;
        const nat = r.block ? natureOf(r.block) : r.kind === "array" ? "raid" : "disk";
        return h("span", { class: "dm-cell" }, branch, h("i", { class: `sw ${nat}` }), icon(r.kind === "array" ? "raid" : r.depth ? "part" : "disk"), r.kind === "free" ? h("span", { class: "muted" }, t("disks.unallocated")) : r.name);
      }],
      [t("disks.col.label"), (r) => nameOf(r.item)],
      [t("disks.col.type"), typeText],
      [t("disks.col.size"), (r) => fmt.size(r.sizeBytes), "num"],
      [t("disks.col.fs"), (r) => (r.block && r.block.fs ? r.block.fs.type : "")],
      [t("disks.col.mounted"), (r) => (r.block && r.block.fs && r.block.fs.mount ? h("code", {}, r.block.fs.mount) : "")],
      [t("disks.col.use"), (r) => (r.block ? usageBar(usageOf(r.block)) : null)],
      [t("disks.col.status"), stateText],
    ];
    const head = h("tr", {}, columns.map(([title, , cls]) => h("th", { scope: "col", class: cls || "" }, title)));
    const body = h("tbody", {});
    for (const r of list) {
      const picked = selection.includes(r.id);
      const tr = h("tr", { class: `${picked ? "selected" : ""} depth-${r.depth}`, tabindex: "0", "aria-selected": String(picked) }, columns.map(([, cell, cls]) => h("td", { class: cls || "" }, cell(r))));
      if (r.block || r.row) attach(tr, r.id);
      body.append(tr);
    }
    const wrap = h("div", { class: "vol-scroll" }, h("table", { class: "grid vol-grid" }, h("thead", {}, head), body));
    clear(volPane).append(wrap);
  }

  // ----------------------------------------------------------------------------------------------- the disks
  function blockEl(block) {
    const lines = blockLines(block);
    const given = nameOf(block.item);
    // the coloured bar carries the name given to the block; a click on it renames it
    const head = h("div", { class: "dhead", title: block.item && can("disks.manage") ? t("disks.name_click") : "" }, block.state === "system" || block.state === "held" ? icon("lock") : null, given ? h("span", { class: "dlabel-text" }, given) : null);
    if (block.item && block.item.id && can("disks.manage")) {
      head.classList.add("named");
      head.addEventListener("click", (e) => {
        e.stopPropagation();
        nameDialog(block.item, given, reload);
      });
    }
    const el = h(
      "div",
      { class: `dblock ${classOf(block)} n-${natureOf(block)}${selection.includes(block.id) ? " selected" : ""}`, tabindex: "-1", role: "button", "aria-pressed": String(selection.includes(block.id)), title: [given, ...lines].filter(Boolean).join("\n") },
      head,
      h("div", { class: "dbody" }, lines.map((line, i) => h("div", { class: i === 0 && block.type !== "free" ? "dname" : "dline" }, line)), usageBar(usageOf(block))),
    );
    el.style.setProperty("flex", `${Math.max(block.sizeSectors, 1)} 1 0`);
    attach(el, block.id);
    return el;
  }

  function drawDisks() {
    const lines = rows.map((row) => {
      const selected = selection.includes(row.id);
      const kind = row.kind === "array" ? layoutName(layoutOfArray(row.array)) : t("disks.basic");
      const state = row.kind === "array" ? (row.array && row.array.degraded ? t("disks.st.degraded") : t("disks.online")) : t("disks.online");
      const given = nameOf(row.item);
      const label = h(
        "div",
        { class: `dlabel${selected ? " selected" : ""}`, tabindex: "-1", role: "button", "aria-pressed": String(selected) },
        h("div", { class: "dlname" }, icon(row.kind === "array" ? "raid" : "disk"), row.kind === "array" ? `${t("disks.array")} ${row.name}` : `${t("disks.disk")} ${row.name}`),
        given ? h("div", { class: "dlgiven" }, given) : null,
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
      h("span", {}, h("i", { class: "sw system" }), t("disks.lg.system")),
      h("span", {}, h("i", { class: "sw feroxd" }), t("disks.lg.feroxd")),
      h("span", {}, h("i", { class: "sw raid" }), t("disks.lg.raid")),
      h("span", {}, h("i", { class: "sw other" }), t("disks.lg.other")),
      h("span", {}, icon("lock"), t("disks.lg.locked")),
    );
    const handle = graphPane.querySelector(".splitter");
    graphPane.replaceChildren(...(handle ? [handle] : []), h("div", { class: "graph-rows" }, ...lines, legend));
  }

  // ------------------------------------------------------------------------------------- toolbar and information
  function drawActions() {
    const entries = actionsFor(summary, selection, volumes, usages).filter((a) => allowedByRole(a.id));
    clear(actionsBox);
    for (const a of entries) {
      const b = button(t(`act.${a.id}`), { iconName: ACTION_ICON[a.id], disabled: !a.enabled, onClick: () => runAction(a.id, ctx()) });
      if (a.blocked) {
        // greyed and red, but it can be clicked: the window tells what uses the volume
        b.classList.add("blocked");
        b.setAttribute("aria-disabled", "true");
        b.title = t("disks.why.unmount_busy");
      }
      if (!a.enabled && a.reason) b.title = reasonText(a.reason);
      actionsBox.append(b);
    }
    const smart = smartTarget();
    if (smart) actionsBox.append(button(t("smart.title"), { iconName: "info", onClick: () => smartDialog(smart) }));
    actionsBox.append(button(t("act.properties"), { iconName: "info", onClick: () => runAction("properties", ctx()), disabled: !selection.length }));
  }

  function drawInfo() {
    void nameOf;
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
    askUsage();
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
