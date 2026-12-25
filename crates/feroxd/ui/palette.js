// Search of everything that can be opened (Ctrl+K): the pages, the shares, a new window.

import { h, icon } from "./dom.js";
import { t } from "./i18n.js";

let opened = null;

/** Entries (`{label, iconName, run}`) whose label holds every word typed, without regard to case and accents. */
export function matching(entries, typed) {
  const plain = (text) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  const words = plain(typed).split(/\s+/).filter(Boolean);
  return entries.filter((e) => words.every((w) => plain(e.label).includes(w)));
}

export function openPalette(entries) {
  if (opened) return;
  const input = h("input", { type: "search", class: "palette-input", placeholder: t("search.placeholder"), "aria-label": t("search.placeholder"), autocomplete: "off", spellcheck: "false" });
  const list = h("ul", { class: "palette-list", role: "listbox" });
  const dialog = h("dialog", { class: "win palette", "aria-label": t("search.placeholder") }, input, list);
  let shown = [];
  let at = 0;
  const close = () => {
    dialog.close();
    dialog.remove();
    opened = null;
  };
  const run = (entry) => {
    close();
    entry?.run();
  };
  const mark = () => {
    [...list.children].forEach((li, n) => li.setAttribute("aria-selected", String(n === at)));
    list.children[at]?.scrollIntoView({ block: "nearest" });
  };
  const draw = () => {
    shown = matching(entries(), input.value);
    at = 0;
    list.replaceChildren(...shown.map((e) => h("li", { role: "option", onclick: () => run(e) }, icon(e.iconName), e.label)));
    mark();
  };
  input.addEventListener("input", draw);
  input.addEventListener("keydown", (e) => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (shown.length) at = (at + (e.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length;
      mark();
    } else if (e.key === "Enter") {
      e.preventDefault();
      run(shown[at]);
    }
  });
  dialog.addEventListener("cancel", (e) => {
    e.preventDefault();
    close();
  });
  dialog.addEventListener("click", (e) => e.target === dialog && close());
  document.body.append(dialog);
  dialog.showModal();
  opened = { draw };
  draw();
  input.focus();
}

/** More entries arrived (the shares): what is shown is made again. */
export function refreshPalette() {
  opened?.draw();
}
