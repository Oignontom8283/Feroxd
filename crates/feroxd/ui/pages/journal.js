// Journal page, and the grid used by the log panel at the bottom.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { pageBar, button, grid } from "../components.js";

export const load = () => api.journal(500);

const LEVELS = ["DEBUG", "INFO", "WARN", "ERROR"];

/** The grid of journal entries, newest first. */
export function table(entries) {
  return grid(
    [
      { title: t("journal.time"), cell: (e) => fmt.time(e.time), class: "nowrap" },
      { title: t("journal.level"), cell: (e) => h("span", { class: `lvl ${e.level.toLowerCase()}` }, e.level) },
      { title: t("journal.source"), cell: (e) => e.source },
      { title: t("journal.message"), cell: (e) => e.message },
    ],
    [...entries].reverse(),
    { empty: t("journal.empty"), rowClass: (e) => `lvl-${e.level.toLowerCase()}` },
  );
}

export function render(entries, { reload }) {
  const level = h("select", { id: "j-level", "aria-label": t("journal.level") }, h("option", { value: "" }, t("journal.all_levels")), LEVELS.map((l) => h("option", { value: l }, l)));
  const text = h("input", { id: "j-text", type: "search", placeholder: t("journal.filter"), "aria-label": t("journal.filter") });
  const holder = h("div", {});
  const redraw = () => {
    const needle = text.value.trim().toLowerCase();
    const shown = entries.filter(
      (e) => (!level.value || e.level === level.value) && (!needle || `${e.source} ${e.message}`.toLowerCase().includes(needle)),
    );
    holder.replaceChildren(table(shown));
  };
  level.addEventListener("change", redraw);
  text.addEventListener("input", redraw);
  redraw();
  return h(
    "div",
    { class: "page" },
    pageBar(t("journal.title"), button(t("app.reload"), { iconName: "refresh", onClick: reload }), level, text),
    holder,
    h("p", { class: "muted small" }, t("journal.files")),
  );
}
