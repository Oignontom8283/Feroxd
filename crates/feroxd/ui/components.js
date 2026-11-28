// Pieces shared by the pages: messages, dialogs, form fields, badges.

import { h, icon, clear } from "./dom.js";
import { t } from "./i18n.js";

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

/** A small coloured label. */
export function badge(kind, text, iconName) {
  return h("span", { class: `badge ${kind}` }, iconName ? icon(iconName) : null, text);
}

/** A panel with a title, like a Proxmox "card". */
export function card(title, ...body) {
  return h("section", { class: "card" }, h("h3", {}, title), h("div", { class: "card-body" }, ...body));
}

/** A row "label: value" of a properties list. */
export function property(label, value) {
  return [h("dt", {}, label), h("dd", {}, value)];
}

/** A label, its input and an optional help text. */
export function field(id, label, input, help) {
  return h(
    "div",
    { class: "field" },
    h("label", { for: id }, label),
    input,
    help ? h("p", { class: "help", id: `${id}-help` }, help) : null,
  );
}

export function checkbox(id, label, checked = false) {
  const input = h("input", { type: "checkbox", id });
  input.checked = checked;
  return { input, row: h("div", { class: "check" }, input, h("label", { for: id }, label)) };
}

/**
 * Opens a dialog. `actions` are buttons: {label, kind: "primary"|"danger"|"", run: async () => void}.
 * If run throws, the message is shown in the dialog and it stays open; otherwise it closes.
 * Returns {dialog, close}.
 */
export function openDialog({ title, body, actions, onClose }) {
  const dialog = h("dialog", { class: "dialog", "aria-labelledby": "dialog-title" });
  const error = h("p", { class: "dialog-error", role: "alert" });
  error.hidden = true;
  const buttons = actions.map((action) => {
    const button = h("button", { type: "button", class: `btn ${action.kind || ""}` }, action.label);
    button.addEventListener("click", async () => {
      error.hidden = true;
      const all = dialog.querySelectorAll("button");
      all.forEach((b) => (b.disabled = true));
      try {
        await action.run();
        close();
      } catch (e) {
        error.textContent = e && e.message ? e.message : t("err.generic");
        error.hidden = false;
        all.forEach((b) => (b.disabled = false));
      }
    });
    return button;
  });
  const cancel = h("button", { type: "button", class: "btn" }, t("app.cancel"));
  cancel.addEventListener("click", () => close());
  dialog.append(
    h("header", {}, h("h2", { id: "dialog-title" }, title)),
    h("div", { class: "dialog-body" }, body),
    error,
    h("footer", {}, cancel, ...buttons),
  );
  function close() {
    if (dialog.open) dialog.close();
    dialog.remove();
    if (onClose) onClose();
  }
  dialog.addEventListener("cancel", () => setTimeout(close, 0));
  document.body.append(dialog);
  dialog.showModal();
  const first = dialog.querySelector("input, select, textarea, button.primary, button.danger");
  if (first) first.focus();
  return { dialog, close };
}

/** Replaces the content of an element by a "loading" line. */
export function loading(el) {
  clear(el).append(h("p", { class: "muted" }, t("app.connecting")));
}
