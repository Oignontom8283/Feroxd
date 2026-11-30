// Pieces shared by the pages, in the manner of a classic administration console: panels with a title bar,
// dense grids, toolbars, progress bars with their text inside, and windows with a title bar.

import { h, icon, clear, movable } from "./dom.js";
import { t } from "./i18n.js";

/**
 * A button of the top bar that opens a short list below it (the account, the language, the power menu).
 * `items`: `{label, iconName?, onClick?, href?, checked?}`. Only one list is open at a time; a click elsewhere or
 * Escape closes it.
 */
export function dropdown(content, items, { label = "" } = {}) {
  const list = h("ul", { role: "menu" });
  for (const item of items) {
    const inner = [item.iconName ? icon(item.iconName) : h("span", { class: "menu-noicon" }), item.label];
    const entry = item.href
      ? h("a", { class: "menu-link", href: item.href, role: "menuitem" }, ...inner)
      : h("button", { type: "button", role: item.checked === undefined ? "menuitem" : "menuitemradio", "aria-checked": item.checked === undefined ? null : String(item.checked) }, ...inner);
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
 * selected by click or keyboard; `isSelected(row)` says which one is. Returns the table element.
 */
export function grid(columns, rows, { onSelect, isSelected, rowClass, empty } = {}) {
  const head = h("tr", {}, columns.map((c) => h("th", { scope: "col", class: c.class || "" }, c.title)));
  const body = h("tbody", {});
  if (!rows.length && empty) {
    body.append(h("tr", {}, h("td", { colspan: String(columns.length), class: "empty" }, empty)));
  }
  for (const row of rows) {
    const selected = isSelected ? isSelected(row) : false;
    const tr = h(
      "tr",
      {
        class: [rowClass ? rowClass(row) : "", selected ? "selected" : ""].filter(Boolean).join(" "),
        tabindex: onSelect ? "0" : null,
        "aria-selected": onSelect ? String(selected) : null,
      },
      columns.map((c) => h("td", { class: c.class || "" }, c.cell(row))),
    );
    if (onSelect) {
      tr.addEventListener("click", () => onSelect(row));
      tr.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          onSelect(row);
        }
      });
    }
    body.append(tr);
  }
  return h("div", { class: "grid-wrap" }, h("table", { class: "grid" }, h("thead", {}, head), body));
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
 * Who may use a share: nobody, everybody, or the users and groups ticked (those Feroxd manages, plus a free text for
 * the names of other accounts). `access` is {everyone, users}: what is set now. Returns {node, value()}, where value is
 * {everyone, valid_users} as the API wants it.
 */
export function accessPicker(accounts, access, labels) {
  const known = new Set();
  const items = [];
  const add = (name, text) => {
    known.add(name);
    const input = h("input", { type: "checkbox", id: `acc-${items.length}` });
    input.checked = access.users.includes(name);
    items.push({ name, input });
    return h("div", { class: "check" }, input, h("label", { for: `acc-${items.length - 1}` }, text));
  };
  const rows = [
    ...((accounts && accounts.users) || []).map((u) => add(u.name, u.name)),
    ...((accounts && accounts.others) || []).filter((o) => o.samba).map((o) => add(o.name, o.name)),
    ...((accounts && accounts.groups) || []).map((g) => add(`@${g.name}`, `@${g.name}`)),
  ];
  const others = access.users.filter((n) => !known.has(n));
  const extra = h("input", { id: "acc-other", type: "text", autocomplete: "off", "aria-describedby": "acc-other-help" });
  extra.value = others.join(" ");

  const mode = access.everyone ? "everyone" : access.users.length ? "users" : "nobody";
  const radios = ["nobody", "everyone", "users"].map((value) => {
    const input = h("input", { type: "radio", name: "acc-mode", id: `acc-mode-${value}`, value });
    input.checked = value === mode;
    return { value, input, row: h("div", { class: "check" }, input, h("label", { for: `acc-mode-${value}` }, labels[value])) };
  });
  const list = h("div", { class: "access-list" }, rows);
  const detail = h("div", { class: "access-detail" }, rows.length ? list : null, h("p", { class: "help" }, labels.help), h("label", { for: "acc-other", class: "access-other" }, labels.other), extra, h("p", { class: "help", id: "acc-other-help" }, labels.otherHelp));
  const chosen = () => radios.find((r) => r.input.checked).value;
  const refresh = () => {
    const on = chosen() === "users";
    detail.hidden = !on;
  };
  radios.forEach((r) => r.input.addEventListener("change", refresh));
  refresh();
  return {
    node: h("div", { class: "access" }, radios.map((r) => r.row), detail),
    value: () => {
      const m = chosen();
      if (m === "everyone") return { everyone: true, valid_users: [] };
      if (m === "nobody") return { everyone: false, valid_users: [] };
      const users = [...items.filter((i) => i.input.checked).map((i) => i.name), ...extra.value.split(/[\s,]+/).filter(Boolean)];
      return { everyone: false, valid_users: users };
    },
  };
}

/**
 * Opens a window. `actions` are buttons: {label, kind: "primary"|"danger"|"", run: async () => void}.
 * If run throws, the message is shown in the window and it stays open; otherwise it closes.
 */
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
