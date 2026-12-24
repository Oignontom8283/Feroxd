// The list of a folder in the explorer, in the manner of Windows: the details view (a header of columns and rows) or a
// grid of tiles (small icons, medium or large icons, images shown in the large ones).
//
// Fast whatever the size of the folder: only the items on screen exist (a few dozen, reused while scrolling); a
// selection only switches classes on them; which item is under the mouse, or under the selection rectangle, is
// computed from the position (every row, every tile has the same size), never by asking the page. The rectangle is
// drawn once per frame. Columns are as wide as set (the rows are not stretched to the window); their edges are
// dragged to resize them (double click: fit the content), their titles dragged to move them, clicked to sort.

import { h } from "../dom.js";
import { setFileIcon } from "../icons.js";
import { rowsInRect, tilesInRect, selectionOf, clickSelection, typeAhead, COLUMNS } from "./model.js";

const OVERSCAN = 8;
/** The pictures the server could not give, not asked again while the page lives. */
const noThumb = new Set();
const DRAG_START = 5; // pixels the mouse moves before a press becomes a drag
const AUTOSCROLL_ZONE = 28;
// the margin of a tile that is empty space: a press there starts the rectangle, the rectangle there touches nothing
const TILE_GAP_X = 3;
const TILE_GAP_Y = 2;
// selectors kept in names (a call like closest("…") would be taken for a text to translate by the tests)
const HEAD_CELL = ".fxd-hcell";
const RESIZE = ".fxd-resize";
const CELL = ".fxd-cell";

/** The tiles of the grid views: their size, the size of their icon. */
const TILES = {
  tiles: { w: 280, h: 66, icon: 48 },
  list: { w: 240, h: 28, icon: 16 },
  "icons-small": { w: 240, h: 28, icon: 16 },
  "icons-medium": { w: 108, h: 100, icon: 48 },
  "icons-large": { w: 150, h: 150, icon: 96 },
};

/**
 * options: mode (details, tiles, list, icons-small, icons-medium, icons-large), thumb(entry) (a small picture to show
 * instead of the icon in the views of big icons, or null; the icon comes back if it cannot be had), tileLines(entry)
 * (the lines under the name in the tiles view: texts or elements), entries, columns [{id, width}], sort, desc, compact, cellText(entry, id), cellTitle?(entry, id),
 * isCut(entry), title(id), emptyText, onOpen(index), onContext(event, index|null), onSelect(selection),
 * onSort(id), onColumns(columns), onColumnMenu(event), onDragItems(event, names) (a drag of selected items begins),
 * onKey(event) (keys the view does not use; return true when used).
 */
export function fileView(options) {
  const o = options;
  const grid = TILES[o.mode] || null;
  // as in Windows 11: the compact rows are close together; the others breathe, with a slightly larger icon
  // a finger needs taller rows than a mouse
  const coarse = typeof matchMedia === "function" && matchMedia("(pointer: coarse)").matches;
  const rowHeight = grid ? grid.h : coarse ? 46 : o.compact ? 24 : 34;
  const rowIcon = o.compact ? 16 : 20;
  let entries = o.entries;
  // an item is known by its key: its name, or its path for the results of a search (two can have one name)
  const keyOf = (e) => e.key ?? e.name;
  let names = entries.map(keyOf);
  let columns = o.columns.map((c) => ({ ...c }));
  let selection = new Set();
  let anchor = null;
  let focus = -1;
  let version = 0;
  let dropTarget = -1;

  const head = h("div", { class: "fxd-head", role: "row" });
  const body = h("div", { class: "fxd-body", role: "rowgroup" });
  const band = h("div", { class: "fxd-band" });
  band.hidden = true;
  const empty = h("div", { class: "fxd-empty" }, o.emptyText || "");
  const root = h("div", { class: `fxd${grid ? ` grid ${o.mode}` : ""}`, tabindex: "0", role: grid ? "listbox" : "grid", "aria-multiselectable": "true", "aria-rowcount": String(entries.length) }, grid ? null : head, body, empty);
  body.append(band);
  root.style.setProperty("--fxd-row", `${rowHeight}px`);
  root.style.setProperty("--fxd-row-icon", `${rowIcon}px`);

  // ---------------------------------------------------------------------------------------------- columns
  function layoutColumns() {
    const total = columns.reduce((s, c) => s + c.width, 0);
    root.style.setProperty("--fxd-cols", columns.map((c) => `${c.width}px`).join(" "));
    root.style.setProperty("--fxd-total", `${total}px`);
    return total;
  }
  let totalWidth = layoutColumns();
  /** How many tiles a row of the grid holds (1 for the details view). */
  const perRow = () => (grid ? Math.max(1, Math.floor(root.clientWidth / grid.w)) : 1);
  const headHeight = () => (grid ? 0 : head.offsetHeight);
  /** Where an item is, from the top left of the list. */
  const placeOf = (i) => {
    if (!grid) return { x: 0, y: i * rowHeight };
    const cols = perRow();
    return { x: (i % cols) * grid.w, y: Math.floor(i / cols) * grid.h };
  };
  const alignOf = (id) => (COLUMNS.find((c) => c.id === id) || {}).align || (["size", "total", "free"].includes(id) ? "right" : "left");

  function drawHead() {
    head.replaceChildren(
      ...columns.map((c, i) => {
        const cell = h(
          "div",
          { class: `fxd-hcell ${alignOf(c.id)}${o.sort === c.id ? " sorted" : ""}`, role: "columnheader", dataset: { col: String(i) }, "aria-sort": o.sort === c.id ? (o.desc ? "descending" : "ascending") : "none" },
          h("span", { class: "fxd-htext" }, o.title(c.id)),
          o.sort === c.id ? h("span", { class: "fxd-sort" }, o.desc ? "⌄" : "⌃") : null,
          h("span", { class: "fxd-resize", dataset: { col: String(i) }, title: "" }),
        );
        return cell;
      }),
    );
  }
  drawHead();

  // ------------------------------------------------------------------------------------------------- rows
  const pool = new Map(); // index -> row element
  const spare = [];

  function makeRow() {
    const size = grid ? grid.icon : rowIcon;
    const icon = h("img", { class: "ficon", width: String(size), height: String(size), alt: "", draggable: "false" });
    // a file without a picture (damaged, too big, no tool): its icon, and the picture is not asked again
    icon.addEventListener("error", () => {
      if (!icon.classList.contains("thumb")) return;
      noThumb.add(icon.getAttribute("src"));
      icon.classList.remove("thumb");
      const entry = entries[row._index];
      if (entry) setFileIcon(icon, entry.name, entry.kind);
    });
    const name = h("span", { class: "fxd-name" });
    const row = h("div", { class: grid ? "fxd-tile" : "fxd-row", role: grid ? "option" : "row" });
    row._icon = icon;
    row._name = name;
    row._cells = [];
    return row;
  }

  function fillRow(row, index) {
    const entry = entries[index];
    row._index = index;
    row._version = version;
    const at = placeOf(index);
    row.style.transform = `translate(${at.x}px, ${at.y}px)`;
    row.setAttribute("aria-rowindex", String(index + 1));
    if (grid) {
      const thumb = grid.icon >= 48 && o.thumb ? o.thumb(entry) : null;
      if (thumb && !noThumb.has(thumb)) {
        row._icon.classList.add("thumb");
        row._icon.setAttribute("loading", "lazy");
        row._icon.setAttribute("src", thumb);
      } else {
        row._icon.classList.remove("thumb");
        setFileIcon(row._icon, entry.name, entry.kind);
      }
      row._name.textContent = o.cellText(entry, "name");
      if (o.mode === "tiles") {
        const lines = (o.tileLines ? o.tileLines(entry) : []).filter((l) => l !== null && l !== "");
        row.replaceChildren(row._icon, h("span", { class: "fxd-lines" }, row._name, ...lines.map((l) => (typeof l === "string" ? h("span", { class: "fxd-line" }, l) : l))));
      } else {
        row.replaceChildren(row._icon, row._name);
      }
      row.title = o.cellTitle ? o.cellTitle(entry) : "";
      return;
    }
    const cells = columns.map((c) => {
      if (c.id === "name") {
        setFileIcon(row._icon, entry.name, entry.kind);
        row._name.textContent = o.cellText(entry, "name");
        return h("div", { class: "fxd-cell name", role: "gridcell" }, row._icon, row._name);
      }
      return h("div", { class: `fxd-cell ${alignOf(c.id)}`, role: "gridcell" }, o.cellText(entry, c.id));
    });
    row.replaceChildren(...cells);
    row.title = o.cellTitle ? o.cellTitle(entry) : "";
  }

  function paintRow(row) {
    const i = row._index;
    const entry = entries[i];
    const selected = selection.has(keyOf(entry));
    row.classList.toggle("sel", selected);
    row.classList.toggle("focus", i === focus);
    row.classList.toggle("cut", Boolean(o.isCut && o.isCut(entry)));
    row.classList.toggle("drop", i === dropTarget);
    row.setAttribute("aria-selected", String(selected));
  }

  let renderQueued = false;
  function queueRender() {
    if (renderQueued) return;
    renderQueued = true;
    requestAnimationFrame(() => {
      renderQueued = false;
      render();
    });
  }

  let laidCols = 0;
  function render() {
    const view = root.clientHeight;
    const top = root.scrollTop;
    const cols = perRow();
    if (grid && cols !== laidCols) {
      // the window changed width: the tiles move
      laidCols = cols;
      version += 1;
      setBodySize();
    }
    const first = Math.max(0, (Math.floor(top / rowHeight) - OVERSCAN) * cols);
    const last = Math.min(entries.length - 1, (Math.ceil((top + view) / rowHeight) + OVERSCAN) * cols + cols - 1);
    for (const [i, row] of pool) {
      if (i < first || i > last) {
        pool.delete(i);
        row.remove();
        spare.push(row);
      }
    }
    for (let i = first; i <= last; i += 1) {
      let row = pool.get(i);
      if (!row) {
        row = spare.pop() || makeRow();
        pool.set(i, row);
        fillRow(row, i);
        body.append(row);
      } else if (row._version !== version) {
        fillRow(row, i);
      }
      paintRow(row);
    }
  }

  function paintAll() {
    for (const row of pool.values()) paintRow(row);
  }

  function setBodySize() {
    body.style.height = `${Math.ceil(entries.length / perRow()) * rowHeight}px`;
    empty.hidden = entries.length > 0;
    root.setAttribute("aria-rowcount", String(entries.length));
  }
  setBodySize();

  // ------------------------------------------------------------------------------------------------- where
  /** The row under a point of the window: its index, or -1 when the point is on the empty part. */
  function hit(clientX, clientY) {
    const r = body.getBoundingClientRect();
    const x = clientX - r.left;
    const y = clientY - r.top;
    if (grid) {
      const cols = perRow();
      const c = Math.floor(x / grid.w);
      // the margin around a tile is empty space (the rectangle starts there)
      const inX = x - c * grid.w;
      const inY = y - Math.floor(y / grid.h) * grid.h;
      if (x < 0 || y < 0 || c >= cols || inX < TILE_GAP_X || inX > grid.w - TILE_GAP_X || inY < TILE_GAP_Y || inY > grid.h - TILE_GAP_Y) return -1;
      const i = Math.floor(y / grid.h) * cols + c;
      return i < entries.length ? i : -1;
    }
    if (x < 0 || x >= totalWidth || y < 0) return -1;
    const i = Math.floor(y / rowHeight);
    return i < entries.length ? i : -1;
  }

  function select(next, notify = true) {
    selection = next;
    paintAll();
    if (notify && o.onSelect) o.onSelect(selection);
  }

  function setFocus(i, scroll = true) {
    focus = i;
    if (scroll && i >= 0) scrollIntoView(i);
    paintAll();
  }

  function scrollIntoView(i) {
    const top = placeOf(i).y;
    const headH = headHeight();
    if (top < root.scrollTop) root.scrollTop = top;
    else if (top + rowHeight > root.scrollTop + root.clientHeight - headH) root.scrollTop = top + rowHeight - root.clientHeight + headH;
  }

  // -------------------------------------------------------------------------------------- mouse on the rows
  let press = null; // {x, y, index, pointerId, deferred}
  let marquee = null; // {x0, y0, base, toggle, lastX, lastY, range}
  let frame = 0;

  // A finger: a tap opens, a long press starts choosing (then a tap chooses or drops one, a long press on a chosen one
  // opens its menu). Scrolling is the browser's own.
  let touch = null; // {x, y, index, timer, long}
  let choosing = false;
  let lastTouchAt = 0;
  const LONG_PRESS = 450;
  function touchDown(e) {
    lastTouchAt = Date.now();
    const i = hit(e.clientX, e.clientY);
    touch = { x: e.clientX, y: e.clientY, index: i, long: false, timer: 0 };
    if (i < 0) return;
    touch.timer = setTimeout(() => {
      if (!touch) return;
      touch.long = true;
      if (navigator.vibrate) navigator.vibrate(12);
      const name = names[i];
      anchor = i;
      focus = i;
      if (choosing && selection.has(name)) {
        o.onContext({ clientX: touch.x, clientY: touch.y, preventDefault() {} }, i);
        return;
      }
      choosing = true;
      const next = new Set(selection);
      next.add(name);
      select(next);
    }, LONG_PRESS);
  }
  function touchUp() {
    const t = touch;
    touch = null;
    if (!t) return;
    clearTimeout(t.timer);
    if (t.long) return;
    if (!selection.size) choosing = false;
    if (t.index < 0) {
      choosing = false;
      select(new Set());
      return;
    }
    const name = names[t.index];
    if (choosing) {
      const next = new Set(selection);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      anchor = t.index;
      focus = t.index;
      if (!next.size) choosing = false;
      select(next);
      return;
    }
    anchor = t.index;
    focus = t.index;
    select(new Set([name]));
    o.onOpen(t.index);
  }
  root.addEventListener("pointermove", (e) => {
    if (touch && e.pointerType === "touch" && (Math.abs(e.clientX - touch.x) > DRAG_START * 2 || Math.abs(e.clientY - touch.y) > DRAG_START * 2)) {
      clearTimeout(touch.timer);
      touch = null;
    }
  });

  root.addEventListener("pointerdown", (e) => {
    if (e.pointerType === "touch" && !head.contains(e.target)) {
      touchDown(e);
      return;
    }
    if (e.button !== 0 || head.contains(e.target)) return;
    root.focus({ preventScroll: true });
    const i = hit(e.clientX, e.clientY);
    const ctrl = e.ctrlKey || e.metaKey;
    if (i >= 0) {
      const name = names[i];
      if (selection.has(name) && !ctrl && !e.shiftKey) {
        // maybe the start of a drag of the whole selection: narrow it to this item only on release
        press = { x: e.clientX, y: e.clientY, index: i, pointerId: e.pointerId, deferred: true };
      } else {
        const next = clickSelection(selection, names, i, anchor, { ctrl, shift: e.shiftKey });
        anchor = next.anchor;
        focus = i;
        select(next.selection);
        press = { x: e.clientX, y: e.clientY, index: i, pointerId: e.pointerId, deferred: false };
      }
      return;
    }
    // on the empty part: the selection rectangle
    e.preventDefault();
    const r = body.getBoundingClientRect();
    marquee = { x0: e.clientX - r.left, y0: e.clientY - r.top, base: ctrl ? new Set(selection) : new Set(), toggle: ctrl, lastX: e.clientX, lastY: e.clientY, key: "" };
    if (!ctrl) select(new Set());
    root.setPointerCapture(e.pointerId);
  });

  root.addEventListener("pointermove", (e) => {
    if (marquee) {
      marquee.lastX = e.clientX;
      marquee.lastY = e.clientY;
      if (!frame) frame = requestAnimationFrame(() => stepMarquee());
      return;
    }
    if (press && (Math.abs(e.clientX - press.x) > DRAG_START || Math.abs(e.clientY - press.y) > DRAG_START)) {
      const p = press;
      press = null;
      if (o.onDragItems && selection.size) o.onDragItems(e, [...selection], p);
    }
  });

  function stepMarquee(last = false) {
    frame = 0;
    if (!marquee) return;
    const m = marquee;
    // scrolls by itself when the mouse is near the top or the bottom
    const box = root.getBoundingClientRect();
    const headH = headHeight();
    let scrolled = false;
    if (m.lastY < box.top + headH + AUTOSCROLL_ZONE) {
      root.scrollTop -= Math.ceil((box.top + headH + AUTOSCROLL_ZONE - m.lastY) / 2);
      scrolled = true;
    } else if (m.lastY > box.bottom - AUTOSCROLL_ZONE) {
      root.scrollTop += Math.ceil((m.lastY - box.bottom + AUTOSCROLL_ZONE) / 2);
      scrolled = true;
    }
    const r = body.getBoundingClientRect();
    // kept inside the list, so that the rectangle never makes the list longer than it is
    const x = Math.max(0, Math.min(m.lastX - r.left, Math.max(totalWidth, root.clientWidth) - 1));
    const y = Math.max(0, Math.min(m.lastY - r.top, Math.max(body.offsetHeight, root.clientHeight - headH) - 1));
    const left = Math.min(m.x0, x);
    const top = Math.min(m.y0, y);
    band.hidden = false;
    band.style.transform = `translate(${left}px, ${top}px)`;
    band.style.width = `${Math.abs(x - m.x0)}px`;
    band.style.height = `${Math.abs(y - m.y0)}px`;
    // only what the rectangle really touches: the rows as wide as their columns, the tiles less their margin
    const rect = { left, top, right: left + Math.abs(x - m.x0), bottom: top + Math.abs(y - m.y0) };
    const covered = grid ? tilesInRect(rect, grid.w, grid.h, perRow(), entries.length, TILE_GAP_X, TILE_GAP_Y) : rowsInRect(rect, rowHeight, entries.length, totalWidth);
    const key = covered.length ? `${covered[0]}:${covered[covered.length - 1]}:${covered.length}` : "";
    if (key !== m.key) {
      m.key = key;
      select(selectionOf(m.base, names, covered, m.toggle));
      if (covered.length) focus = m.y0 <= y ? covered[covered.length - 1] : covered[0];
    }
    if (scrolled) {
      render();
      if (!last) frame = requestAnimationFrame(() => stepMarquee());
    }
  }

  function endPress(e) {
    if (marquee) {
      // the last position counts, even when the mouse was let go before the next frame
      if (frame) cancelAnimationFrame(frame);
      marquee.lastX = e.clientX;
      marquee.lastY = e.clientY;
      stepMarquee(true);
      marquee = null;
      band.hidden = true;
      frame = 0;
      try {
        root.releasePointerCapture(e.pointerId);
      } catch {
        // already released
      }
      return;
    }
    if (press && press.deferred) {
      anchor = press.index;
      focus = press.index;
      select(new Set([names[press.index]]));
    }
    press = null;
  }
  root.addEventListener("pointerup", (e) => (e.pointerType === "touch" ? touchUp() : endPress(e)));
  root.addEventListener("pointercancel", (e) => {
    if (e.pointerType === "touch") {
      if (touch) clearTimeout(touch.timer);
      touch = null;
    } else endPress(e);
  });

  root.addEventListener("dblclick", (e) => {
    if (head.contains(e.target)) return;
    const i = hit(e.clientX, e.clientY);
    if (i >= 0) o.onOpen(i);
  });

  root.addEventListener("contextmenu", (e) => {
    if (head.contains(e.target)) {
      e.preventDefault();
      if (o.onColumnMenu) o.onColumnMenu(e);
      return;
    }
    e.preventDefault();
    // the long press of a finger is handled above (the browser sends this event as well, after it)
    if (Date.now() - lastTouchAt < 1500) return;
    const i = hit(e.clientX, e.clientY);
    if (i >= 0 && !selection.has(names[i])) {
      anchor = i;
      focus = i;
      select(new Set([names[i]]));
    } else if (i < 0 && !(e.ctrlKey || e.metaKey)) {
      select(new Set());
    }
    o.onContext(e, i >= 0 ? i : null);
  });

  root.addEventListener("scroll", queueRender, { passive: true });
  const watcher = new ResizeObserver(queueRender);
  watcher.observe(root);

  // ---------------------------------------------------------------------------------------------- keyboard
  let typed = "";
  let typedAt = 0;
  root.addEventListener("keydown", (e) => {
    if (e.target !== root) return;
    const n = entries.length;
    const ctrl = e.ctrlKey || e.metaKey;
    const cols = perRow();
    const page = Math.max(1, Math.floor((root.clientHeight - headHeight()) / rowHeight) - 1) * cols;
    const moves = { ArrowDown: cols, ArrowUp: -cols, PageDown: page, PageUp: -page, Home: -Infinity, End: Infinity };
    if (grid) Object.assign(moves, { ArrowRight: 1, ArrowLeft: -1 });
    if (e.key in moves && n && !e.altKey) {
      e.preventDefault();
      const from = focus < 0 ? (moves[e.key] > 0 ? -1 : n) : focus;
      const to = Math.max(0, Math.min(n - 1, from + moves[e.key]));
      if (e.shiftKey) {
        const next = clickSelection(selection, names, to, anchor === null ? to : anchor, { shift: true, ctrl });
        anchor = next.anchor;
        select(next.selection);
      } else if (!ctrl) {
        anchor = to;
        select(new Set([names[to]]));
      }
      setFocus(to);
      return;
    }
    if (ctrl && e.key === " " && focus >= 0) {
      e.preventDefault();
      const next = clickSelection(selection, names, focus, anchor, { ctrl: true });
      anchor = next.anchor;
      select(next.selection);
      return;
    }
    if (ctrl && e.key.toLowerCase() === "a") {
      e.preventDefault();
      select(new Set(names));
      return;
    }
    if (e.key === "Escape" && selection.size) {
      e.preventDefault();
      select(new Set());
      return;
    }
    if (e.key === "Enter" && focus >= 0 && !e.altKey) {
      e.preventDefault();
      o.onOpen(focus);
      return;
    }
    if (o.onKey && o.onKey(e)) return;
    // the first letters of a name jump to it
    if (e.key.length === 1 && !ctrl && !e.altKey && e.key !== " ") {
      const now = Date.now();
      typed = now - typedAt > 900 ? e.key : typed + e.key;
      typedAt = now;
      const start = typed.length === 1 ? focus + 1 : Math.max(0, focus);
      const i = typeAhead(names, typed, Math.max(0, start) % Math.max(1, n));
      if (i >= 0) {
        anchor = i;
        select(new Set([names[i]]));
        setFocus(i);
      }
    }
  });

  // -------------------------------------------------------------------------------- header: sort, resize, move
  let headDrag = null;
  head.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    const handle = e.target.closest(RESIZE);
    const cell = e.target.closest(HEAD_CELL);
    if (!cell) return;
    e.preventDefault();
    const col = Number((handle || cell).dataset.col);
    headDrag = { mode: handle ? "resize" : "press", col, x: e.clientX, width: columns[col].width, moved: false };
    head.setPointerCapture(e.pointerId);
  });
  head.addEventListener("pointermove", (e) => {
    const d = headDrag;
    if (!d) return;
    const dx = e.clientX - d.x;
    if (d.mode === "resize") {
      const min = (COLUMNS.find((c) => c.id === columns[d.col].id) || { min: 40 }).min;
      columns[d.col].width = Math.max(min, Math.round(d.width + dx));
      d.moved = true;
      if (!frame) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          totalWidth = layoutColumns();
        });
      }
      return;
    }
    if (d.mode === "press" && Math.abs(dx) > DRAG_START && d.col > 0) d.mode = "move";
    if (d.mode === "move") {
      d.moved = true;
      const cell = head.children[d.col];
      cell.classList.add("moving");
      cell.style.transform = `translateX(${dx}px)`;
      d.target = dropIndex(e.clientX);
      head.querySelectorAll(HEAD_CELL).forEach((c, i) => c.classList.toggle("drop-before", i === d.target && i !== d.col && i !== d.col + 1));
      head.classList.toggle("drop-end", d.target === columns.length && d.col !== columns.length - 1);
    }
  });
  function dropIndex(clientX) {
    const x = clientX - head.getBoundingClientRect().left;
    let acc = 0;
    for (let i = 0; i < columns.length; i += 1) {
      if (x < acc + columns[i].width / 2) return Math.max(1, i);
      acc += columns[i].width;
    }
    return columns.length;
  }
  head.addEventListener("pointerup", () => {
    const d = headDrag;
    headDrag = null;
    if (!d) return;
    if (d.mode === "resize") {
      if (d.moved) o.onColumns(columns.map((c) => ({ ...c })));
      return;
    }
    if (d.mode === "move") {
      const target = d.target;
      if (target !== undefined && target !== d.col && target !== d.col + 1) {
        const [moved] = columns.splice(d.col, 1);
        columns.splice(target > d.col ? target - 1 : target, 0, moved);
        o.onColumns(columns.map((c) => ({ ...c })));
      }
      drawHead();
      head.classList.remove("drop-end");
      version += 1;
      totalWidth = layoutColumns();
      render();
      return;
    }
    o.onSort(columns[d.col].id);
  });
  head.addEventListener("dblclick", (e) => {
    const handle = e.target.closest(RESIZE);
    if (!handle) return;
    const col = Number(handle.dataset.col);
    columns[col].width = fitWidth(columns[col].id);
    totalWidth = layoutColumns();
    o.onColumns(columns.map((c) => ({ ...c })));
  });

  /** The width that shows the longest value of a column whole (measured on a canvas, not in the page). */
  function fitWidth(id) {
    const sample = body.querySelector(CELL) || root;
    const style = getComputedStyle(sample);
    const ctx = document.createElement("canvas").getContext("2d");
    ctx.font = `${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    let widest = ctx.measureText(o.title(id)).width + 24;
    const step = Math.max(1, Math.floor(entries.length / 5000));
    for (let i = 0; i < entries.length; i += step) {
      const v = o.cellText(entries[i], id);
      widest = Math.max(widest, ctx.measureText(typeof v === "string" ? v : (v && v.textContent) || "").width);
    }
    const extra = id === "name" ? 16 + 8 + 24 : 24;
    const min = (COLUMNS.find((c) => c.id === id) || { min: 40 }).min;
    return Math.max(min, Math.min(1200, Math.ceil(widest + extra)));
  }

  // ----------------------------------------------------------------------------------------------- outside
  requestAnimationFrame(render);
  return {
    el: root,
    get selection() {
      return selection;
    },
    get focus() {
      return focus;
    },
    get entries() {
      return entries;
    },
    /** Selects these names (and puts the focus on the first). */
    selectNames(list, notify = true) {
      const set = new Set(list.filter((n) => names.includes(n)));
      const first = names.findIndex((n) => set.has(n));
      anchor = first >= 0 ? first : null;
      focus = first;
      select(set, notify);
      if (first >= 0) scrollIntoView(first);
    },
    /** New entries (a reload): keeps the selection of what is still there. */
    setEntries(next) {
      entries = next;
      names = entries.map(keyOf);
      version += 1;
      selection = new Set([...selection].filter((n) => names.includes(n)));
      if (focus >= entries.length) focus = entries.length - 1;
      setBodySize();
      render();
    },
    repaint: paintAll,
    /** The index of the row under a point of the window, or -1. */
    indexAt: (x, y) => hit(x, y),
    /** Shows a row as the folder things will be dropped in (-1: none). */
    setDropTarget(i) {
      if (i === dropTarget) return;
      dropTarget = i;
      paintAll();
    },
    /**
     * A field over the name of a row, to type a new name (Enter keeps it, Escape or an empty name gives up). The part
     * before the extension is selected, as in Windows. `done(name|null)`.
     */
    editName(index, done) {
      const entry = entries[index];
      if (!entry) return;
      scrollIntoView(index);
      const input = h("input", { type: "text", class: "fxd-edit", spellcheck: "false", autocomplete: "off" });
      input.value = entry.name;
      if (grid) {
        const at = placeOf(index);
        const small = grid.icon < 48;
        input.style.transform = small ? `translate(${at.x + 26}px, ${at.y + 3}px)` : `translate(${at.x + 2}px, ${at.y + grid.icon + 10}px)`;
        input.style.width = `${small ? grid.w - 30 : grid.w - 4}px`;
        input.style.height = "22px";
      } else {
        const nameCol = columns.findIndex((c) => c.id === "name");
        const left = columns.slice(0, nameCol).reduce((sum, c) => sum + c.width, 0) + 10 + 16 + 4;
        input.style.transform = `translate(${left}px, ${index * rowHeight + 3}px)`;
        input.style.width = `${Math.max(120, columns[nameCol].width - 10 - 16 - 8)}px`;
        input.style.height = `${rowHeight - 6}px`;
      }
      body.append(input);
      input.focus();
      const dot = entry.kind === "dir" ? -1 : entry.name.lastIndexOf(".");
      input.setSelectionRange(0, dot > 0 ? dot : entry.name.length);
      let finished = false;
      const finish = (keep) => {
        if (finished) return;
        finished = true;
        const value = input.value.trim();
        input.remove();
        root.focus({ preventScroll: true });
        done(keep && value && value !== entry.name ? value : null);
      };
      input.addEventListener("keydown", (e) => {
        e.stopPropagation();
        if (e.key === "Enter") finish(true);
        else if (e.key === "Escape") finish(false);
      });
      input.addEventListener("pointerdown", (e) => e.stopPropagation());
      input.addEventListener("dblclick", (e) => e.stopPropagation());
      input.addEventListener("blur", () => finish(true));
    },
    get scrollTop() {
      return root.scrollTop;
    },
    set scrollTop(v) {
      root.scrollTop = v;
      render();
    },
    destroy() {
      watcher.disconnect();
    },
  };
}
