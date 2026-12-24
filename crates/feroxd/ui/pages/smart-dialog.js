// The health of one disk (SMART): the verdict of the disk, its temperature and age, the attributes, the self-tests.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { openDialog, notice, properties, toast } from "../components.js";
import { api } from "../api.js";
import { can } from "../perm.js";

/** Is this the name of a whole disk that SMART can be read from? */
export function hasSmart(name) {
  return /^(sd[a-z]+|hd[a-z]+|nvme\d+n\d+)$/.test(name || "");
}

function attributesTable(list) {
  if (!list.length) return null;
  const head = ["smart.id", "smart.attribute", "smart.value", "smart.worst", "smart.threshold", "smart.raw"];
  return h(
    "table",
    { class: "smart-table" },
    h("thead", {}, h("tr", {}, head.map((k) => h("th", {}, t(k))))),
    h(
      "tbody",
      {},
      list.map((a) =>
        h("tr", { class: a.failing ? "bad" : "" }, h("td", {}, String(a.id)), h("td", {}, a.name), h("td", {}, String(a.value)), h("td", {}, String(a.worst)), h("td", {}, String(a.threshold)), h("td", {}, a.raw)),
      ),
    ),
  );
}

function testsTable(list) {
  if (!list.length) return null;
  return h(
    "table",
    { class: "smart-table" },
    h("thead", {}, h("tr", {}, ["smart.test", "smart.result", "smart.at_hours"].map((k) => h("th", {}, t(k))))),
    h("tbody", {}, list.map((x) => h("tr", { class: x.passed ? "" : "bad" }, h("td", {}, x.kind), h("td", {}, x.status), h("td", {}, String(x.hours))))),
  );
}

/** Opens the window of the disk `name`. */
export async function smartDialog(name) {
  let report;
  try {
    report = await api.diskSmart(name);
  } catch (e) {
    toast(e.message, "error");
    return;
  }
  const verdict = report.passed === true ? t("smart.passed") : report.passed === false ? t("smart.failed") : t("smart.unknown");
  const rows = [
    [t("disks.model"), report.model || "?"],
    [t("smart.serial"), report.serial || "?"],
    [t("smart.firmware"), report.firmware || "?"],
    [t("smart.verdict"), verdict],
    report.temperature != null ? [t("smart.temperature"), `${report.temperature} °C`] : null,
    report.hours != null ? [t("smart.hours"), `${report.hours} h`] : null,
  ];
  const warnings = report.warnings.length ? notice("warn", t("smart.warnings"), h("ul", {}, report.warnings.map((w) => h("li", {}, w)))) : null;
  const start = (kind) => async () => {
    await api.diskSmartTest(name, kind);
    toast(t("smart.started"));
    return undefined;
  };
  const actions = can("disks.manage")
    ? [
        { label: t("smart.test_short"), run: start("short") },
        { label: t("smart.test_long"), run: start("long") },
      ]
    : [];
  openDialog({
    title: `${t("smart.title")} · ${name}`,
    body: h("div", { class: "wiz-props smart" }, warnings, properties(rows), attributesTable(report.attributes), testsTable(report.tests)),
    actions,
  });
}
