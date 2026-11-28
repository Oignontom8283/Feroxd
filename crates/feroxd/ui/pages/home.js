// Home page: the NAS at a glance, made of the widgets each person chose (and put in the order they like).

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { can } from "../perm.js";
import { notice, pageBar, button, checkbox, openDialog, toast } from "../components.js";
import * as w from "../widgets.js";

export async function load() {
  const [summary, metrics, home, updates] = await Promise.all([
    api.summary(),
    api.metrics().catch(() => ({ interval_seconds: 5, cpu: [], memory: [], temperatures: [], fans: [], last_alert: null })),
    api.home(),
    can("updates.view") ? api.updates().catch(() => null) : Promise.resolve(null),
  ]);
  return { summary, metrics, home, updates };
}

/** What each widget needs and how it is drawn. */
const WIDGETS = {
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

function customizeDialog(home, reload) {
  // the order starts with what is shown, then comes everything else
  let order = [...home.widgets, ...home.catalog.filter((c) => !home.widgets.includes(c))];
  const shown = new Set(home.widgets);
  const list = h("div", { class: "widget-list" });

  function draw() {
    list.replaceChildren(
      ...order.map((id, i) => {
        const box = checkbox(`w-${id}`, t(`w.${id}`), shown.has(id));
        box.input.addEventListener("change", () => (box.input.checked ? shown.add(id) : shown.delete(id)));
        const up = button("", { iconName: "up", onClick: () => move(i, -1), disabled: i === 0 });
        const down = button("", { iconName: "down", onClick: () => move(i, 1), disabled: i === order.length - 1 });
        up.setAttribute("aria-label", t("home.up"));
        down.setAttribute("aria-label", t("home.down"));
        return h("div", { class: "widget-row" }, box.input, h("label", { for: `w-${id}` }, t(`w.${id}`)), h("span", { class: "spacer" }), up, down);
      }),
    );
  }
  function move(i, by) {
    const j = i + by;
    if (j < 0 || j >= order.length) return;
    [order[i], order[j]] = [order[j], order[i]];
    draw();
  }
  draw();
  openDialog({
    title: t("home.customize_title"),
    body: h("div", {}, h("p", { class: "help" }, t("home.customize_help")), list),
    actions: [
      {
        label: t("users.save"),
        kind: "primary",
        run: async () => {
          await api.setHome(order.filter((id) => shown.has(id)));
          toast(t("home.saved"));
          reload();
        },
      },
    ],
  });
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" }, pageBar(t("nav.home"), button(t("home.customize"), { iconName: "gear", onClick: () => customizeDialog(data.home, reload) })));
  if (data.summary.warnings.length) {
    root.append(notice("warn", t("dash.warnings"), h("ul", {}, data.summary.warnings.map((x) => h("li", {}, x)))));
  }
  const shown = data.home.widgets.filter((id) => WIDGETS[id]);
  if (!shown.length) {
    root.append(h("p", { class: "muted pad" }, t("home.empty")));
    return root;
  }
  root.append(h("div", { class: "widgets" }, shown.map((id) => h("div", { class: "widget", dataset: { widget: id } }, WIDGETS[id](data)))));
  return root;
}

export { icon };
