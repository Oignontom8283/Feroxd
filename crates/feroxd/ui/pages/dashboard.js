// Summary page: the machine at a glance.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { panel, properties, progress, notice, grid } from "../components.js";

export function render(summary) {
  const root = h("div", { class: "page" });
  if (summary.warnings.length) {
    root.append(notice("warn", t("dash.warnings"), h("ul", {}, summary.warnings.map((w) => h("li", {}, w)))));
  }

  const unknown = t("app.unknown");
  const memory = summary.memory;
  const status = panel(
    t("dash.status"),
    properties([
      [t("dash.host"), summary.hostname || unknown],
      [t("dash.uptime"), summary.uptime_seconds == null ? unknown : fmt.duration(summary.uptime_seconds)],
      [t("dash.load"), summary.load ? summary.load.map((v) => fmt.number(v)).join("   ") : unknown],
      [t("dash.version"), summary.version],
      [
        t("dash.ram"),
        memory
          ? progress(memory.used_kib / memory.total_kib, t("dash.used_of", { used: fmt.kib(memory.used_kib), total: fmt.kib(memory.total_kib) }))
          : unknown,
      ],
      [
        t("dash.swap"),
        memory && memory.swap_total_kib > 0
          ? progress(memory.swap_used_kib / memory.swap_total_kib, t("dash.used_of", { used: fmt.kib(memory.swap_used_kib), total: fmt.kib(memory.swap_total_kib) }))
          : t("dash.noswap"),
      ],
    ]),
  );

  const storage = panel(
    t("dash.storage"),
    grid(
      [
        { title: t("disks.col.device"), cell: (d) => h("a", { href: "#/disks" }, d.name) },
        { title: t("disks.col.size"), cell: (d) => fmt.size(d.size_bytes), class: "num" },
        {
          title: t("disks.col.state"),
          cell: (d) =>
            d.protected
              ? h("span", { class: "state protected" }, icon("lock"), t("disks.protected"))
              : h("span", { class: "state free" }, icon("check"), t("disks.free")),
        },
      ],
      summary.disks,
      { empty: t("disks.none") },
    ),
  );

  const places = panel(
    t("dash.places"),
    grid(
      [
        { title: t("shares.path"), cell: (p) => h("code", {}, p.path) },
        { title: t("journal.message"), cell: (p) => p.reason },
      ],
      summary.protected_places,
    ),
  );

  root.append(h("div", { class: "cols" }, h("div", { class: "col" }, status), h("div", { class: "col" }, storage, places)));
  return root;
}
