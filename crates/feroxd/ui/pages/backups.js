// Backups page: the scheduled copies of a folder into dated snapshots. A snapshot is a plain folder, opened and restored
// with the explorer; a file that did not change since the last one is shared with it and takes no room.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar } from "../components.js";
import { can } from "../perm.js";

let selectedName = null;

export async function load() {
  return { jobs: await api.backups() };
}

function when(seconds) {
  return new Date(seconds * 1000).toLocaleString(undefined, { hour12: false });
}

function jobDialog(job, reload) {
  const isNew = !job;
  const name = h("input", { id: "bk-name", type: "text", value: job ? job.name : "", disabled: !isNew, autocomplete: "off", spellcheck: "false" });
  const source = h("input", { id: "bk-source", type: "text", value: job ? job.source : "/srv/volumes/", autocomplete: "off", spellcheck: "false" });
  const dest = h("input", { id: "bk-dest", type: "text", value: job ? job.dest : "/srv/volumes/", autocomplete: "off", spellcheck: "false" });
  const days = h("input", { id: "bk-days", type: "number", min: "1", max: "365", value: String(job ? job.days : 1) });
  const hour = h("input", { id: "bk-hour", type: "number", min: "0", max: "23", value: String(job ? job.hour : 3) });
  const keep = h("input", { id: "bk-keep", type: "number", min: "1", max: "365", value: String(job ? job.keep : 7) });
  const enabled = checkbox("bk-enabled", t("backups.enabled"), job ? job.enabled : true);
  openDialog({
    title: isNew ? t("backups.add") : job.name,
    body: h("div", {}, field("bk-name", t("backups.name"), name), field("bk-source", t("backups.source"), source), field("bk-dest", t("backups.dest"), dest), field("bk-days", t("backups.days"), days), field("bk-hour", t("backups.hour"), hour), field("bk-keep", t("backups.keep"), keep), enabled.row),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          await api.saveBackup({ name: name.value.trim(), source: source.value.trim(), dest: dest.value.trim(), days: Number(days.value), hour: Number(hour.value), keep: Number(keep.value), enabled: enabled.input.checked });
          reload();
        },
      },
    ],
  });
}

async function runNow(job, reload) {
  try {
    await api.runBackup(job.name);
    toast(t("backups.started"));
    setTimeout(reload, 800);
  } catch (e) {
    toast(e.message, "error");
  }
}

function removeDialog(job, reload) {
  openDialog({
    title: t("app.remove"),
    body: h("p", {}, t("backups.remove_text", { name: job.name })),
    actions: [{ label: t("app.remove"), kind: "danger", run: async () => {
      await api.removeBackup(job.name);
      selectedName = null;
      reload();
    } }],
  });
}

async function snapshotsDialog(job) {
  let list;
  try {
    list = await api.backupSnapshots(job.name);
  } catch (e) {
    toast(e.message, "error");
    return;
  }
  openDialog({
    title: job.name,
    body: list.length ? h("ul", {}, [...list].reverse().map((s) => h("li", {}, h("code", {}, `${job.dest}/${s}`)))) : h("p", { class: "muted" }, t("backups.no_snapshot")),
    actions: [],
  });
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const manage = can("backups.manage");
  const jobs = data.jobs;
  if (!jobs.some((j) => j.name === selectedName)) selectedName = null;
  const selected = jobs.find((j) => j.name === selectedName) || null;
  root.append(
    pageBar(
      t("backups.title"),
      button(t("app.add"), { iconName: "plus", disabled: !manage, onClick: () => jobDialog(null, reload) }),
      button(t("backups.run"), { iconName: "refresh", disabled: !(manage && selected && !selected.running), onClick: () => runNow(selected, reload) }),
      button(t("backups.edit"), { iconName: "gear", disabled: !(manage && selected), onClick: () => jobDialog(selected, reload) }),
      button(t("backups.snapshots"), { iconName: "folder", disabled: !selected, onClick: () => snapshotsDialog(selected) }),
      button(t("app.remove"), { iconName: "trash", disabled: !(manage && selected), onClick: () => removeDialog(selected, reload) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
    grid(
      [
        { title: t("backups.name"), cell: (j) => h("span", { class: "strong" }, icon("folder"), j.name, j.enabled ? null : h("span", { class: "state off" }, t("backups.off"))) },
        { title: t("backups.source"), cell: (j) => j.source },
        { title: t("backups.dest"), cell: (j) => j.dest },
        { title: t("backups.when"), cell: (j) => t("backups.every", { days: j.days, hour: String(j.hour).padStart(2, "0") }) },
        { title: t("backups.snapshots"), cell: (j) => String(j.snapshots) },
        { title: t("backups.last"), cell: (j) => (j.running ? t("backups.running") : j.last ? h("span", { class: j.last.ok ? "" : "bad", title: j.last.summary }, `${when(j.last.time)}${j.last.ok ? "" : " ✕"}`) : t("backups.never")) },
      ],
      jobs,
      {
        empty: t("backups.none"),
        label: t("backups.title"),
        onSelect: (j) => {
          selectedName = j.name;
          reload();
        },
        isSelected: (j) => j.name === selectedName,
        menu: (j) => [
          { label: t("backups.run"), iconName: "refresh", disabled: !manage || j.running, reason: t("app.not_allowed"), onClick: () => runNow(j, reload) },
          { label: t("backups.edit"), iconName: "gear", disabled: !manage, reason: t("app.not_allowed"), onClick: () => jobDialog(j, reload) },
          { label: t("backups.snapshots"), iconName: "folder", onClick: () => snapshotsDialog(j) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage, reason: t("app.not_allowed"), onClick: () => removeDialog(j, reload) },
        ],
      },
    ),
  );
  return root;
}
