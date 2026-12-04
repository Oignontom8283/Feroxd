// What the entries of the menu of the disks page do. Some open one of the windows of `storage-actions.js` (they erase
// what is on a device, so they ask to type its name); the others chain several operations, for example "new volume" in
// the room next to the system: add a partition there, format it, mount it. Each step is a task of the server and the
// window shows where it is. The server checks everything again; nothing here is a protection.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api, ApiError } from "../api.js";
import * as fmt from "../format.js";
import { notice, field, openDialog, toast, properties, checkbox } from "../components.js";
import { raidCard } from "../widgets.js";
import { findBlock, raidCandidates, resizeLimits, SECTOR, MIB } from "../disk-model.js";
import { partitionDialog, formatDialog, raidAddDialog, raidStopDialog, volumeDialog, confirmField, freeDevices, unmountNotice, holdsNotice } from "./storage-actions.js";

export const ACTION_ICON = {
  newVolume: "folder",
  newSimpleVolume: "part",
  createRaid: "raid",
  prepareDisk: "disk",
  format: "trash",
  deletePartition: "trash",
  resize: "maximize",
  addToRaid: "plus",
  dissolveRaid: "close",
  stopRaid: "close",
  removeVolume: "trash",
  unmount: "block",
  mountVolume: "plus",
};

/** The fewest members each level needs. */
const MIN_MEMBERS = { 0: 2, 1: 2, 5: 3, 6: 4, 10: 4 };

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits for the task the server started to end; throws what went wrong. */
async function waitTask(started) {
  const id = started.task;
  for (let i = 0; i < 400; i += 1) {
    await sleep(600);
    let list;
    try {
      list = await api.tasks();
    } catch (e) {
      if (e instanceof ApiError && e.status === 403) {
        // not allowed to read the tasks: give it time, the next step reports a failure of its own
        await sleep(3000);
        return;
      }
      throw e;
    }
    const task = list.find((x) => x.id === id);
    if (!task || task.state === "running") continue;
    if (task.state === "succeeded") return;
    throw new Error(task.detail || t("err.generic"));
  }
  throw new Error(t("wiz.timeout"));
}

/** A list of the steps, each marked while it runs and when it is done. Returns {node, run(steps)}. */
function stepList(labels) {
  const items = labels.map((text) => h("li", { class: "wiz-step" }, h("span", { class: "wiz-mark" }, "·"), h("span", {}, text)));
  const mark = (i, state) => {
    const el = items[i];
    el.className = `wiz-step ${state}`;
    el.firstChild.textContent = state === "done" ? "✔" : state === "run" ? "…" : "·";
  };
  return {
    node: h("ol", { class: "wiz-steps" }, items),
    async run(steps) {
      for (let i = 0; i < steps.length; i += 1) {
        mark(i, "run");
        await steps[i]();
        mark(i, "done");
      }
    },
  };
}

function number(value, name, min, max) {
  const n = Number(value);
  if (!Number.isInteger(n) || n < min || n > max) throw new Error(t("wiz.bad_number", { name, min, max }));
  return n;
}

function finish(ctx, text) {
  toast(text);
  setTimeout(ctx.reload, 600);
}

function unusedName(base, taken) {
  let n = 1;
  let name = base;
  while (taken.has(name)) {
    n += 1;
    name = `${base}${n}`;
  }
  return name;
}

/** The disk named in the summary. */
function diskNamed(summary, name) {
  return summary.disks.find((d) => d.name === name);
}

/** The partition that now starts where the room did, found after the task that made it. */
async function partitionAt(disk, start) {
  for (let i = 0; i < 20; i += 1) {
    const summary = await api.summary();
    const d = diskNamed(summary, disk);
    const p = d && d.partitions.find((x) => x.start_sector === start);
    if (p) return p.name;
    await sleep(500);
  }
  throw new Error(t("wiz.not_shown"));
}

// -------------------------------------------------------------------------------------------- volumes in the room

function roomWizard(block, ctx, mode) {
  const { summary, volumes } = ctx;
  const region = block.region;
  const maxMib = Math.floor(region.size_sectors / MIB);
  const taken = new Set(volumes.map((v) => v.name));
  const size = h("input", { id: "wiz-size", type: "text", inputmode: "numeric", value: String(maxMib), autocomplete: "off" });
  const name = h("input", { id: "wiz-name", type: "text", maxlength: "16", value: unusedName("data", taken), autocomplete: "off" });
  const label = h("input", { id: "wiz-label", type: "text", maxlength: "16", autocomplete: "off" });
  const feroxd = mode === "feroxd";
  const steps = stepList([
    t("wiz.step.partition", { disk: block.disk }),
    t("wiz.step.format"),
    ...(feroxd ? [t("wiz.step.mount", { path: `/srv/volumes/${name.value}` })] : []),
  ]);
  name.addEventListener("input", () => {
    const last = steps.node.lastChild;
    if (feroxd && last) last.lastChild.textContent = t("wiz.step.mount", { path: `/srv/volumes/${name.value.trim()}` });
  });
  openDialog({
    title: feroxd ? t("wiz.volume_title", { disk: block.disk }) : t("wiz.simple_title", { disk: block.disk }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      field("wiz-size", t("wiz.size"), size, t("wiz.size_help", { max: maxMib, total: fmt.size(region.size_sectors * SECTOR) })),
      feroxd ? field("wiz-name", t("wiz.volume_name"), name, t("wiz.volume_name_help")) : field("wiz-label", t("storage.label"), label, t("storage.label_help")),
      h("h4", { class: "wiz-h" }, t("wiz.will_do")),
      steps.node,
    ),
    actions: [
      {
        label: t("wiz.create"),
        kind: "primary",
        run: async () => {
          const mib = number(size.value, t("wiz.size"), 1, maxMib);
          const volumeName = name.value.trim();
          const text = label.value.trim();
          let device = "";
          await steps.run([
            async () => {
              await waitTask(await api.addPartition(block.disk, region.start_sector, mib));
              device = await partitionAt(block.disk, region.start_sector);
            },
            async () => {
              if (feroxd) await waitTask(await api.createVolume(volumeName, device, device));
              else await waitTask(await api.formatDevice(device, text, device));
            },
            ...(feroxd ? [async () => {}] : []),
          ]);
          finish(ctx, t("wiz.done"));
        },
      },
    ],
  });
}

/** A blank disk: it gets a table with one partition, then the volume. Erases the disk, so its name is typed. */
function blankDiskWizard(block, ctx) {
  const confirm = confirmField(block.disk, "wiz-confirm");
  const name = h("input", { id: "wiz-name", type: "text", maxlength: "16", value: unusedName("data", new Set(ctx.volumes.map((v) => v.name))), autocomplete: "off" });
  const steps = stepList([t("wiz.step.table", { disk: block.disk }), t("wiz.step.format"), t("wiz.step.mount", { path: "/srv/volumes/…" })]);
  openDialog({
    title: t("wiz.volume_title", { disk: block.disk }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      notice("warn", "", t("storage.partition_warn", { name: block.disk, size: fmt.size(block.sizeSectors * SECTOR) })),
      unmountNotice({ mounted: block.item.mounted_at }),
      field("wiz-name", t("wiz.volume_name"), name, t("wiz.volume_name_help")),
      confirm.row,
      h("h4", { class: "wiz-h" }, t("wiz.will_do")),
      steps.node,
    ),
    actions: [
      {
        label: t("wiz.create"),
        kind: "danger",
        run: async () => {
          confirm.check();
          const volumeName = name.value.trim();
          let device = "";
          await steps.run([
            async () => {
              await waitTask(await api.partitionDisk(block.disk, [{}], confirm.value()));
              device = await partitionAt(block.disk, 2048);
            },
            async () => {},
            async () => waitTask(await api.createVolume(volumeName, device, device)),
          ]);
          finish(ctx, t("wiz.done"));
        },
      },
    ],
  });
}

// ----------------------------------------------------------------------------------------------------- RAID arrays

function raidWizard(ctx) {
  const { summary, volumes, selection } = ctx;
  const rooms = raidCandidates(summary);
  const existing = freeDevices(summary);
  const picked = new Set();
  for (const id of selection) {
    const found = findBlock(summary, id, volumes);
    if (!found) continue;
    const { row, block } = found;
    if (!block || block.type === "free" || block.type === "blank") {
      if (rooms.some((r) => r.disk === row.name)) picked.add(`room:${row.name}`);
      else picked.add(`dev:${row.name}`);
    } else if (block.type === "partition") picked.add(`dev:${block.name}`);
  }
  // a RAID needs at least two members: the clicked room is joined by the biggest other one
  for (const room of [...rooms].sort((a, b) => b.largest - a.largest)) {
    if (picked.size >= 2) break;
    picked.add(`room:${room.disk}`);
  }
  const level = h("select", { id: "wiz-level" }, ["1", "0", "5", "6", "10"].map((l) => h("option", { value: l }, `RAID ${l}`)));
  const taken = new Set([...summary.raids.map((r) => r.name), ...summary.disks.map((d) => d.name)]);
  let index = 0;
  while (taken.has(`md${index}`)) index += 1;
  const array = h("input", { id: "wiz-array", type: "text", value: `md${index}`, autocomplete: "off" });
  const size = h("input", { id: "wiz-size", type: "text", inputmode: "numeric", autocomplete: "off" });
  const makeVolume = h("input", { id: "wiz-mkvol", type: "checkbox" });
  makeVolume.checked = true;
  const volName = h("input", { id: "wiz-name", type: "text", maxlength: "16", value: unusedName("data", new Set(volumes.map((v) => v.name))), autocomplete: "off" });
  const typed = h("input", { id: "wiz-confirm", type: "text", autocomplete: "off", spellcheck: "false" });

  const boxes = [
    ...rooms.map((r) => ({ key: `room:${r.disk}`, text: t("wiz.member_room", { disk: r.disk, size: fmt.size(r.largest * SECTOR) }), room: r })),
    ...existing.map((d) => ({ key: `dev:${d.name}`, text: t("wiz.member_device", { name: d.name, size: fmt.size(d.size) }), device: d })),
  ].map((b, i) => {
    const input = h("input", { type: "checkbox", id: `wiz-m-${i}` });
    input.checked = picked.has(b.key);
    return { ...b, input, row: h("div", { class: "check" }, input, h("label", { for: `wiz-m-${i}` }, b.text)) };
  });

  const chosen = () => boxes.filter((b) => b.input.checked);
  function refreshSize() {
    const rs = chosen().filter((b) => b.room);
    const most = rs.length ? Math.min(...rs.map((b) => Math.floor(b.room.largest / MIB))) : 0;
    size.disabled = !rs.length;
    if (rs.length && (!size.value || Number(size.value) > most)) size.value = String(most);
    if (!rs.length) size.value = "";
  }
  boxes.forEach((b) => b.input.addEventListener("change", refreshSize));
  refreshSize();

  openDialog({
    title: t("wiz.raid_title"),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      field("wiz-level", t("raid.level"), level),
      h("div", { class: "frow" }, h("span", {}, t("raid.members")), h("div", { class: "fcontrol access-list" }, boxes.length ? boxes.map((b) => b.row) : h("span", { class: "muted" }, t("storage.no_free")))),
      field("wiz-size", t("wiz.member_size"), size, t("wiz.member_size_help")),
      field("wiz-array", t("storage.raid_name"), array),
      h("div", { class: "frow check" }, h("span", {}), h("div", { class: "fcontrol" }, makeVolume, h("label", { for: "wiz-mkvol" }, t("wiz.then_volume")))),
      field("wiz-name", t("wiz.volume_name"), volName, t("wiz.volume_name_help")),
      field("wiz-confirm", t("wiz.confirm_raid"), typed, t("wiz.confirm_raid_help")),
    ),
    actions: [
      {
        label: t("storage.raid_create"),
        kind: "primary",
        run: async () => {
          const members = chosen();
          const name = array.value.trim();
          const fewest = MIN_MEMBERS[level.value];
          if (members.length < fewest) throw new Error(t("wiz.need_members", { level: level.value, n: fewest }));
          const erases = members.some((b) => b.device);
          if (erases && typed.value.trim() !== name) throw new Error(t("storage.confirm_wrong", { name }));
          const mib = members.some((b) => b.room) ? number(size.value, t("wiz.member_size"), 1, 1_000_000_000) : 0;
          const devices = [];
          const made = [];
          try {
          for (const b of members) {
            if (b.device) {
              devices.push(b.device.name);
              continue;
            }
            const region = b.room.regions.reduce((a, r) => (r.size_sectors > a.size_sectors ? r : a));
            if (mib * MIB > region.size_sectors) throw new Error(t("wiz.too_big", { disk: b.room.disk, max: Math.floor(region.size_sectors / MIB) }));
            await waitTask(await api.addPartition(b.room.disk, region.start_sector, mib));
            const created = await partitionAt(b.room.disk, region.start_sector);
            devices.push(created);
            made.push(created);
          }
          await waitTask(await api.createRaid(name, level.value, devices, name));
          if (makeVolume.checked) {
            await sleep(1500);
            await waitTask(await api.createVolume(volName.value.trim(), name, name));
          }
          } catch (e) {
            // what was made before the problem stays: say so, so that nothing is left unexplained
            if (made.length) {
              ctx.reload();
              throw new Error(`${e.message} ${t("wiz.partial", { parts: made.join(", ") })}`);
            }
            throw e;
          }
          finish(ctx, t("wiz.done"));
        },
      },
    ],
  });
}

function dissolveDialog(block, ctx) {
  const confirm = confirmField(block.name, "wiz-confirm");
  openDialog({
    title: t("wiz.dissolve_title", { name: block.name }),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, notice("warn", "", t("wiz.dissolve_warn", { name: block.name })), unmountNotice({ mounted: block.item.mounted_at }), confirm.row),
    actions: [
      {
        label: t("act.dissolveRaid"),
        kind: "danger",
        run: async () => {
          confirm.check();
          await api.dissolveRaid(block.name, confirm.value());
          toast(t("storage.started"));
          setTimeout(ctx.reload, 1500);
        },
      },
    ],
  });
}

/** A new size for a partition or an array: up to the room right after it; smaller only when nothing uses it. */
function resizeDialog(block, ctx) {
  const lim = resizeLimits(ctx.summary, block);
  const gib = (m) => (m / 1024).toFixed(m < 10240 ? 2 : 1);
  const min = lim.canShrink ? 16 : lim.now;
  const size = h("input", { id: "rs-size", type: "number", min: String(min), max: String(lim.max), step: "1", value: String(lim.max) });
  const shown = h("span", { class: "muted" });
  const show = () => (shown.textContent = ` MiB (${gib(Number(size.value) || 0)} Gio)`);
  size.addEventListener("input", show);
  show();
  openDialog({
    title: t("wiz.resize_title", { name: block.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      properties([
        [t("wiz.resize_now"), `${gib(lim.now)} Gio`],
        [t("wiz.resize_max"), `${gib(lim.max)} Gio`],
      ]),
      field("rs-size", t("wiz.resize_new"), h("span", {}, size, shown), lim.canShrink ? t("wiz.resize_shrink_help") : t(lim.why === "array" ? "wiz.resize_grow_only_array" : "wiz.resize_grow_only")),
    ),
    actions: [
      {
        label: t("act.resize"),
        kind: "primary",
        run: async () => {
          const v = Math.floor(Number(size.value));
          if (!(v >= min && v <= lim.max) || v === lim.now) throw new Error(t("wiz.resize_bad", { min: gib(min), max: gib(lim.max) }));
          await api.resizeStorage(block.name, v);
          toast(t("storage.started"));
          setTimeout(ctx.reload, 1500);
        },
      },
    ],
  });
}

function deletePartitionDialog(block, ctx) {
  const confirm = confirmField(block.name, "wiz-confirm");
  openDialog({
    title: t("wiz.delete_title", { name: block.name }),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      notice("warn", "", t("wiz.delete_warn", { name: block.name, disk: block.disk })),
      holdsNotice({ name: block.name, holds: block.item.holds }),
      unmountNotice({ mounted: block.item.mounted_at }),
      confirm.row,
    ),
    actions: [
      {
        label: t("act.deletePartition"),
        kind: "danger",
        run: async () => {
          confirm.check();
          await api.deletePartition(block.name, confirm.value());
          toast(t("storage.started"));
          setTimeout(ctx.reload, 1500);
        },
      },
    ],
  });
}

/** Removes a volume of Feroxd; when it lives on a partition, the partition can be deleted with it. */
function removeVolumeDialog(volume, ctx, block) {
  const partition = block && block.type === "partition" ? block : null;
  const alsoPartition = partition ? checkbox("rv-part", t("storage.volume_remove_partition", { name: partition.name }), false) : null;
  const confirm = partition ? confirmField(partition.name, "rv-confirm") : null;
  if (confirm) confirm.row.hidden = true;
  if (alsoPartition) alsoPartition.input.addEventListener("change", () => (confirm.row.hidden = !alsoPartition.input.checked));
  openDialog({
    title: t("storage.volume_remove_title", { name: volume.name }),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, h("p", {}, t("storage.volume_remove_text", { path: volume.mount_point })), alsoPartition ? alsoPartition.row : null, confirm ? confirm.row : null),
    actions: [
      {
        label: t("app.remove"),
        kind: "danger",
        run: async () => {
          const both = alsoPartition && alsoPartition.input.checked;
          if (both) confirm.check();
          await waitTask(await api.removeVolume(volume.name));
          if (both) {
            await waitTask(await api.deletePartition(partition.name, confirm.value()));
            toast(t("storage.volume_and_partition_removed"));
          } else toast(t("storage.started"));
          setTimeout(ctx.reload, 800);
        },
      },
    ],
  });
}

/** Unmounts what is mounted, once the server finds nothing that uses it; otherwise says what does. */
async function unmountAction(block, ctx) {
  let usage = ctx.usages && ctx.usages[block.name];
  if (!usage) {
    try {
      usage = await api.deviceUsage(block.name);
    } catch (e) {
      toast(e.message, "error");
      return;
    }
  }
  const sharesUsing = usage.shares.filter((s) => s.enabled);
  if (sharesUsing.length || usage.holders.length) {
    busyDialog(block, usage, sharesUsing, ctx);
    return;
  }
  openDialog({
    title: t("storage.unmount_title", { name: block.name }),
    body: h("div", {}, h("p", {}, t("storage.unmount_text", { paths: usage.mounts.join(", ") }))),
    actions: [
      {
        label: t("act.unmount"),
        kind: "primary",
        run: async () => {
          await waitTask(await api.unmountDevice(block.name));
          toast(t("storage.unmounted", { name: block.name }));
          setTimeout(ctx.reload, 500);
        },
      },
    ],
  });
}

/** What keeps a volume mounted: the shares, the programs, or something this machine does not know. */
function busyDialog(block, usage, sharesUsing, ctx) {
  const mounts = usage.mounts.join(", ");
  const parts = [];
  if (sharesUsing.length) {
    parts.push(notice("warn", "", t("storage.busy_shares", { name: block.name, shares: sharesUsing.map((s) => `“${s.name}”`).join(", ") })));
    parts.push(h("ul", {}, sharesUsing.map((s) => h("li", {}, h("strong", {}, s.name), " ", h("code", {}, s.path)))));
  }
  if (usage.holders.length) {
    parts.push(notice("warn", "", t("storage.busy_programs", { name: block.name })));
    parts.push(
      h("table", { class: "grid small" }, h("thead", {}, h("tr", {}, h("th", {}, "PID"), h("th", {}, t("storage.program")), h("th", {}, t("storage.user")))), h("tbody", {}, usage.holders.map((p) => h("tr", {}, h("td", {}, String(p.pid)), h("td", {}, p.name), h("td", {}, p.user))))),
    );
  }
  if (!usage.volume && !sharesUsing.length) parts.push(notice("info", "", t("storage.busy_unknown", { name: block.name, mounts })));
  const mount = usage.mounts[0] || "";
  const help = h(
    "details",
    { class: "diag" },
    h("summary", {}, t("storage.diag_title")),
    h("p", {}, t("storage.diag_text")),
    h("pre", { class: "recovery" }, [`findmnt ${mount}`, `fuser -vm ${mount}`, `lsof +f -- ${mount}`, `systemctl status smbd ssh`, `umount ${mount}`].join("\n")),
  );
  openDialog({
    title: t("storage.busy_title", { name: block.name }),
    body: h("div", {}, ...parts, help),
    actions: sharesUsing.map((s) => ({
      label: t("storage.disable_share", { name: s.name }),
      run: async () => {
        await api.setShareEnabled(s.name, false);
        toast(t("shares.disabled_done", { name: s.name }));
        setTimeout(ctx.reload, 300);
      },
    })),
  });
}

/** Mounts a volume of Feroxd that was unmounted. */
async function mountAction(volume, ctx) {
  try {
    await waitTask(await api.mountVolume(volume.name));
    toast(t("storage.mounted", { name: volume.name }));
    setTimeout(ctx.reload, 500);
  } catch (e) {
    toast(e.message, "error");
  }
}

// ------------------------------------------------------------------------------------------------------ properties

function propertiesDialog(ctx) {
  const found = ctx.selection.map((id) => findBlock(ctx.summary, id, ctx.volumes)).filter(Boolean);
  if (found.length !== 1) return;
  const { row, block } = found[0];
  const item = block ? block.item : row.item;
  const isDisk = !block || block.type === "array" || block.type === "blank" || block.type === "whole";
  const size = block ? block.sizeSectors * SECTOR : row.sizeBytes;
  const rows = [
    [t("disks.name"), item.name],
    [t("disks.size"), fmt.size(size)],
    isDisk && item.model ? [t("disks.model"), item.model] : null,
    block && block.type === "partition" ? [t("disks.part", { n: item.number }), block.disk] : null,
    block && block.type === "partition" ? [t("disks.start"), String(item.start_sector)] : null,
    block && block.fs ? [t("disks.col.fs"), block.fs.type] : null,
    item.mounted_at && item.mounted_at.length ? [t("disks.mounted_at"), item.mounted_at.map((m) => h("code", {}, m)).flatMap((c) => [c, " "])] : null,
    item.held_by && item.held_by.length ? [t("disks.used_by"), item.held_by.join(", ")] : null,
    block && block.volume ? [t("wiz.volume_of_feroxd"), block.volume.name] : null,
  ];
  const why = item.protected_reasons && item.protected_reasons.length
    ? h("div", {}, h("h4", {}, t("disks.reasons")), h("ul", {}, item.protected_reasons.map((r) => h("li", {}, r))))
    : h("p", { class: "muted" }, t("disks.nothing_protects"));
  const array = block && block.array ? raidCard(block.array) : null;
  openDialog({ title: item.name, body: h("div", { class: "wiz-props" }, properties(rows), array, why), actions: [] });
}

// ---------------------------------------------------------------------------------------------------- the entries

/** Does what the entry says. `ctx`: {summary, volumes, reload, selection}. */
export function runAction(id, ctx) {
  if (id === "properties") return propertiesDialog(ctx);
  if (id === "createRaid") return raidWizard(ctx);
  const found = ctx.selection.map((x) => findBlock(ctx.summary, x, ctx.volumes)).filter(Boolean);
  if (found.length !== 1 || !found[0].block) return undefined;
  const { block } = found[0];
  const device = { name: block.name, size_bytes: block.sizeSectors * SECTOR, mounted: block.item && block.item.mounted_at ? block.item.mounted_at : [], holds: (block.item && block.item.holds) || null };
  switch (id) {
    case "newVolume":
      if (block.type === "free") return roomWizard(block, ctx, "feroxd");
      if (block.type === "blank") return blankDiskWizard(block, ctx);
      return volumeDialog(device, ctx.reload);
    case "newSimpleVolume":
      return roomWizard(block, ctx, "simple");
    case "prepareDisk":
      return partitionDialog({ name: block.name, size_bytes: block.sizeSectors * SECTOR, mounted: device.mounted }, ctx.reload);
    case "format":
      return formatDialog(device, ctx.reload);
    case "deletePartition":
      return deletePartitionDialog(block, ctx);
    case "resize":
      return resizeDialog(block, ctx);
    case "addToRaid":
      return raidAddDialog(ctx.summary, device, ctx.reload);
    case "dissolveRaid":
      return dissolveDialog(block, ctx);
    case "stopRaid":
      return raidStopDialog(block.array || { name: block.name }, ctx.reload);
    case "unmount":
      return unmountAction(block, ctx);
    case "mountVolume":
      return block.volume ? mountAction(block.volume, ctx) : undefined;
    case "removeVolume":
      return block.volume ? removeVolumeDialog(block.volume, ctx, block) : undefined;
    default:
      return undefined;
  }
}

