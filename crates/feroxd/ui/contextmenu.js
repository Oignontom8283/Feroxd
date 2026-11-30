// The menu that opens under the pointer (right click, or the Menu key) with what can be done to what was clicked.
// An entry that is not available stays in the menu, greyed, with the reason under it. An entry can hold a submenu,
// opened when the pointer rests on it (or with → and Enter), as in Windows. Arrow keys move, Enter chooses, ← closes a
// submenu, Escape closes everything and gives the focus back.

import { h, icon } from "./dom.js";

const HOVER_DELAY = 250;
let current = null; // {panels: [element], cleanup, restore}

/** Closes the menu that is open, if any. */
export function closeMenu() {
  if (!current) return;
  const { panels, cleanup, restore } = current;
  current = null;
  cleanup();
  for (const p of panels) p.remove();
  if (restore && restore.isConnected) restore.focus();
}

/** Closes the submenus deeper than `level` (0: the main menu stays). */
function closeFrom(level) {
  if (!current) return;
  while (current.panels.length > level + 1) current.panels.pop().remove();
}

function place(panel, x, y, besides = null) {
  const box = panel.getBoundingClientRect();
  let left = x;
  let top = y;
  // a submenu goes to the right of its entry, or to its left when the window is too narrow
  if (besides && left + box.width > window.innerWidth - 4) left = besides.left - box.width + 2;
  panel.style.left = `${Math.max(4, Math.min(left, window.innerWidth - box.width - 4))}px`;
  panel.style.top = `${Math.max(4, Math.min(top, window.innerHeight - box.height - 4))}px`;
}

/** One panel of the menu (the main one or a submenu), with its entries. */
function buildPanel(items, level, label) {
  const panel = h("div", { class: "ctxmenu", role: "menu", "aria-label": label, tabindex: "-1" });
  const entries = [];
  let timer = 0;
  const openSub = (entry, item, focusFirst) => {
    clearTimeout(timer);
    if (!current) return;
    if (current.panels[level + 1] && current.panels[level + 1]._owner === entry) {
      if (focusFirst) current.panels[level + 1]._focusFirst();
      return;
    }
    closeFrom(level);
    const sub = buildPanel(item.items, level + 1, item.label);
    sub._owner = entry;
    document.body.append(sub);
    const r = entry.getBoundingClientRect();
    place(sub, r.right - 2, r.top - 3, r);
    current.panels.push(sub);
    entry.setAttribute("aria-expanded", "true");
    if (focusFirst) sub._focusFirst();
  };
  for (const item of items) {
    if (item.separator) {
      panel.append(h("div", { class: "ctx-sep", role: "separator" }));
      continue;
    }
    const hasSub = Array.isArray(item.items) && item.items.length > 0;
    const entry = h(
      "button",
      {
        type: "button",
        role: item.checked === undefined ? "menuitem" : "menuitemcheckbox",
        class: `ctx-item${item.danger ? " danger" : ""}${item.disabled ? " disabled" : ""}`,
        "aria-disabled": item.disabled ? "true" : null,
        "aria-checked": item.checked === undefined ? null : String(Boolean(item.checked)),
        "aria-haspopup": hasSub ? "menu" : null,
        "aria-expanded": hasSub ? "false" : null,
        title: item.disabled && item.reason ? item.reason : null,
      },
      item.checked ? h("span", { class: "ctx-noicon ctx-check" }, "✓") : item.iconName ? icon(item.iconName) : h("span", { class: "ctx-noicon" }),
      h("span", { class: "ctx-text" }, h("span", { class: "ctx-label" }, item.label), item.disabled && item.reason ? h("span", { class: "ctx-reason" }, item.reason) : null),
      hasSub ? h("span", { class: "ctx-more", "aria-hidden": "true" }, "›") : null,
    );
    entry._open = hasSub && !item.disabled ? (focusFirst) => openSub(entry, item, focusFirst) : null;
    entry.addEventListener("click", () => {
      if (item.disabled) return;
      if (entry._open) {
        entry._open(true);
        return;
      }
      closeMenu();
      item.onClick();
    });
    entry.addEventListener("pointerenter", () => {
      clearTimeout(timer);
      if (entry._open) timer = setTimeout(() => entry._open(false), HOVER_DELAY);
      else timer = setTimeout(() => closeFrom(level), HOVER_DELAY);
    });
    entry.addEventListener("pointerleave", () => clearTimeout(timer));
    entries.push(entry);
    panel.append(entry);
  }
  const usable = () => entries.filter((e) => e.getAttribute("aria-disabled") !== "true");
  panel._focusFirst = () => (usable()[0] || panel).focus();
  const move = (delta) => {
    const list = usable();
    if (!list.length) return;
    const at = list.indexOf(document.activeElement);
    list[(at + delta + list.length) % list.length].focus();
  };
  panel.addEventListener("keydown", (event) => {
    const k = event.key;
    if (k === "Escape") closeMenu();
    else if (k === "ArrowDown") move(1);
    else if (k === "ArrowUp") move(-1);
    else if (k === "Home") usable()[0]?.focus();
    else if (k === "End") usable().at(-1)?.focus();
    else if (k === "ArrowRight" && document.activeElement && document.activeElement._open) document.activeElement._open(true);
    else if (k === "ArrowLeft" && level > 0) {
      const owner = panel._owner;
      closeFrom(level - 1);
      if (owner) {
        owner.setAttribute("aria-expanded", "false");
        owner.focus();
      }
    } else if (k === "Tab") {
      closeMenu();
      return;
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });
  return panel;
}

/**
 * Opens a menu at a position of the window. `items`: `{label, iconName?, onClick, disabled?, reason?, danger?,
 * checked?, items?}` (with `items`: a submenu) or `{separator: true}`. `restore`: the element that gets the focus back
 * when the menu closes.
 */
export function openMenu({ x, y, items, restore = null, label = "" }) {
  closeMenu();
  const menu = buildPanel(items, 0, label);
  document.body.append(menu);
  place(menu, x, y);

  const onOutside = (event) => {
    if (current && !current.panels.some((p) => p.contains(event.target))) closeMenu();
  };
  const onLeave = () => closeMenu();
  document.addEventListener("pointerdown", onOutside, true);
  window.addEventListener("blur", onLeave);
  window.addEventListener("resize", onLeave);
  window.addEventListener("scroll", onLeave, true);
  const cleanup = () => {
    document.removeEventListener("pointerdown", onOutside, true);
    window.removeEventListener("blur", onLeave);
    window.removeEventListener("resize", onLeave);
    window.removeEventListener("scroll", onLeave, true);
  };
  current = { panels: [menu], cleanup, restore };
  menu._focusFirst();
  return menu;
}

/** Opens a menu under an element (a button, a row chosen with the keyboard). */
export function openMenuAt(el, items, label = "") {
  const r = el.getBoundingClientRect();
  return openMenu({ x: r.left + 8, y: r.bottom - 2, items, restore: el, label });
}
