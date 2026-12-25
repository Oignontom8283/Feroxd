// Pieces shared by the pages, in the manner of a classic administration console: panels with a title bar,
// dense grids, toolbars, progress bars with their text inside, and windows with a title bar.

import { h, icon, clear, movable } from "./dom.js";
import { t } from "./i18n.js";
import { openMenu } from "./contextmenu.js";

/**
 * A button of the top bar that opens a short list below it (the account, the language, the power menu).
 * `items`: `{label, iconName?, onClick?, href?, checked?}`. Only one list is open at a time; a click elsewhere or
 * Escape closes it.
 */
export function dropdown(content, items, { label = "" } = {}) {
  const list = h("ul", { role: "menu" });
  for (const item of items) {
    if (item.separator) {
      list.append(h("li", { class: "menu-sep", role: "separator" }));
      continue;
    }
    const mark = item.checked === undefined ? null : h("span", { class: "menu-noicon menu-check", "aria-hidden": "true" }, item.checked ? "✓" : "");
    const inner = [mark || (item.iconName ? icon(item.iconName) : h("span", { class: "menu-noicon" })), item.label];
    const entry = item.href
      ? h("a", { class: "menu-link", href: item.href, role: "menuitem" }, ...inner)
      : h("button", { type: "button", role: item.checked === undefined ? "menuitem" : "menuitemcheckbox", "aria-checked": item.checked === undefined ? null : String(item.checked), disabled: item.disabled ? "" : null, title: item.disabled && item.reason ? item.reason : null }, ...inner);
    entry.addEventListener("click", () => {
      close();
      if (item.onClick) item.onClick();
    });
    list.append(h("li", {}, entry));
  }
  list.hidden = true;
  const toggle = h("button", { type: "button", class: "btn", "aria-haspopup": "true", "aria-expanded": "false", "aria-label": label || null }, ...content, icon("chevron"));
  const box = h("div", { class: "menu" }, toggle, list);
  function close() {
    list.hidden = true;
    toggle.setAttribute("aria-expanded", "false");
  }
  toggle.addEventListener("click", (e) => {
    e.stopPropagation();
    const opening = list.hidden;
    document.dispatchEvent(new CustomEvent("feroxd:close-menus"));
    list.hidden = !opening;
    toggle.setAttribute("aria-expanded", String(opening));
    if (opening) list.querySelector("a, button")?.focus();
  });
  box.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !list.hidden) {
      close();
      toggle.focus();
    }
  });
  document.addEventListener("click", close);
  document.addEventListener("feroxd:close-menus", close);
  return box;
}

/** A short message in the corner. */
export function toast(message, kind = "ok") {
  const box = document.getElementById("toasts");
  if (!box) return;
  const el = h("div", { class: `toast ${kind}` }, icon(kind === "error" ? "warn" : "check"), h("span", {}, message));
  box.append(el);
  setTimeout(() => el.remove(), kind === "error" ? 9000 : 4000);
}

/** Puts text on the clipboard; over plain HTTP (no secure context) through a hidden field, as browsers allow. */
export async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    const area = h("textarea", { class: "offscreen" });
    area.value = text;
    document.body.append(area);
    area.select();
    const ok = document.execCommand("copy");
    area.remove();
    return ok;
  }
}

/** A framed message: kind is info, warn or error. */
export function notice(kind, title, ...body) {
  return h(
    "div",
    { class: `notice ${kind}`, role: kind === "error" ? "alert" : "note" },
    icon(kind === "info" ? "info" : "warn"),
    h("div", {}, title ? h("strong", {}, title) : null, ...body),
  );
}

/** A small label, with an optional icon. */
export function badge(kind, text, iconName) {
  return h("span", { class: `badge ${kind}` }, iconName ? icon(iconName) : null, text);
}

/** A panel: a title bar and a body. */
export function panel(title, ...body) {
  return h("section", { class: "panel-box" }, h("header", {}, title), h("div", { class: "panel-body-box" }, ...body));
}

/** A toolbar of buttons and controls. */
export function toolbar(...items) {
  return h("div", { class: "toolbar" }, ...items);
}

/** The bar at the top of a page: its title, then its buttons. */
export function pageBar(title, ...items) {
  return h("div", { class: "toolbar pagebar" }, h("h2", {}, title), ...items);
}

/** A toolbar button. */
export function button(label, { iconName, kind = "", onClick, disabled = false } = {}) {
  const b = h("button", { type: "button", class: `btn ${kind}`, disabled }, iconName ? icon(iconName) : null, label);
  if (onClick) b.addEventListener("click", onClick);
  return b;
}

/** "Label ......... value" rows. */
export function properties(rows) {
  return h(
    "dl",
    { class: "props" },
    rows.filter(Boolean).flatMap(([label, value]) => [h("dt", {}, label), h("dd", {}, value)]),
  );
}

/** A progress bar with its text inside. `ratio` is 0..1. */
export function progress(ratio, text) {
  const pct = Math.max(0, Math.min(1, ratio || 0)) * 100;
  const level = pct >= 90 ? "high" : pct >= 75 ? "mid" : "low";
  const fill = h("div", { class: `pfill ${level}` });
  fill.style.setProperty("width", `${pct}%`);
  return h(
    "div",
    { class: "pbar", role: "img", "aria-label": text },
    fill,
    h("div", { class: "ptext" }, text),
  );
}

/**
 * A grid. `columns`: [{title, cell: (row) => content, class?}]. `rows`: any objects. With `onSelect`, a row can be
 * selected by click or keyboard; `isSelected(row)` says which one is. `menu(row)`: the right-click menu of a row (the
 * row is selected first; the Menu key or Shift+F10 opens it too); `emptyMenu()`: the one of the empty part of the
 * grid. Returns the element that holds the table.
 */
export function grid(columns, rows, { onSelect, isSelected, rowClass, empty, menu, emptyMenu, label = "" } = {}) {
  const head = h("tr", {}, columns.map((c) => h("th", { scope: "col", class: c.class || "" }, c.title)));
  const body = h("tbody", {});
  if (!rows.length && empty) {
    body.append(h("tr", {}, h("td", { colspan: String(columns.length), class: "empty" }, empty)));
  }
  const openRowMenu = (row, x, y, restore) => {
    if (onSelect && !(isSelected && isSelected(row))) onSelect(row);
    openMenu({ x, y, items: menu(row), restore, label });
  };
  for (const row of rows) {
    const selected = isSelected ? isSelected(row) : false;
    const tr = h(
      "tr",
      {
        class: [rowClass ? rowClass(row) : "", selected ? "selected" : ""].filter(Boolean).join(" "),
        tabindex: onSelect || menu ? "0" : null,
        "aria-selected": onSelect ? String(selected) : null,
      },
      columns.map((c) => h("td", { class: c.class || "" }, c.cell(row))),
    );
    if (onSelect) {
      tr.addEventListener("click", () => onSelect(row));
    }
    tr.addEventListener("keydown", (e) => {
      if (onSelect && (e.key === "Enter" || e.key === " ")) {
        e.preventDefault();
        onSelect(row);
      } else if (menu && (e.key === "ContextMenu" || (e.key === "F10" && e.shiftKey))) {
        e.preventDefault();
        const r = tr.getBoundingClientRect();
        openRowMenu(row, r.left + 16, r.bottom - 4, null);
      }
    });
    if (menu) {
      tr.addEventListener("contextmenu", (e) => {
        e.preventDefault();
        openRowMenu(row, e.clientX, e.clientY, null);
      });
    }
    body.append(tr);
  }
  const wrap = h("div", { class: "grid-wrap" }, h("table", { class: "grid" }, h("thead", {}, head), body));
  if (emptyMenu) {
    wrap.addEventListener("contextmenu", (e) => {
      if (e.defaultPrevented) return;
      e.preventDefault();
      openMenu({ x: e.clientX, y: e.clientY, items: emptyMenu(), label });
    });
  }
  return wrap;
}

/** A form row: label at the left, control at the right, help below. */
export function field(id, label, input, help) {
  return h(
    "div",
    { class: "frow" },
    h("label", { for: id }, label),
    h("div", { class: "fcontrol" }, input, help ? h("p", { class: "help", id: `${id}-help` }, help) : null),
  );
}

export function checkbox(id, label, checked = false) {
  const input = h("input", { type: "checkbox", id });
  input.checked = checked;
  return { input, row: h("div", { class: "frow check" }, h("span", {}), h("div", { class: "fcontrol" }, input, h("label", { for: id }, label))) };
}

/**
 * Opens a window. `actions` are buttons: {label, kind: "primary"|"danger"|"", run: async () => void}.
 * If run throws, the message is shown in the window and it stays open; otherwise it closes.
 */
let floatingTop = 100;
let floatingCount = 0;

/**
 * A floating window that does not block the page (the text editor, the image viewer): several can be open, moved by
 * their title bar; the one clicked comes to the front. `tools` go in a bar under the title. Returns `{win, body, close,
 * setTitle}`.
 */
/**
 * A window that does not block the page: moved by its title, resized from its corner, made as big as the page by a
 * double click on its title (or its button). `beforeClose` may refuse to close (return false, or a promise of false):
 * an editor with changes not saved asks first.
 */
export function openFloating({ title, body, tools = null, footer = null, width = 760, height = 520, onClose, beforeClose }) {
  const titleEl = h("h2", {}, title);
  const closeButton = h("button", { type: "button", class: "win-close", "aria-label": t("app.close") }, icon("close"));
  const bigButton = h("button", { type: "button", class: "win-close win-max", "aria-label": t("app.maximize"), title: t("app.maximize") }, icon("maximize"));
  const content = h("div", { class: "float-body" }, body);
  const win = h(
    "section",
    { class: "win floating", role: "dialog", "aria-modal": "false" },
    h("header", {}, titleEl, bigButton, closeButton),
    tools ? h("div", { class: "float-tools" }, tools) : null,
    content,
    footer ? h("footer", {}, footer) : null,
  );
  const offset = (floatingCount % 6) * 24;
  floatingCount += 1;
  win.style.width = `min(96vw, ${width}px)`;
  win.style.height = `min(90vh, ${height}px)`;
  win.style.left = `max(8px, calc(50vw - ${width / 2}px + ${offset}px))`;
  win.style.top = `${Math.min(80 + offset, 200)}px`;
  const front = () => (win.style.zIndex = String((floatingTop += 1)));
  front();
  win.addEventListener("mousedown", front);
  async function close(force = false) {
    if (!win.isConnected) return;
    if (!force && beforeClose && (await beforeClose()) === false) return;
    win.remove();
    if (onClose) onClose();
  }
  const toggleBig = () => win.classList.toggle("maximized");
  closeButton.addEventListener("click", () => close());
  bigButton.addEventListener("click", toggleBig);
  win.querySelector("header").addEventListener("dblclick", (e) => {
    if (!e.target.closest("button")) toggleBig();
  });
  win.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && !e.defaultPrevented) close();
  });
  document.body.append(win);
  movable(win, win.querySelector("header"));
  return { win, body: content, close, front, setTitle: (text) => (titleEl.textContent = text) };
}

export function openDialog({ title, body, actions, onClose }) {
  const dialog = h("dialog", { class: "win", "aria-labelledby": "win-title" });
  const error = h("p", { class: "win-error", role: "alert" });
  error.hidden = true;
  const closeButton = h("button", { type: "button", class: "win-close", "aria-label": t("app.close") }, icon("close"));
  closeButton.addEventListener("click", () => close());
  const buttons = actions.map((action) => {
    const b = h("button", { type: "button", class: `btn ${action.kind || ""}` }, action.label);
    b.addEventListener("click", async () => {
      error.hidden = true;
      const all = dialog.querySelectorAll("button");
      all.forEach((x) => (x.disabled = true));
      try {
        await action.run();
        close();
      } catch (e) {
        error.textContent = e && e.message ? e.message : t("err.generic");
        error.hidden = false;
        all.forEach((x) => (x.disabled = false));
      }
    });
    return b;
  });
  dialog.append(
    h("header", {}, h("h2", { id: "win-title" }, title), closeButton),
    h("div", { class: "win-body" }, body),
    error,
    h("footer", {}, ...buttons),
  );
  function close() {
    if (dialog.open) dialog.close();
    dialog.remove();
    if (onClose) onClose();
  }
  dialog.addEventListener("cancel", () => setTimeout(close, 0));
  document.body.append(dialog);
  dialog.showModal();
  movable(dialog, dialog.querySelector("header"));
  const first = dialog.querySelector("input:not([type=checkbox]), select, textarea");
  (first || dialog.querySelector("footer .btn") || closeButton).focus();
  return { dialog, close };
}

export { clear };
