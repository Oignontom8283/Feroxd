// Scheduled tasks page: actions of Feroxd (self-tests, checks, backups, cleaning) that run at an interval or at a time.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar } from "../components.js";
import { can } from "../perm.js";

const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/** The units of an interval, their letter, and the most of each. */
const UNITS = { minutes: ["m", 5, 1440], hours: ["h", 1, 720], days: ["d", 1, 365] };

let selectedName = null;

export async function load() {
  return api.schedule();
}

function when(seconds) {
  return new Date(seconds * 1000).toLocaleString(undefined, { hour12: false });
}

/** "2d" → { unit: "days", n: 2 }, "mon,thu" → { unit: "week", days: [...] }. */
function readEvery(text) {
  const m = text.match(/^(\d+)([mhd])$/);
  if (!m) return { unit: "week", n: 1, days: text.split(",") };
  return { unit: Object.keys(UNITS).find((u) => UNITS[u][0] === m[2]), n: Number(m[1]), days: [] };
}

function everyText(task) {
  const e = readEvery(task.every);
  if (e.unit === "week") return t("schedule.weekly_at", { days: e.days.map((d) => t(`schedule.day.${d}`)).join(", "), at: task.at });
  return t(`schedule.every_${e.unit}`, { n: e.n, at: task.at });
}

function targetText(task) {
  if (task.action === "smart-test") return `${task.target === "all" ? t("schedule.all_disks") : task.target} (${t(`schedule.test.${task.test}`)})`;
  if (task.older_than) return t("schedule.older_value", { n: task.older_than });
  return task.target;
}

function select(id, options, value) {
  const el = h("select", { id }, options.map(([v, label]) => h("option", { value: v }, label)));
  if (options.some(([v]) => v === value)) el.value = value;
  return el;
}

/** The names to choose from; one that is not there any more (a disk taken out) stays chosen. */
function names(list, current) {
  return [...new Set([...(current ? [current] : []), ...list])].map((n) => [n, n]);
}

function taskDialog(data, task, reload) {
  const isNew = !task;
  const now = task ? readEvery(task.every) : { unit: "week", n: 1, days: ["sun"] };
  const current = (action) => (task && task.action === action ? task.target : "");
  const actions = data.actions.filter((a) => can(a.permission)).map((a) => [a.id, t(`schedule.do.${a.id}`)]);
  const name = h("input", { id: "sc-name", type: "text", value: task ? task.name : "", disabled: !isNew, autocomplete: "off", spellcheck: "false" });
  const action = select("sc-action", actions, task ? task.action : "");
  const disk = select("sc-disk", [["all", t("schedule.all_disks")], ...names(data.disks, current("smart-test")).filter(([n]) => n !== "all")], current("smart-test") || "all");
  const test = select("sc-test", ["short", "long"].map((k) => [k, t(`schedule.test.${k}`)]), task ? task.test : "short");
  const backup = select("sc-backup", names(data.backups, current("backup")), current("backup"));
  const array = select("sc-array", names(data.arrays, current("scrub-raid")), current("scrub-raid"));
  const older = h("input", { id: "sc-older", type: "number", min: "1", max: "3650", value: String((task && task.older_than) || 30) });
  const unit = select("sc-unit", ["minutes", "hours", "days", "week"].map((u) => [u, t(`schedule.unit.${u}`)]), now.unit);
  const count = h("input", { id: "sc-count", type: "number", value: String(now.n) });
  const at = h("input", { id: "sc-at", type: "time", value: task ? task.at : "03:00" });
  const boxes = DAYS.map((d) => {
    const box = h("input", { id: `sc-${d}`, type: "checkbox", value: d });
    box.checked = now.days.includes(d);
    return box;
  });
  const enabled = checkbox("sc-enabled", t("schedule.enabled"), task ? task.enabled : true);
  const rows = {
    disk: field("sc-disk", t("schedule.disk"), disk),
    test: field("sc-test", t("schedule.test"), test),
    backup: field("sc-backup", t("schedule.backup"), backup),
    array: field("sc-array", t("schedule.array"), array),
    older: field("sc-older", t("schedule.older"), older),
    count: field("sc-count", t("schedule.count"), count),
    days: field("sc-days", t("schedule.days"), h("div", { id: "sc-days", class: "day-set", role: "group", "aria-label": t("schedule.days") }, boxes.map((b) => h("span", {}, b, h("label", { for: b.id }, t(`schedule.day.${b.value}`)))))),
    at: field("sc-at", t("schedule.at"), at),
  };
  const update = () => {
    const a = action.value;
    rows.disk.hidden = rows.test.hidden = a !== "smart-test";
    rows.backup.hidden = a !== "backup";
    rows.array.hidden = a !== "scrub-raid";
    rows.older.hidden = a !== "empty-recycle" && a !== "cleanup-links";
    const weekly = unit.value === "week";
    rows.count.hidden = weekly;
    rows.days.hidden = !weekly;
    rows.at.hidden = !weekly && unit.value !== "days";
    if (!weekly) {
      [, count.min, count.max] = UNITS[unit.value].map(String);
      if (Number(count.value) < Number(count.min)) count.value = count.min;
    }
  };
  action.addEventListener("change", update);
  unit.addEventListener("change", update);
  update();
  const target = () => ({ "smart-test": disk.value, backup: backup.value, "scrub-raid": array.value })[action.value] || "";
  const every = () => (unit.value === "week" ? boxes.filter((b) => b.checked).map((b) => b.value).join(",") : `${Number(count.value)}${UNITS[unit.value][0]}`);
  openDialog({
    title: isNew ? t("schedule.add") : task.name,
    body: h("div", {}, field("sc-name", t("schedule.name"), name), field("sc-action", t("schedule.action"), action), rows.disk, rows.test, rows.backup, rows.array, rows.older, field("sc-unit", t("schedule.every"), unit), rows.count, rows.days, rows.at, enabled.row),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          await api.saveScheduled({ name: name.value.trim(), action: action.value, target: target(), test: test.value, older_than: Number(older.value), every: every(), at: at.value, enabled: enabled.input.checked });
          reload();
        },
      },
    ],
  });
}

async function runNow(task, reload) {
  try {
    await api.runScheduled(task.name);
    toast(t("schedule.started"));
    setTimeout(reload, 800);
  } catch (e) {
    toast(e.message, "error");
  }
}

async function turn(task, reload) {
  try {
    await api.saveScheduled({ name: task.name, action: task.action, target: task.target, test: task.test, older_than: task.older_than, every: task.every, at: task.at, enabled: !task.enabled });
    reload();
  } catch (e) {
    toast(e.message, "error");
  }
}

function removeDialog(task, reload) {
  openDialog({
    title: t("app.remove"),
    body: h("p", {}, t("schedule.remove_text", { name: task.name })),
    actions: [{ label: t("app.remove"), kind: "danger", run: async () => {
      await api.removeScheduled(task.name);
      selectedName = null;
      reload();
    } }],
  });
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const tasks = data.tasks;
  // what a task does is asked of whoever changes it too
  const may = (task) => can("schedule.manage") && data.actions.some((a) => a.id === task.action && can(a.permission));
  const canAdd = can("schedule.manage") && data.actions.some((a) => can(a.permission));
  if (!tasks.some((x) => x.name === selectedName)) selectedName = null;
  const selected = tasks.find((x) => x.name === selectedName) || null;
  const manage = Boolean(selected) && may(selected);
  root.append(
    pageBar(
      t("schedule.title"),
      button(t("app.add"), { iconName: "plus", disabled: !canAdd, onClick: () => taskDialog(data, null, reload) }),
      button(t("schedule.run"), { iconName: "refresh", disabled: !(manage && !selected.running), onClick: () => runNow(selected, reload) }),
      button(t("schedule.edit"), { iconName: "gear", disabled: !manage, onClick: () => taskDialog(data, selected, reload) }),
      button(selected && !selected.enabled ? t("schedule.turn_on") : t("schedule.turn_off"), { iconName: "power", disabled: !manage, onClick: () => turn(selected, reload) }),
      button(t("app.remove"), { iconName: "trash", disabled: !manage, onClick: () => removeDialog(selected, reload) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
    grid(
      [
        { title: t("schedule.name"), cell: (x) => h("span", { class: "strong" }, icon("clock"), x.name, x.enabled ? null : h("span", { class: "state off" }, t("schedule.off"))) },
        { title: t("schedule.action"), cell: (x) => t(`schedule.do.${x.action}`) },
        { title: t("schedule.target"), cell: (x) => targetText(x) },
        { title: t("schedule.when"), cell: (x) => everyText(x) },
        { title: t("schedule.next"), cell: (x) => (x.next ? when(x.next) : "") },
        { title: t("schedule.last"), cell: (x) => (x.running ? t("schedule.running") : x.last ? h("span", { class: x.last.ok ? "" : "bad", title: x.last.summary }, `${when(x.last.time)}${x.last.ok ? "" : " ✕"}`) : t("schedule.never")) },
      ],
      tasks,
      {
        empty: t("schedule.none"),
        label: t("schedule.title"),
        onSelect: (x) => {
          selectedName = x.name;
          reload();
        },
        isSelected: (x) => x.name === selectedName,
        menu: (x) => [
          { label: t("schedule.run"), iconName: "refresh", disabled: !may(x) || x.running, reason: t("app.not_allowed"), onClick: () => runNow(x, reload) },
          { label: t("schedule.edit"), iconName: "gear", disabled: !may(x), reason: t("app.not_allowed"), onClick: () => taskDialog(data, x, reload) },
          { label: x.enabled ? t("schedule.turn_off") : t("schedule.turn_on"), iconName: "power", disabled: !may(x), reason: t("app.not_allowed"), onClick: () => turn(x, reload) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !may(x), reason: t("app.not_allowed"), onClick: () => removeDialog(x, reload) },
        ],
      },
    ),
  );
  return root;
}
