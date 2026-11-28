// Journal page, and the tables of the bottom panel.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";

export const load = () => api.journal(500);

const LEVELS = ["DEBUG", "INFO", "WARN", "ERROR"];

/** The table of journal entries, newest first. */
export function table(entries) {
  if (!entries.length) return h("p", { class: "muted" }, t("journal.empty"));
  const rows = [...entries].reverse().map((e) =>
    h(
      "tr",
      { class: `lvl-${e.level.toLowerCase()}` },
      h("td", { class: "nowrap" }, fmt.time(e.time)),
      h("td", {}, h("span", { class: `lvl ${e.level.toLowerCase()}` }, e.level)),
      h("td", {}, e.source),
      h("td", { class: "wrap" }, e.message),
    ),
  );
  return h(
    "div",
    { class: "table-wrap" },
    h(
      "table",
      { class: "table compact" },
      h("thead", {}, h("tr", {}, h("th", {}, t("journal.time")), h("th", {}, t("journal.level")), h("th", {}, t("journal.source")), h("th", {}, t("journal.message")))),
      h("tbody", {}, rows),
    ),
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
  const refresh = h("button", { type: "button", class: "btn", onclick: reload }, t("app.refresh"));
  return h(
    "div",
    { class: "page" },
    h("div", { class: "toolbar" }, h("h2", {}, t("journal.title")), level, text, refresh),
    holder,
    h("p", { class: "muted small" }, t("journal.files")),
  );
}
