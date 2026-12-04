// What the disks page draws, worked out from the summary of the machine: no page, no text, no network. The rows of the
// graphic view (one per disk or array, each a line of blocks as wide as what they hold), the volumes of the table above
// it, and what can be done to each thing and, when it cannot, why. Kept apart from the page so it can be tested.

export const SECTOR = 512;
/** Sectors in a MiB: the room and the partitions start and end on this boundary. */
export const MIB = 2048;

/** The first reason something is protected, as a sentence for a person. */
function firstReason(item) {
  return item.protected_reasons && item.protected_reasons.length ? item.protected_reasons[0] : "";
}

/** `sdc` → true when an array is built on the whole disk (then the disk is shown as the array, not by itself). */
function wholeDiskMembers(summary) {
  const names = new Set(summary.disks.map((d) => d.name));
  const whole = new Set();
  for (const array of summary.raids) for (const m of array.members) if (names.has(m.device)) whole.add(m.device);
  return whole;
}

/** The reasons the guard gives that are only about something being in use, not about the system or Feroxd. */
const JUST_IN_USE = [/^mounted at /, /^used by /, / is in use$/, /^it contains .*, which is protected$/, /^it holds /];

/** Does something protected (the running system, Feroxd itself) live on it? Being mounted is not enough. */
export function isSystem(item) {
  return (item.protected_reasons || []).some((reason) => !JUST_IN_USE.some((re) => re.test(reason)));
}

function stateOfPartition(p) {
  if (p.held_by.length) return "member";
  // something nothing here uses: the RAID arrays of another system are protected (`held`); a file system or swap
  // space nothing mounts can be changed (`dormant`), what it holds is said before it is erased
  if (p.holds) return p.protected ? "held" : "dormant";
  if (isSystem(p)) return "system";
  if (p.protected || p.mounted_at.length) return "mounted";
  return "free";
}

/** The file system mounted from `/dev/name`, if any. */
function fsOf(summary, name) {
  const v = summary.volumes.find((x) => x.source === `/dev/${name}`);
  return v ? { type: v.fs_type, mount: v.mount_point, total: v.total_bytes, used: v.used_bytes, available: v.available_bytes } : null;
}

function arrayOf(summary, name) {
  return summary.raids.find((r) => r.name === name) || null;
}

/** The sectors of a disk that are not partitions, as blocks, using the regions the server worked out. */
function blocksOfDisk(disk, summary) {
  const blocks = [];
  const total = Math.floor(disk.size_bytes / SECTOR);
  if (disk.partitions.length === 0) {
    // a whole disk with nothing in its table: a file system on it, or nothing at all
    const fs = fsOf(summary, disk.name);
    blocks.push({
      id: `d:${disk.name}`,
      type: disk.mounted_at.length || disk.held_by.length || disk.protected ? "whole" : "blank",
      name: disk.name,
      disk: disk.name,
      startSector: 0,
      sizeSectors: total,
      item: disk,
      fs,
      state: isSystem(disk) ? "system" : disk.mounted_at.length || disk.protected ? "mounted" : disk.held_by.length ? "member" : "unallocated",
    });
    return blocks;
  }
  const pieces = [];
  for (const p of disk.partitions) {
    pieces.push({ start: p.start_sector, sectors: p.size_sectors, partition: p });
  }
  for (const r of disk.free_regions || []) pieces.push({ start: r.start_sector, sectors: r.size_sectors, region: r });
  pieces.sort((a, b) => a.start - b.start);
  for (const piece of pieces) {
    if (piece.partition) {
      const p = piece.partition;
      blocks.push({
        id: `p:${p.name}`,
        type: "partition",
        name: p.name,
        disk: disk.name,
        startSector: p.start_sector,
        sizeSectors: p.size_sectors,
        item: p,
        fs: fsOf(summary, p.name),
        state: stateOfPartition(p),
        holders: p.held_by,
      });
    } else {
      blocks.push({
        id: `f:${disk.name}:${piece.start}`,
        type: "free",
        name: "",
        disk: disk.name,
        startSector: piece.start,
        sizeSectors: piece.sectors,
        region: piece.region,
        state: "unallocated",
        blockedReason: disk.add_partition_blocked,
      });
    }
  }
  // what is left that is neither a partition nor a region (the first MiB, the end of the disk, a gap too small to use)
  // is not drawn: it cannot be used
  return blocks;
}

/**
 * The rows of the graphic view: arrays first (a disk of its own, in the manner of a disk that is made of two), then
 * the disks. A disk that is entirely part of an array is not shown: the array stands for it. A disk of which only some
 * partitions belong to an array is shown, with those partitions as members, so that the room next to them stays seen.
 */
export function diskRows(summary, volumes = []) {
  const hidden = wholeDiskMembers(summary);
  const rows = [];
  for (const disk of summary.disks.filter((d) => d.kind === "raid")) {
    const array = arrayOf(summary, disk.name);
    const fs = fsOf(summary, disk.name);
    // an array that carries partitions, or nothing at all, is drawn like a disk: its room can be used
    const hasFileSystem = Boolean(fs) || disk.mounted_at.length > 0 || disk.held_by.length > 0;
    const asDisk = disk.partitions.length > 0 || (!hasFileSystem && !isSystem(disk));
    rows.push({
      id: `a:${disk.name}`,
      kind: "array",
      name: disk.name,
      sizeBytes: disk.size_bytes,
      item: disk,
      array,
      members: array ? array.members.map((m) => m.device) : [],
      blocks: asDisk
        ? blocksOfDisk(disk, summary)
        : [
        {
          id: `a:${disk.name}`,
          type: "array",
          name: disk.name,
          disk: disk.name,
          startSector: 0,
          sizeSectors: Math.floor(disk.size_bytes / SECTOR),
          item: disk,
          fs,
          array,
          state: isSystem(disk) ? "system" : disk.mounted_at.length || fs || disk.protected ? "mounted" : "free",
        },
      ],
    });
  }
  for (const disk of summary.disks.filter((d) => d.kind !== "raid")) {
    if (hidden.has(disk.name)) continue;
    rows.push({ id: `d:${disk.name}`, kind: "disk", name: disk.name, sizeBytes: disk.size_bytes, item: disk, model: disk.model, blocks: blocksOfDisk(disk, summary) });
  }
  // the volumes of Feroxd: the file system mounted in its folder
  for (const row of rows) {
    for (const b of row.blocks) {
      // mounted: found by where it is mounted; unmounted: by the partition its line of the list points to
      b.volume = (b.fs ? volumes.find((v) => v.mount_point === b.fs.mount) : null) || volumes.find((v) => v.device_name && v.device_name === b.name) || null;
    }
  }
  return rows;
}

/** The volumes of the table: each thing that holds, or can hold, a file system (not the members of an array). */
export function volumeRows(summary, volumes = []) {
  const out = [];
  for (const row of diskRows(summary, volumes)) {
    for (const b of row.blocks) {
      if (b.type === "free" || b.state === "member") continue;
      out.push(volumeOf(b, summary, row));
    }
  }
  return out;
}

/** `raid1` for an array of level raid1; plain `raid` when the kernel does not say (an inactive array, for example). */
export function layoutOfArray(array) {
  const level = array && typeof array.level === "string" ? array.level.replace("raid", "") : "";
  return `raid${level}`;
}

function volumeOf(block, summary, row) {
  const item = block.item;
  const array = block.array || null;
  let layoutName = "simple";
  if (array) layoutName = layoutOfArray(array);
  let status = "healthy";
  if (block.state === "system") status = "system";
  else if (block.state === "mounted") status = "mounted";
  if (array && array.degraded) status = "degraded";
  if (array && array.activity) status = `activity:${array.activity.action}:${Math.round(array.activity.percent ?? 0)}`;
  if (block.type === "blank") status = "blank";
  const sizeBytes = block.sizeSectors * SECTOR;
  return {
    id: block.id,
    name: block.fs ? block.fs.mount : block.name,
    device: block.name,
    layout: layoutName,
    status,
    fs: block.fs ? block.fs.type : "",
    capacityBytes: block.fs ? block.fs.total : sizeBytes,
    availableBytes: block.fs ? block.fs.available : null,
    usedBytes: block.fs ? block.fs.used : null,
    block,
    row,
    item,
  };
}

/** The pieces of the summary a selection stands for, found again after a reload. */
export function findBlock(summary, id, volumes = []) {
  for (const row of diskRows(summary, volumes)) {
    for (const b of row.blocks) if (b.id === id) return { row, block: b };
    // the label of a disk, at the left of its blocks, stands for the disk itself
    if (row.id === id) return { row, block: null };
  }
  return null;
}

/**
 * What can be done to a selection. Each entry is `{id, enabled, reason}`: `reason` is what a person should read when the
 * entry is not available (nothing is hidden without being explained). The server checks everything again.
 *
 * `selection` is a list of ids; several are selected only to build an array from disks.
 */
export function actionsFor(summary, selection, volumes = [], usages = {}) {
  const found = selection.map((id) => findBlock(summary, id, volumes)).filter(Boolean);
  const ok = (id) => ({ id, enabled: true, reason: "" });
  const no = (id, reason) => ({ id, enabled: false, reason });
  if (!found.length) return [];

  const arraysExist = summary.raids.length > 0;
  const withRoom = summary.disks.filter((d) => d.kind === "disk" && (d.free_regions || []).length && !d.add_partition_blocked);
  const raidPossible = withRoom.length >= 2;
  const raidReason = "need-two-rooms";

  if (found.length > 1) {
    // two or more things selected: only an array can be built from them
    const usable = found.every((f) => {
      if (f.row.kind !== "disk") return false;
      if (!f.block) return (f.row.item.free_regions || []).length > 0 || f.row.blocks.some((b) => b.type === "blank");
      return f.block.type === "free" || f.block.type === "blank" || (f.block.type === "partition" && !f.block.item.protected);
    });
    return [usable ? ok("createRaid") : no("createRaid", "pick-free")];
  }

  const { row, block } = found[0];
  if (!block) {
    if (row.kind === "array") {
      const d = row.item;
      const why = firstReason(d);
      return [
        d.protected ? no("addToRaid", why) : ok("addToRaid"),
        d.protected ? no("dissolveRaid", why) : ok("dissolveRaid"),
        d.protected ? no("stopRaid", why) : ok("stopRaid"),
      ];
    }
    // a disk as a whole: what is done to it is done to its blocks
    return raidPossible && (row.item.free_regions || []).length ? [ok("createRaid")] : [];
  }
  const protectedReason = block.item ? firstReason(block.item) : "";
  const list = [];
  switch (block.type) {
    case "free": {
      list.push(block.blockedReason ? no("newVolume", block.blockedReason) : ok("newVolume"));
      list.push(block.blockedReason ? no("newSimpleVolume", block.blockedReason) : ok("newSimpleVolume"));
      list.push(raidPossible ? ok("createRaid") : no("createRaid", raidReason));
      break;
    }
    case "blank": {
      list.push(block.item.protected ? no("prepareDisk", protectedReason) : ok("prepareDisk"));
      list.push(block.item.protected ? no("newVolume", protectedReason) : ok("newVolume"));
      list.push(raidPossible ? ok("createRaid") : no("createRaid", raidReason));
      break;
    }
    case "partition": {
      const p = block.item;
      const blocked = p.protected || p.held_by.length;
      const why = firstReason(p);
      list.push(blocked ? no("newVolume", why) : block.volume ? no("newVolume", "has-volume") : ok("newVolume"));
      list.push(blocked ? no("format", why) : ok("format"));
      list.push(blocked ? no("deletePartition", why) : ok("deletePartition"));
      if (p.held_by.length) list.push(no("resize", "member"));
      else {
        const lim = resizeLimits(summary, block);
        list.push(lim.max > lim.now || lim.canShrink ? ok("resize") : no("resize", "no-room"));
      }
      list.push(blocked ? no("addToRaid", why) : arraysExist ? ok("addToRaid") : no("addToRaid", "no-array"));
      list.push(...mountActions(block, usages));
      if (block.volume) list.push(ok("removeVolume"));
      break;
    }
    case "array": {
      const d = block.item;
      list.push(d.protected ? no("newVolume", firstReason(d)) : block.fs ? no("newVolume", "has-fs") : ok("newVolume"));
      list.push(d.protected ? no("format", firstReason(d)) : ok("format"));
      list.push(d.protected ? no("prepareDisk", firstReason(d)) : ok("prepareDisk"));
      list.push(ok("addToRaid"));
      list.push(resizeLimits(summary, block).max > Math.floor(block.sizeSectors / 2048) ? ok("resize") : no("resize", "no-room"));
      list.push(d.protected ? no("dissolveRaid", firstReason(d)) : ok("dissolveRaid"));
      list.push(d.protected ? no("stopRaid", firstReason(d)) : ok("stopRaid"));
      list.push(...mountActions(block, usages));
      if (block.volume) list.push(ok("removeVolume"));
      break;
    }
    case "whole": {
      const d = block.item;
      list.push(no("newVolume", firstReason(d) || "in-use"));
      list.push(no("format", firstReason(d) || "in-use"));
      break;
    }
    default:
      break;
  }
  void row;
  return list;
}

/**
 * Unmounting what is mounted, mounting a volume of Feroxd that was unmounted. An unmount that something prevents is
 * `blocked`: it stays in the menu, in red, and a click tells what uses it (`usages` holds what the server said).
 */
function mountActions(block, usages) {
  const item = block.item;
  const mounted = Boolean(item && item.mounted_at && item.mounted_at.length);
  if (!mounted) return block.volume ? [{ id: "mountVolume", enabled: true, reason: "" }] : [];
  const why = firstReason(item);
  if (why) return [{ id: "unmount", enabled: false, reason: why }];
  const u = usages[block.name];
  const busy = u && (u.shares.some((s) => s.enabled) || u.holders.length > 0);
  return [{ id: "unmount", enabled: true, blocked: Boolean(busy), reason: "" }];
}

/** The room right after a partition, in sectors (the unallocated stretch that follows it). */
function roomAfter(disk, start, size) {
  const end = start + size;
  const r = (disk.free_regions || []).find((f) => f.start_sector >= end && f.start_sector <= end + 2048);
  return r ? r.start_sector + r.size_sectors - end : 0;
}

/**
 * What a resize of a partition or an array may do, in MiB: {now, max, canShrink, why}. An array grows by the room
 * its smallest member has; a partition in use or mounted only grows.
 */
export function resizeLimits(summary, block) {
  const mib = (sectors) => Math.floor(sectors / 2048);
  if (block.type === "array") {
    const array = summary.raids.find((r) => r.name === block.name);
    const rooms = (array ? array.members : []).map((m) => {
      for (const d of summary.disks) {
        const p = (d.partitions || []).find((x) => x.name === m.device);
        if (p) return roomAfter(d, p.start_sector, p.size_sectors);
      }
      return 0;
    });
    const now = mib(block.sizeSectors);
    const more = rooms.length ? Math.min(...rooms) : 0;
    return { now, max: now + mib(more), canShrink: false, why: "array" };
  }
  const p = block.item;
  const disk = summary.disks.find((d) => d.name === block.disk);
  const now = mib(p.size_sectors);
  const max = now + mib(disk ? roomAfter(disk, p.start_sector, p.size_sectors) : 0);
  const inUse = p.protected || p.mounted_at.length > 0;
  return { now, max, canShrink: !inUse, why: inUse ? "in-use" : "" };
}

/** The disks that have room for an array of partitions of the same size, with the size that fits on all of them. */
export function raidCandidates(summary) {
  return summary.disks
    .filter((d) => d.kind === "disk" && !d.add_partition_blocked && (d.free_regions || []).length)
    .map((d) => ({ disk: d.name, regions: d.free_regions, largest: Math.max(...d.free_regions.map((r) => r.size_sectors)) }));
}

/**
 * What a block is, for its colour. An array is drawn as a disk: by what it holds, as a partition would be. `member` (a
 * partition or disk that belongs to an array, red), `feroxd` (a volume of Feroxd, green), `system` (what carries the
 * system or Feroxd), `raid` (an array that holds nothing yet, red), `other` (anything else, or what is not known),
 * `unalloc` (room, black).
 */
export function natureOf(block) {
  if (block.type === "free") return "unalloc";
  if (block.state === "member") return "member";
  if (block.volume) return "feroxd";
  if (block.state === "system") return "system";
  if (block.type === "array") return block.fs ? "other" : "raid";
  return "other";
}

/** How full the file system of a block is (0 to 1), or null when it holds none that is mounted. */
export function usageOf(block) {
  const fs = block.fs;
  if (!fs || !fs.total) return null;
  const room = (fs.used || 0) + (fs.available || 0);
  return room ? fs.used / room : null;
}

/**
 * The rows of the table in the manner of `lsblk`: each disk, then what is on it (partitions and room, one level in);
 * the arrays are devices of their own, with their partitions in the same way. `depth` is 0 or 1, `last` says whether
 * the row is the last one at its level (for the ├─ and └─ of the tree). The ids are those of the graphic view, so a row
 * and a block are the same thing for the selection and the actions.
 */
export function treeRows(summary, volumes = []) {
  const rows = diskRows(summary, volumes);
  const shown = new Set(rows.map((r) => r.name));
  const out = [];
  const push = (row) => {
    // a whole array or a blank disk is one block that stands for the device: no child line
    const children = row.blocks.filter((b) => b.type === "partition" || b.type === "free");
    const self = row.blocks.find((b) => b.id === row.id) || null;
    out.push({ id: row.id, depth: 0, last: true, kind: row.kind, row, block: self, item: row.item, name: row.name, sizeBytes: row.sizeBytes });
    children.forEach((b, i) => out.push({ id: b.id, depth: 1, last: i === children.length - 1, kind: b.type, row, block: b, item: b.item || null, name: b.name, sizeBytes: b.sizeSectors * SECTOR }));
  };
  rows.filter((r) => r.kind === "array").forEach(push);
  rows.filter((r) => r.kind === "disk").forEach(push);
  // the disks that are entirely in an array are not in the graphic view: they are listed, with what holds them
  for (const d of summary.disks.filter((x) => x.kind !== "raid" && !shown.has(x.name))) {
    out.push({ id: `d:${d.name}`, depth: 0, last: true, kind: "disk", row: null, block: null, item: d, name: d.name, sizeBytes: d.size_bytes, heldBy: d.held_by });
  }
  return out;
}
