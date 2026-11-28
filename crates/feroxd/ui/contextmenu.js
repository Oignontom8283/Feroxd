// The menu that opens under the pointer (right click, or the Menu key) with what can be done to what was clicked.
// An entry that is not available stays in the menu, greyed, with the reason under it: nothing is hidden without being
// explained. Arrow keys move, Enter chooses, Escape closes and gives the focus back.

import { h, icon } from "./dom.js";

let current = null;

/** Closes the menu that is open, if any. */
export function closeMenu() {
  if (!current) return;
  const { menu, cleanup, restore } = current;
  current = null;
  cleanup();
  menu.remove();
  if (restore && restore.isConnected) restore.focus();
}

/**
 * Opens a menu at a position of the window. `items`: `{label, iconName?, onClick, disabled?, reason?, danger?}` or
 * `{separator: true}`. `restore`: the element that gets the focus back when the menu closes.
 */
export function openMenu({ x, y, items, restore = null, label = "" }) {
  closeMenu();
  const menu = h("div", { class: "ctxmenu", role: "menu", "aria-label": label, tabindex: "-1" });
  const entries = [];
  for (const item of items) {
    if (item.separator) {
      menu.append(h("div", { class: "ctx-sep", role: "separator" }));
      continue;
    }
    const entry = h(
      "button",
      {
        type: "button",
        role: "menuitem",
        class: `ctx-item${item.danger ? " danger" : ""}${item.disabled ? " disabled" : ""}`,
        "aria-disabled": item.disabled ? "true" : null,
        title: item.disabled && item.reason ? item.reason : null,
      },
      item.iconName ? icon(item.iconName) : h("span", { class: "ctx-noicon" }),
      h("span", { class: "ctx-text" }, h("span", { class: "ctx-label" }, item.label), item.disabled && item.reason ? h("span", { class: "ctx-reason" }, item.reason) : null),
    );
    entry.addEventListener("click", () => {
      if (item.disabled) return;
      closeMenu();
      item.onClick();
    });
    entries.push(entry);
    menu.append(entry);
  }
  document.body.append(menu);
  // inside the window, whatever the position
  const box = menu.getBoundingClientRect();
  menu.style.left = `${Math.max(4, Math.min(x, window.innerWidth - box.width - 4))}px`;
  menu.style.top = `${Math.max(4, Math.min(y, window.innerHeight - box.height - 4))}px`;

  const focusable = () => entries.filter((e) => e.getAttribute("aria-disabled") !== "true");
  const move = (delta) => {
    const list = entries;
    const at = list.indexOf(document.activeElement);
    for (let step = 1; step <= list.length; step += 1) {
      const next = list[(at + delta * step + list.length * 2) % list.length];
      if (next) {
        next.focus();
        return;
      }
    }
  };
  const onKey = (event) => {
    if (event.key === "Escape") {
      event.preventDefault();
      closeMenu();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      move(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      move(-1);
    } else if (event.key === "Home") {
      event.preventDefault();
      entries[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      entries[entries.length - 1]?.focus();
    } else if (event.key === "Tab") {
      closeMenu();
    }
  };
  const onOutside = (event) => {
    if (!menu.contains(event.target)) closeMenu();
  };
  const onLeave = () => closeMenu();
  menu.addEventListener("keydown", onKey);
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
  current = { menu, cleanup, restore };
  (focusable()[0] || menu).focus();
  return menu;
}
