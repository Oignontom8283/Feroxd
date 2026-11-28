// Summary page: the machine at a glance.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import * as fmt from "../format.js";
import { card, property, notice, badge } from "../components.js";

function meter(label, usedKib, totalKib) {
  const ratio = fmt.percent(usedKib, totalKib);
  const bar = h("div", { class: "meter-fill" });
  bar.style.setProperty("width", `${ratio}%`);
  if (ratio > 90) bar.classList.add("high");
  return h(
    "div",
    { class: "meter" },
    h("div", { class: "meter-label" }, h("span", {}, label), h("span", {}, t("dash.used_of", { used: fmt.kib(usedKib), total: fmt.kib(totalKib) }))),
    h("div", { class: "meter-track", role: "img", "aria-label": `${label} ${Math.round(ratio)}%` }, bar),
  );
}

export function render(summary) {
  const root = h("div", { class: "page" }, h("h2", {}, t("dash.title")));

  if (summary.warnings.length) {
    root.append(notice("warn", t("dash.warnings"), h("ul", {}, summary.warnings.map((w) => h("li", {}, w)))));
  }

  const unknown = t("app.unknown");
  const load = summary.load ? summary.load.map((v) => fmt.number(v)).join("  ") : unknown;
  const system = card(
    t("dash.system"),
    h(
      "dl",
      { class: "props" },
      property(t("dash.host"), summary.hostname || unknown),
      property(t("dash.uptime"), summary.uptime_seconds == null ? unknown : fmt.duration(summary.uptime_seconds)),
      property(t("dash.load"), load),
      property(t("dash.version"), summary.version),
    ),
  );

  const memory = summary.memory
    ? card(
        t("dash.memory"),
        meter(t("dash.ram"), summary.memory.used_kib, summary.memory.total_kib),
        summary.memory.swap_total_kib > 0
          ? meter(t("dash.swap"), summary.memory.swap_used_kib, summary.memory.swap_total_kib)
          : h("p", { class: "muted" }, `${t("dash.swap")}: ${t("dash.noswap")}`),
      )
    : card(t("dash.memory"), h("p", { class: "muted" }, unknown));

  const protectedCount = summary.disks.filter((d) => d.protected).length;
  const storage = card(
    t("dash.storage"),
    h("p", {}, t("dash.disks_count", { n: summary.disks.length })),
    h(
      "p",
      { class: "badges" },
      badge("protected", t("dash.protected_count", { n: protectedCount }), "lock"),
      badge("free", t("dash.free_count", { n: summary.disks.length - protectedCount })),
    ),
    h(
      "ul",
      { class: "plain" },
      summary.disks.map((d) =>
        h(
          "li",
          {},
          h("a", { href: "#/disks" }, d.name),
          ` – ${fmt.size(d.size_bytes)}`,
          d.protected ? h("span", { class: "inline-icon", title: t("disks.protected") }, icon("lock", t("disks.protected"))) : null,
        ),
      ),
    ),
  );

  const places = card(
    t("dash.places"),
    h(
      "ul",
      { class: "plain" },
      summary.protected_places.map((p) => h("li", {}, h("code", {}, p.path), ` – ${p.reason}`)),
    ),
  );

  root.append(h("div", { class: "grid" }, system, memory, storage, places));
  return root;
}
