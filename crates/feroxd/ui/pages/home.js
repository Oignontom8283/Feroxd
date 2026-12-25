// Home page: the NAS at a glance, made of the widgets each person chose (and put in the order they like).

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { can } from "../perm.js";
import { notice, pageBar, button, toast, dropdown } from "../components.js";
import * as w from "../widgets.js";
import { problems } from "../problems.js";

const NO_METRICS = { interval_seconds: 5, cpu: [], memory: [], temperatures: [], fans: [], last_alert: null };

export async function load() {
  const machine = can("home.view");
  const [summary, metrics, home, updates, myShares] = await Promise.all([
    machine ? api.summary() : Promise.resolve(null),
    machine ? api.metrics().catch(() => NO_METRICS) : Promise.resolve(NO_METRICS),
    api.home(),
    can("updates.view") ? api.updates().catch(() => null) : Promise.resolve(null),
    can("shares.stats") ? api.myShares().catch(() => []) : Promise.resolve(null),
  ]);
  return { summary, metrics, home, updates, myShares };
}

/** Which widgets need the machine (home.view) and which only the shares of the person (shares.stats). */
function allowedWidget(id) {
  return id === "my_shares" ? can("shares.stats") : can("home.view");
}

/** What each widget needs and how it is drawn. */
const WIDGETS = {
  my_shares: (d) => w.mySharesWidget(d.myShares || []),
  uptime: (d) => w.uptimeWidget(d.summary),
  load: (d) => w.loadWidget(d.summary),
  cpu_graph: (d) => w.cpuGraphWidget(d.metrics),
  memory_graph: (d) => w.memoryGraphWidget(d.metrics),
  cpu_bar: (d) => w.cpuBarWidget(d.metrics),
  memory_bar: (d) => w.memoryBarWidget(d.summary),
  storage_bars: (d) => w.storageWidget(d.summary),
  raid: (d) => w.raidWidget(d.summary),
  disks: (d) => w.disksWidget(d.summary),
  temperatures: (d) => w.temperaturesWidget(d.metrics),
  fans: (d) => w.fansWidget(d.metrics),
  last_alert: (d) => w.lastAlertWidget(d.metrics),
  last_update: (d) => w.lastUpdateWidget(d.updates),
};

/** `cpu_graph:2` → {id: "cpu_graph", width: 2}. */
function parse(entry) {
  const [id, width] = entry.split(":");
  return { id, width: Math.min(3, Math.max(1, Number(width) || 1)) };
}

function serialise(items) {
  return items.map((x) => (x.width > 1 ? `${x.id}:${x.width}` : x.id));
}

let editing = false;

/**
 * The home page. In editing mode each widget has a bar: drag it by that bar to move it, choose its width (1, 2 or 3
 * columns), or take it away; "Add" lists what is not shown. Every change is saved at once, for this person only.
 */
export function render(data, { reload }) {
  const items = data.home.widgets.map(parse).filter((x) => WIDGETS[x.id] && allowedWidget(x.id));
  const save = async () => {
    try {
      await api.setHome(serialise(items));
    } catch (e) {
      toast(e.message, "error");
    }
  };
  const toggle = button(editing ? t("home.done") : t("home.customize"), {
    iconName: editing ? "check" : "gear",
    kind: editing ? "primary" : "",
    onClick: () => {
      editing = !editing;
      reload();
    },
  });

  function addMenu() {
    const shownIds = items.map((x) => x.id);
    const missing = data.home.catalog.filter((id) => WIDGETS[id] && allowedWidget(id) && !shownIds.includes(id));
    return dropdown(
      [icon("plus"), t("home.add")],
      missing.length
        ? missing.map((id) => ({
            label: t(`w.${id}`),
            onClick: async () => {
              items.push({ id, width: 1 });
              await save();
              reload();
            },
          }))
        : [{ label: t("home.all_shown") }],
    );
  }

  const root = h("div", { class: `page${editing ? " home-editing" : ""}` }, pageBar(t("nav.home"), toggle, editing ? addMenu() : null));
  const wrong = data.summary ? [...problems(data.summary).map((p) => t(`dash.${p.kind}`, p)), ...data.summary.warnings] : [];
  if (wrong.length) {
    root.append(notice("warn", t("dash.warnings"), h("ul", {}, wrong.map((x) => h("li", {}, x)))));
  }
  const box = h("div", { class: "widgets" });
  root.append(box);

  let dragged = null;
  function draw() {
    if (!items.length) {
      box.replaceChildren(h("p", { class: "muted pad" }, t("home.empty")));
      return;
    }
    box.replaceChildren(
      ...items.map((item, i) => {
        const el = h("div", { class: "widget", dataset: { widget: item.id } }, WIDGETS[item.id](data));
        el.style.gridColumn = `span ${item.width}`;
        if (!editing) return el;
        const widths = [1, 2, 3].map((n) => {
          const b = h("button", { type: "button", class: `wbtn${item.width === n ? " on" : ""}`, title: t("home.width", { n }), "aria-label": t("home.width", { n }) }, String(n));
          b.addEventListener("click", async () => {
            item.width = n;
            draw();
            await save();
          });
          return b;
        });
        const remove = h("button", { type: "button", class: "wbtn", title: t("home.remove"), "aria-label": t("home.remove") }, icon("close"));
        remove.addEventListener("click", async () => {
          items.splice(i, 1);
          draw();
          await save();
        });
        const bar = h("div", { class: "wbar", draggable: "true", title: t("home.drag") }, icon("list"), h("span", { class: "wbar-name" }, t(`w.${item.id}`)), h("span", { class: "spacer" }), ...widths, remove);
        bar.addEventListener("dragstart", (e) => {
          dragged = i;
          el.classList.add("dragging");
          e.dataTransfer.effectAllowed = "move";
          e.dataTransfer.setData("text/plain", item.id);
        });
        bar.addEventListener("dragend", () => {
          el.classList.remove("dragging");
          dragged = null;
        });
        el.addEventListener("dragover", (e) => {
          if (dragged === null) return;
          e.preventDefault();
          el.classList.add("drop-here");
        });
        el.addEventListener("dragleave", () => el.classList.remove("drop-here"));
        el.addEventListener("drop", async (e) => {
          e.preventDefault();
          el.classList.remove("drop-here");
          if (dragged === null || dragged === i) return;
          const [moved] = items.splice(dragged, 1);
          items.splice(i, 0, moved);
          dragged = null;
          draw();
          await save();
        });
        el.prepend(bar);
        return el;
      }),
    );
  }
  draw();
  return root;
}

export { icon };
