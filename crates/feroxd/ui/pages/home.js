// Home page: the NAS at a glance, and above all how full its storage is.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { panel, properties, progress, notice, grid, pageBar } from "../components.js";

function volumeRow(v) {
  const room = v.used_bytes + v.available_bytes;
  return h(
    "div",
    { class: "volume" },
    h("div", { class: "volume-head" }, h("strong", {}, v.mount_point), h("span", { class: "muted" }, `${v.source} · ${v.fs_type}`)),
    progress(room ? v.used_bytes / room : 0, t("dash.used_of", { used: fmt.size(v.used_bytes), total: fmt.size(v.total_bytes) })),
    h("div", { class: "muted small" }, t("home.free", { n: fmt.size(v.available_bytes) })),
  );
}

export function render(summary) {
  const root = h("div", { class: "page" }, pageBar(t("nav.home")));
  if (summary.warnings.length) {
    root.append(notice("warn", t("dash.warnings"), h("ul", {}, summary.warnings.map((w) => h("li", {}, w)))));
  }

  const unknown = t("app.unknown");
  const memory = summary.memory;
  const nas = panel(
    t("home.nas"),
    properties([
      [t("dash.host"), summary.hostname || unknown],
      [t("dash.uptime"), summary.uptime_seconds == null ? unknown : fmt.duration(summary.uptime_seconds)],
      [t("dash.load"), summary.load ? summary.load.map((v) => fmt.number(v)).join("   ") : unknown],
      [t("dash.version"), summary.version],
      [
        t("dash.ram"),
        memory ? progress(memory.used_kib / memory.total_kib, t("dash.used_of", { used: fmt.kib(memory.used_kib), total: fmt.kib(memory.total_kib) })) : unknown,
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
    summary.volumes.length ? h("div", { class: "volumes" }, summary.volumes.map(volumeRow)) : h("p", { class: "muted" }, t("home.no_volumes")),
  );

  const disks = panel(
    t("nav.disks"),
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

  root.append(h("div", { class: "cols" }, h("div", { class: "col" }, nas, disks), h("div", { class: "col" }, storage)));
  return root;
}
