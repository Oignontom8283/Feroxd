// The window of what is under way for an account (or for all of them), for whoever manages the accounts: each
// operation with its progress and a button to stop it, and one to stop everything that can be stopped. The window
// asks the server again every two seconds while it is open.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { openFloating, openDialog, button, toast } from "../components.js";
import { pick } from "./operations-model.js";

const EVERY = 2000;

function makeRow() {
  const name = h("span", { class: "tr-name" });
  const owner = h("span", { class: "tr-phase small muted" });
  const actions = h("span", { class: "tr-actions" });
  const fill = h("i");
  const line = h("span", { class: "tr-line small muted" });
  const root = h("div", { class: "tr-item sending" }, h("div", { class: "tr-head" }, h("span", { class: "tr-dir" }, icon("gear")), name, owner, actions), h("span", { class: "tr-bar" }, fill), line);
  return { root, name, owner, actions, fill, line, stoppable: null };
}

/** Opens the window for `user` (null: every account). `changed()` is called when something was stopped. */
export function openOperations({ user = null, changed = () => {} }) {
  const list = h("div", { class: "tr-list" });
  const empty = h("p", { class: "muted pad" }, t("ops.none"));
  const stopAll = button(t("ops.stop_all"), { iconName: "close" });
  const rows = new Map();
  let win = null;
  let timer = null;
  let current = [];

  async function stop(filter) {
    try {
      const out = await api.cancelOperations(filter);
      const parts = [t("ops.stopped", { n: out.cancelled.length })];
      if (out.kept.length) parts.push(t("ops.kept", { n: out.kept.length }));
      toast(parts.join(" · "), out.kept.length ? "error" : "ok");
      changed();
      refresh();
    } catch (e) {
      toast(e.message, "error");
    }
  }

  stopAll.addEventListener("click", () =>
    openDialog({
      title: t("ops.stop_title"),
      body: h("p", {}, user === null ? t("ops.stop_all_text") : t("ops.stop_user_text", { name: user || t("ops.system") })),
      actions: [{ label: t("ops.stop_all"), kind: "danger", run: () => stop(user === null ? { all: true } : { user }) }],
    }),
  );

  function draw() {
    const { shown, stoppable } = pick(current, user);
    stopAll.disabled = !stoppable;
    for (const [id, row] of [...rows]) {
      if (!shown.some((op) => op.id === id)) {
        row.root.remove();
        rows.delete(id);
      }
    }
    for (const op of shown) {
      if (!rows.has(op.id)) rows.set(op.id, makeRow());
      const row = rows.get(op.id);
      row.name.textContent = op.title;
      row.name.title = op.title;
      row.owner.textContent = user === null ? op.user || t("ops.system") : "";
      row.fill.style.width = `${op.progress ?? 0}%`;
      row.fill.className = op.progress === null || op.progress === undefined ? "verifying" : "";
      row.line.textContent = op.progress === null || op.progress === undefined ? "" : `${op.progress} %`;
      row.line.hidden = !row.line.textContent;
      if (row.stoppable !== op.cancellable) {
        row.stoppable = op.cancellable;
        const b = op.cancellable ? h("button", { type: "button", class: "btn fx-btn icon-only", title: t("tr.cancel"), "aria-label": t("tr.cancel") }, icon("close")) : null;
        if (b) b.addEventListener("click", () => stop({ id: op.id }));
        row.actions.replaceChildren(...(b ? [b] : [h("span", { class: "small muted" }, t("ops.cannot"))]));
      }
    }
    // only what left or arrived is touched: moving a row would lose a click on it
    const wanted = shown.map((op) => rows.get(op.id).root);
    wanted.forEach((node, i) => {
      if (list.children[i] !== node) list.insertBefore(node, list.children[i] || null);
    });
    empty.hidden = shown.length > 0;
  }

  let failed = false;
  async function refresh() {
    clearTimeout(timer);
    if (!(win && win.win.isConnected) && win) return;
    if (!document.hidden) {
      try {
        current = await api.operations();
        draw();
        failed = false;
      } catch (e) {
        // said once; the window goes on asking
        if (!failed) toast(e.message, "error");
        failed = true;
      }
    }
    if (win && win.win.isConnected) timer = setTimeout(refresh, EVERY);
  }

  win = openFloating({
    title: user === null ? t("ops.all") : t("ops.of", { name: user || t("ops.system") }),
    body: h("div", {}, list, empty),
    tools: [stopAll],
    width: 560,
    height: 380,
    onClose: () => clearTimeout(timer),
  });
  refresh();
}
