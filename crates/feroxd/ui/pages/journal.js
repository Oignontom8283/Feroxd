// Logs page, and the grid used by the panel at the bottom. Lines are selected with the mouse (drag over them, Shift for
// a range, Ctrl for one more, Ctrl+A for all) and copied with Ctrl+C as plain journal lines, the same text as the
// files. The files can be saved whole, or their last lines; the page says where they are.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { pageBar, button, grid, toast } from "../components.js";

export async function load() {
  const [entries, info] = await Promise.all([api.journal(500), api.journalInfo().catch(() => ({ dir: null }))]);
  return { entries, info };
}

const LEVELS = ["DEBUG", "INFO", "WARN", "ERROR"];

/** A line as it is in the journal files. */
export function rawLine(e) {
  return `${e.time} ${e.level.padEnd(5)} ${e.source} ${e.message}`;
}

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

/** Lets the rows of `table` be selected with the mouse and copied. `rows` are the entries in the order shown. */
function selectable(holder, rows) {
  const picked = new Set();
  let anchor = null;
  let dragging = false;
  const trs = () => [...holder.querySelectorAll("tbody tr")];
  const paint = () => trs().forEach((tr, i) => tr.classList.toggle("picked", picked.has(i)));
  const range = (a, b) => {
    picked.clear();
    for (let i = Math.min(a, b); i <= Math.max(a, b); i += 1) picked.add(i);
  };
  const indexOf = (el) => trs().indexOf(el.closest("tr"));

  holder.addEventListener("mousedown", (e) => {
    const i = indexOf(e.target);
    if (i < 0 || e.button !== 0 || !rows.length) return;
    e.preventDefault();
    holder.focus({ preventScroll: true });
    if (e.shiftKey && anchor !== null) range(anchor, i);
    else if (e.ctrlKey || e.metaKey) {
      if (picked.has(i)) picked.delete(i);
      else picked.add(i);
      anchor = i;
    } else {
      anchor = i;
      range(i, i);
      dragging = true;
    }
    paint();
  });
  holder.addEventListener("mouseover", (e) => {
    if (!dragging) return;
    const i = indexOf(e.target);
    if (i >= 0) {
      range(anchor, i);
      paint();
    }
  });
  const stop = () => (dragging = false);
  document.addEventListener("mouseup", stop);

  holder.addEventListener("keydown", (e) => {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a") {
      e.preventDefault();
      range(0, rows.length - 1);
      paint();
    } else if (e.key === "Escape") {
      picked.clear();
      paint();
    }
  });
  holder.addEventListener("copy", (e) => {
    if (!picked.size) return;
    e.preventDefault();
    // copied oldest first, like the files
    const text = [...picked].sort((a, b) => b - a).map((i) => rawLine(rows[i])).join("\n");
    e.clipboardData.setData("text/plain", `${text}\n`);
    toast(t("journal.copied", { n: picked.size }));
  });
  return () => [...picked].sort((a, b) => b - a).map((i) => rows[i]);
}

export function render(data, { reload }) {
  const { entries, info } = data;
  const level = h("select", { id: "j-level", "aria-label": t("journal.level") }, h("option", { value: "" }, t("journal.all_levels")), LEVELS.map((l) => h("option", { value: l }, l)));
  const text = h("input", { id: "j-text", type: "search", placeholder: t("journal.filter"), "aria-label": t("journal.filter") });
  const count = h("input", { id: "j-count", type: "number", min: "1", max: "1000000", step: "1", value: "1000", class: "num-input", "aria-label": t("journal.export_count") });
  const holder = h("div", { class: "log-select", tabindex: "0", "aria-label": t("journal.select_help") });
  const redraw = () => {
    const needle = text.value.trim().toLowerCase();
    const shown = entries.filter((e) => (!level.value || e.level === level.value) && (!needle || `${e.source} ${e.message}`.toLowerCase().includes(needle)));
    holder.replaceChildren(table(shown));
    selectable(holder, [...shown].reverse());
  };
  level.addEventListener("change", redraw);
  text.addEventListener("input", redraw);
  redraw();

  const exportAll = h("a", { class: "btn", href: "/api/journal/export", download: "feroxd-logs.txt" }, t("journal.export_all"));
  const exportLast = button(t("journal.export_last"), {
    onClick: () => {
      const n = Math.floor(Number(count.value));
      if (!Number.isFinite(n) || n < 1) return toast(t("journal.export_bad"), "error");
      const link = h("a", { href: `/api/journal/export?lines=${n}`, download: `feroxd-logs-last-${n}.txt` });
      document.body.append(link);
      link.click();
      link.remove();
      return undefined;
    },
  });
  return h(
    "div",
    { class: "page" },
    pageBar(t("journal.title"), button(t("app.reload"), { iconName: "refresh", onClick: reload }), level, text, h("span", { class: "spacer" }), exportAll, exportLast, count, h("span", { class: "muted" }, t("journal.lines"))),
    h("p", { class: "muted small" }, t("journal.select_help")),
    holder,
    h("p", { class: "muted small" }, info.dir ? t("journal.files_in", { dir: info.dir }) : t("journal.memory_only")),
  );
}
