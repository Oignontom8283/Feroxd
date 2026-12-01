import test from "node:test";
import assert from "node:assert/strict";
import { diskRows, volumeRows, actionsFor, findBlock, raidCandidates } from "../../crates/feroxd/ui/disk-model.js";

const MIB = 2048;

function part(name, number, start, size, extra = {}) {
  return { name, number, start_sector: start, size_sectors: size, mounted_at: [], held_by: [], protected: false, protected_reasons: [], ...extra };
}

function disk(name, sizeMib, partitions = [], extra = {}) {
  return {
    name, kind: "disk", size_bytes: sizeMib * 1024 * 1024, removable: false, rotational: null, model: null, protected: false,
    protected_reasons: [], mounted_at: [], held_by: [], partitions, free_regions: [], add_partition_blocked: null, ...extra,
  };
}

/** The test machine: vda and vdb carry md0 (the system) with 1 GiB of room each, vdc is blank. */
function machine() {
  const system = (n) => part(n, 1, 2048, 2048 * MIB, { held_by: ["md0"], protected: true, protected_reasons: ["the running system (through md0)"] });
  const room = { start_sector: 2048 + 2048 * MIB, size_sectors: 1022 * MIB };
  return {
    disks: [
      disk("md0", 2047, [], { kind: "raid", protected: true, protected_reasons: ["the running system"], mounted_at: ["/"], add_partition_blocked: "only disks" }),
      disk("vda", 3072, [system("vda1")], { protected: true, protected_reasons: ["it contains vda1, which is protected"], free_regions: [room] }),
      disk("vdb", 3072, [system("vdb1")], { protected: true, protected_reasons: ["it contains vdb1, which is protected"], free_regions: [room] }),
      disk("vdc", 512, [], { add_partition_blocked: "it has no partitions: prepare the whole disk instead" }),
    ],
    raids: [{ name: "md0", level: "raid1", state: "clean", degraded: 0, members: [{ device: "vda1" }, { device: "vdb1" }], activity: null }],
    volumes: [{ mount_point: "/", source: "/dev/md0", fs_type: "ext4", total_bytes: 1900e6, used_bytes: 1100e6, available_bytes: 690e6 }],
  };
}

test("an array is a row of its own and the system partitions that make it are members", () => {
  const rows = diskRows(machine());
  assert.deepEqual(rows.map((r) => r.id), ["a:md0", "d:vda", "d:vdb", "d:vdc"]);
  const vda = rows.find((r) => r.id === "d:vda");
  assert.deepEqual(vda.blocks.map((b) => [b.type, b.state]), [["partition", "member"], ["free", "unallocated"]]);
  assert.equal(rows[0].blocks[0].fs.type, "ext4");
});

test("a disk that is entirely in an array is not shown: the array stands for it", () => {
  const m = machine();
  m.raids = [{ name: "md0", level: "raid1", state: "clean", degraded: 0, members: [{ device: "vda" }, { device: "vdb" }], activity: null }];
  assert.deepEqual(diskRows(m).map((r) => r.id), ["a:md0", "d:vdc"]);
});

test("the room next to the system partition is a block that can take a volume", () => {
  const m = machine();
  const free = findBlock(m, `f:vda:${2048 + 2048 * MIB}`);
  assert.ok(free, "the unallocated block is found again by its id");
  const actions = Object.fromEntries(actionsFor(m, [free.block.id]).map((a) => [a.id, a]));
  assert.equal(actions.newVolume.enabled, true);
  assert.equal(actions.newSimpleVolume.enabled, true);
  assert.equal(actions.createRaid.enabled, true, "two disks have room");
});

test("the system is never offered for change and the reason is told", () => {
  const m = machine();
  const sys = actionsFor(m, ["a:md0"]);
  for (const id of ["format", "dissolveRaid", "stopRaid", "newVolume"]) {
    const a = sys.find((x) => x.id === id);
    assert.equal(a.enabled, false, id);
    assert.match(a.reason, /running system/, id);
  }
  const member = actionsFor(m, ["p:vda1"]);
  assert.ok(member.filter((a) => a.id !== "addToRaid").every((a) => !a.enabled));
});

test("a blank disk is prepared as a whole", () => {
  const m = machine();
  const a = Object.fromEntries(actionsFor(m, ["d:vdc"]).map((x) => [x.id, x]));
  assert.equal(a.prepareDisk.enabled, true);
  assert.equal(a.newVolume.enabled, true);
});

test("two disks selected can only become an array, and only when they are free", () => {
  const m = machine();
  const ids = [`f:vda:${2048 + 2048 * MIB}`, `f:vdb:${2048 + 2048 * MIB}`];
  assert.deepEqual(actionsFor(m, ids).map((a) => [a.id, a.enabled]), [["createRaid", true]]);
  const bad = actionsFor(m, ["p:vda1", "d:vdc"]);
  assert.equal(bad[0].enabled, false);
});

test("the volumes of the table leave out the members and the room", () => {
  const rows = volumeRows(machine());
  assert.deepEqual(rows.map((r) => r.id), ["a:md0", "d:vdc"]);
  assert.equal(rows[0].layout, "raid1");
  assert.equal(rows[0].fs, "ext4");
  assert.equal(rows[1].status, "blank");
});

test("an array that is rebuilding says so in its status", () => {
  const m = machine();
  m.raids[0].activity = { action: "resync", percent: 41.6 };
  assert.equal(volumeRows(m)[0].status, "activity:resync:42");
  m.raids[0].activity = null;
  m.raids[0].degraded = 1;
  assert.equal(volumeRows(m)[0].status, "degraded");
});

test("the disks that can take a partition of an array are the ones with room", () => {
  assert.deepEqual(raidCandidates(machine()).map((c) => c.disk), ["vda", "vdb"]);
});

test("the label of a disk stands for the disk, and two labels can become an array", () => {
  const m = machine();
  assert.equal(findBlock(m, "d:vda").block, null);
  assert.deepEqual(actionsFor(m, ["d:vda", "d:vdb"]).map((a) => [a.id, a.enabled]), [["createRaid", true]]);
  assert.deepEqual(actionsFor(m, ["d:vda"]).map((a) => a.id), ["createRaid"]);
});

test("the volumes of Feroxd can be removed, and a partition that holds one can still be changed: the volume is released", () => {
  const m = machine();
  m.disks.push(disk("vde", 1024, [part("vde1", 1, 2048, 1000 * MIB, { mounted_at: ["/srv/volumes/data"] })]));
  m.volumes.push({ mount_point: "/srv/volumes/data", source: "/dev/vde1", fs_type: "ext4", total_bytes: 900e6, used_bytes: 1e6, available_bytes: 800e6 });
  const feroxd = [{ name: "data", mount_point: "/srv/volumes/data", device: "UUID=x" }];
  const a = Object.fromEntries(actionsFor(m, ["p:vde1"], feroxd).map((x) => [x.id, x]));
  assert.equal(a.removeVolume.enabled, true);
  assert.equal(a.format.enabled, true);
  assert.equal(a.deletePartition.enabled, true);
  assert.equal(a.newVolume.enabled, false, "it already holds a volume");
});

test("a partition that is only mounted is not the system: it can be changed (it is unmounted first)", () => {
  const m = machine();
  m.disks.push(disk("vde", 1024, [part("vde1", 1, 2048, 500 * MIB, { mounted_at: ["/srv/volumes/data"] })]));
  const block = findBlock(m, "p:vde1").block;
  assert.equal(block.state, "mounted");
  assert.equal(findBlock(m, "p:vda1").block.state, "member");
  assert.equal(actionsFor(m, ["p:vde1"]).find((a) => a.id === "format").enabled, true);
  assert.equal(diskRows(m)[0].blocks[0].state, "system", "the array that carries the system");
});

test("an array whose level is not known does not break the page", () => {
  const m = machine();
  m.raids[0].level = null;
  assert.equal(volumeRows(m)[0].layout, "raid");
  m.raids[0].state = null;
  m.raids[0].members = [];
  assert.doesNotThrow(() => diskRows(m));
  assert.doesNotThrow(() => volumeRows(m));
});

test("an array that carries partitions is drawn like a disk, with its room", () => {
  const m = machine();
  m.disks.push(
    disk("md1", 700, [part("md1p1", 1, 2048, 300 * MIB)], {
      kind: "raid",
      free_regions: [{ start_sector: 2048 + 300 * MIB, size_sectors: 390 * MIB }],
    }),
  );
  m.raids.push({ name: "md1", level: "raid1", state: "clean", degraded: 0, members: [{ device: "vdc1" }, { device: "vdd1" }], activity: null });
  const row = diskRows(m).find((r) => r.id === "a:md1");
  assert.equal(row.kind, "array");
  assert.deepEqual(row.blocks.map((b) => [b.type, b.name]), [["partition", "md1p1"], ["free", ""]]);
  // the room in an array takes a volume like the room of a disk
  const free = row.blocks[1];
  assert.equal(actionsFor(m, [free.id]).find((a) => a.id === "newVolume").enabled, true);
  // and the array itself, seen by its label, can be undone, stopped or extended
  assert.deepEqual(actionsFor(m, ["a:md1"]).map((a) => [a.id, a.enabled]), [["addToRaid", true], ["dissolveRaid", true], ["stopRaid", true]]);
});

test("an array with nothing on it is a blank disk: it can be prepared and given a volume", () => {
  const m = machine();
  m.disks.push(disk("md1", 700, [], { kind: "raid", add_partition_blocked: "it has no partitions: prepare the whole disk instead" }));
  m.raids.push({ name: "md1", level: "raid1", state: "clean", degraded: 0, members: [], activity: null });
  const row = diskRows(m).find((r) => r.id === "a:md1");
  assert.equal(row.blocks[0].type, "blank");
  assert.equal(actionsFor(m, ["a:md1"]).length, 3);
});

test("an array with a file system can be prepared as a partitioned disk, which removes the file system", () => {
  const m = machine();
  m.disks.push(disk("md1", 700, [], { kind: "raid", mounted_at: ["/srv/volumes/data"] }));
  m.raids.push({ name: "md1", level: "raid1", state: "clean", degraded: 0, members: [], activity: null });
  m.volumes.push({ mount_point: "/srv/volumes/data", source: "/dev/md1", fs_type: "ext4", total_bytes: 600e6, used_bytes: 1e6, available_bytes: 500e6 });
  const a = Object.fromEntries(actionsFor(m, ["a:md1"]).map((x) => [x.id, x]));
  assert.equal(a.prepareDisk.enabled, true);
  assert.equal(a.format.enabled, true);
  assert.equal(a.dissolveRaid.enabled, true);
});

import { natureOf, usageOf, treeRows } from "../../crates/feroxd/ui/disk-model.js";

test("each block has a colour of its nature, never of how full it is", () => {
  const m = machine();
  m.disks.push(disk("vde", 1024, [part("vde1", 1, 2048, 500 * MIB, { mounted_at: ["/srv/volumes/data"] }), part("vde2", 2, 2048 + 500 * MIB, 100 * MIB)]));
  m.volumes.push({ mount_point: "/srv/volumes/data", source: "/dev/vde1", fs_type: "ext4", total_bytes: 400e6, used_bytes: 300e6, available_bytes: 100e6 });
  const feroxd = [{ name: "data", mount_point: "/srv/volumes/data" }];
  const rows = diskRows(m, feroxd);
  const blocks = Object.fromEntries(rows.flatMap((r) => r.blocks).map((b) => [b.id, b]));
  assert.equal(natureOf(blocks["a:md0"]), "system", "an array is drawn by what it holds: here the system");
  assert.equal(natureOf(blocks["p:vda1"]), "member");
  assert.equal(natureOf(blocks["p:vde1"]), "feroxd");
  assert.equal(natureOf(blocks["p:vde2"]), "other");
  assert.equal(natureOf(rows.find((r) => r.id === "d:vda").blocks[1]), "unalloc");
  assert.equal(usageOf(blocks["p:vde1"]), 0.75);
  assert.equal(usageOf(blocks["p:vde2"]), null);
});

test("the table lists every device and what is on it, like lsblk, with the ids of the graphic view", () => {
  const m = machine();
  const rows = treeRows(m);
  assert.deepEqual(rows.map((r) => [r.id, r.depth]), [["a:md0", 0], ["d:vda", 0], ["p:vda1", 1], [`f:vda:${2048 + 2048 * MIB}`, 1], ["d:vdb", 0], ["p:vdb1", 1], [`f:vdb:${2048 + 2048 * MIB}`, 1], ["d:vdc", 0]]);
  assert.equal(rows[3].last, true);
  // a disk wholly in an array is still listed
  m.raids = [{ name: "md0", level: "raid1", state: "clean", degraded: 0, members: [{ device: "vda" }, { device: "vdb" }], activity: null }];
  assert.ok(treeRows(m).some((r) => r.id === "d:vda" && r.block === null));
});

test("a partitioned array shows its partitions inside, and a file system nothing mounts can be changed or kept as a volume", () => {
  const m = machine();
  m.disks.push(disk("md1", 4096, [part("md1p1", 1, 2048, 4000 * MIB, { holds: "fs:ext2/3/4" })], { kind: "raid" }));
  m.disks.push(disk("vdf", 1024, [part("vdf1", 1, 2048, 1000 * MIB, { holds: "raid:md9", protected: true, protected_reasons: ["it holds a member of the RAID array md9, which this system does not use"] })]));
  m.raids.push({ name: "md1", level: "raid1", state: "clean", degraded: 0, members: [{ device: "vdc" }], activity: null });
  const row = diskRows(m).find((r) => r.id === "a:md1");
  assert.deepEqual(row.blocks.map((b) => [b.name, b.state]), [["md1p1", "dormant"]]);
  const a = Object.fromEntries(actionsFor(m, ["p:md1p1"]).map((x) => [x.id, x]));
  for (const id of ["newVolume", "format", "deletePartition", "resize"]) assert.equal(a[id].enabled, true, id);
  assert.equal(findBlock(m, "p:vdf1").block.state, "held", "the member of an array of another system stays locked");
  const b = Object.fromEntries(actionsFor(m, ["p:vdf1"]).map((x) => [x.id, x]));
  assert.equal(b.deletePartition.enabled, false);
});
