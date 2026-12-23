// The explorer: addresses, order, selection, columns.
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseTypedPath, displayPath, archiveStem, archiveBase, parseRoute, routeOf, sortEntries, rowsBetween, rowsInRect, tilesInRect, selectionOf, clickSelection, typeAhead, freeName, normalizePrefs, placeOf, folderOwn, withFolder, mostlyPictures, FOLDER_LIMIT } from "../../crates/feroxd/ui/explorer/model.js";
import { iconName } from "../../crates/feroxd/ui/icons.js";

test("an address leads to a share and a folder, and back", () => {
  assert.deepEqual(parseRoute("#/files"), { share: null, path: "" });
  assert.deepEqual(parseRoute("#/files/Docs"), { share: "Docs", path: "" });
  const hash = routeOf("Docs", "Factures 2025/été #1/100%");
  assert.equal(hash, "#/files/Docs/Factures%202025/%C3%A9t%C3%A9%20%231/100%25");
  assert.deepEqual(parseRoute(hash), { share: "Docs", path: "Factures 2025/été #1/100%" });
  assert.deepEqual(parseRoute("#/files/Docs/../etc"), { share: null, path: "" }, "no way up out of a share");
  assert.deepEqual(parseRoute("#/files/Docs/%E0%A4"), { share: null, path: "" }, "broken encoding");
  assert.equal(parseRoute("#/disks"), null);
});

test("folders come first, numbers are in their order", () => {
  const e = (name, kind = "file", size = 0, modified = 0) => ({ name, kind, size, modified });
  const list = [e("file 10"), e("b", "dir"), e("file 2"), e("A", "dir")];
  assert.deepEqual(sortEntries(list, "name", false).map((x) => x.name), ["A", "b", "file 2", "file 10"]);
  assert.deepEqual(sortEntries(list, "name", true).map((x) => x.name), ["b", "A", "file 10", "file 2"]);
  assert.deepEqual(sortEntries([e("a", "file", 5), e("b", "file", 1)], "size", false).map((x) => x.name), ["b", "a"]);
});

test("the rectangle covers the rows between two heights", () => {
  assert.deepEqual(rowsBetween(10, 75, 30, 100), [0, 2]);
  assert.deepEqual(rowsBetween(75, 10, 30, 100), [0, 2], "drawn upwards");
  assert.deepEqual(rowsBetween(0, 10000, 30, 5), [0, 4], "stops at the last row");
  assert.equal(rowsBetween(200, 300, 30, 5), null, "below the rows");
  assert.deepEqual(rowsBetween(30, 60, 30, 10), [1, 1], "a border touched is not a row covered");
  const names = ["a", "b", "c", "d"];
  assert.deepEqual([...selectionOf(new Set(["a"]), names, [1, 2], false)], ["b", "c"]);
  assert.deepEqual([...selectionOf(new Set(["a", "b"]), names, [1, 2], true)].sort(), ["a", "c"], "Ctrl switches");
});

test("the rectangle only takes what it touches", () => {
  const rect = (left, top, right, bottom) => ({ left, top, right, bottom });
  assert.deepEqual(rowsInRect(rect(400, 10, 500, 75), 30, 100, 390), [], "beside the columns: no row");
  assert.deepEqual(rowsInRect(rect(380, 10, 500, 75), 30, 100, 390), [0, 1, 2], "reaching the columns");
  // tiles of 100x100, 3 per row, a margin of 3 and 2
  assert.deepEqual(tilesInRect(rect(10, 10, 50, 50), 100, 100, 3, 9, 3, 2), [0]);
  assert.deepEqual(tilesInRect(rect(98, 10, 102, 50), 100, 100, 3, 9, 3, 2), [], "in the gap between two tiles");
  assert.deepEqual(tilesInRect(rect(90, 90, 110, 110), 100, 100, 3, 9, 3, 2), [0, 1, 3, 4]);
  assert.deepEqual(tilesInRect(rect(10, 250, 290, 299), 100, 100, 3, 7, 3, 2), [6], "past the last tile: nothing");
});

test("clicks select as in Windows", () => {
  const names = ["a", "b", "c", "d", "e"];
  let s = clickSelection(new Set(), names, 1, null);
  assert.deepEqual([...s.selection], ["b"]);
  s = clickSelection(s.selection, names, 3, s.anchor, { shift: true });
  assert.deepEqual([...s.selection], ["b", "c", "d"]);
  s = clickSelection(s.selection, names, 2, s.anchor, { ctrl: true });
  assert.deepEqual([...s.selection].sort(), ["b", "d"]);
  assert.equal(typeAhead(["alpha", "beta", "bravo"], "b", 2), 2);
  assert.equal(typeAhead(["alpha", "beta", "bravo"], "br", 0), 2);
  assert.equal(typeAhead(["alpha"], "z", 0), -1);
});

test("a new name does not take an existing one", () => {
  assert.equal(freeName("Nouveau dossier", new Set()), "Nouveau dossier");
  assert.equal(freeName("Nouveau dossier", new Set(["Nouveau dossier", "Nouveau dossier (2)"])), "Nouveau dossier (3)");
  assert.equal(freeName("note.txt", new Set(["note.txt"])), "note (2).txt");
});

test("stored settings are made safe", () => {
  const p = normalizePrefs({ columns: [{ id: "size", width: 5 }, { id: "nonsense" }, { id: "size", width: 300 }], sort: "evil", view: "x" });
  assert.deepEqual(p.columns.map((c) => c.id), ["name", "size"], "the name first, unknown and repeated columns dropped");
  assert.equal(p.columns[1].width, 50, "not narrower than its smallest");
  assert.equal(p.sort, "name");
  assert.equal(p.view, "details");
  assert.equal(normalizePrefs(null).columns.length, 4);
});

test("icons by name, by the longest extension, folders by name", () => {
  const table = { file: "file", folder: "folder", folderOpen: "folder-open", names: { "readme.md": "readme" }, extensions: { gz: "zip", "tar.gz": "tar", pdf: "pdf" }, folders: { photos: "folder-images" }, foldersOpen: {} };
  assert.equal(iconName(table, "README.md", "file"), "readme");
  assert.equal(iconName(table, "site.tar.gz", "file"), "tar");
  assert.equal(iconName(table, "a.gz", "file"), "zip");
  assert.equal(iconName(table, "doc.PDF", "file"), "pdf");
  assert.equal(iconName(table, "noext", "file"), "file");
  assert.equal(iconName(table, ".bashrc", "file"), "file", "a dot at the start is not an extension");
  assert.equal(iconName(table, "Photos", "dir"), "folder-images");
  assert.equal(iconName(table, "Autre", "dir", true), "folder-open");
});

test("a typed address leads to a share and a folder, in every usual form", () => {
  const at = (share, path) => ({ share, path });
  assert.deepEqual(parseTypedPath("/Docs/Factures/2025"), at("Docs", "Factures/2025"));
  assert.deepEqual(parseTypedPath("Docs/Factures/"), at("Docs", "Factures"));
  assert.deepEqual(parseTypedPath("\\\\nas\\Docs\\Factures"), at("Docs", "Factures"));
  assert.deepEqual(parseTypedPath("smb://nas.local/Docs/a b"), at("Docs", "a b"));
  assert.deepEqual(parseTypedPath("https://code-8090.example/#/files/Docs/x%20y"), at("Docs", "x y"));
  assert.deepEqual(parseTypedPath("/"), at(null, ""));
  assert.deepEqual(parseTypedPath(""), at(null, ""));
  assert.equal(parseTypedPath("/Docs/../etc"), null);
  assert.equal(displayPath(null), "/");
  assert.equal(displayPath("Docs", "a/b"), "/Docs/a/b");
  assert.equal(displayPath("Docs"), "/Docs");
});

test("archives are named as Windows names them", () => {
  assert.equal(archiveStem("photos.tar.gz"), "photos");
  assert.equal(archiveStem("notes.txt"), "");
  assert.equal(archiveBase({ name: "Vacances 2025", kind: "dir" }), "Vacances 2025");
  assert.equal(archiveBase({ name: "rapport.pdf", kind: "file" }), "rapport");
  assert.equal(archiveBase({ name: "README", kind: "file" }), "README");
  assert.equal(archiveBase({ name: "old.tar.gz", kind: "file" }), "old");
});

test("a folder keeps a view and an order of its own, the oldest forgotten past the limit", () => {
  assert.equal(placeOf("Docs"), "Docs");
  assert.equal(placeOf("Docs", "Factures/2025"), "Docs/Factures/2025");
  let folders = withFolder([], "Docs", { view: "list" });
  folders = withFolder(folders, "Photos", { sort: "modified", desc: true });
  folders = withFolder(folders, "Docs", { sort: "size" });
  assert.deepEqual(folders.map((f) => f.place), ["Photos", "Docs"], "the one changed last goes to the end");
  assert.deepEqual(folderOwn({ folders }, "Docs"), { view: "list", sort: "size" });
  assert.deepEqual(folderOwn({ folders }, "Ailleurs"), {});
  folders = withFolder(folders, "Docs", { view: null, sort: null });
  assert.deepEqual(folders.map((f) => f.place), ["Photos"], "nothing of its own left: forgotten");
  for (let i = 0; i < FOLDER_LIMIT + 5; i += 1) folders = withFolder(folders, `D/${i}`, { view: "list" });
  assert.equal(folders.length, FOLDER_LIMIT);
  assert.equal(folders[0].place, "D/5");
  const p = normalizePrefs({ folders: [{ place: "A", view: "huge" }, { place: "B", sort: "size" }, { place: "B", desc: true }, { view: "list" }] });
  assert.deepEqual(p.folders, [{ place: "B", desc: true }], "what is not known is dropped, the last copy wins");
  assert.equal(normalizePrefs({}).compact, true, "compact by default");
});

test("a folder of pictures is two thirds pictures, three at least", () => {
  const f = (name) => ({ name, kind: "file" });
  const isPicture = (e) => e.name.endsWith(".jpg");
  assert.equal(mostlyPictures([f("a.jpg"), f("b.jpg"), f("c.txt")], isPicture), false);
  assert.equal(mostlyPictures([f("a.jpg"), f("b.jpg"), f("c.jpg"), f("d.txt")], isPicture), true);
  assert.equal(mostlyPictures([f("a.jpg"), f("b.jpg"), f("c.jpg"), f("d.txt"), f("e.txt")], isPicture), false);
});

import { summarize } from "../../crates/feroxd/ui/explorer/groups.js";

test("a folder that is sent adds up its files: done, left, failed and bytes", () => {
  const job = (state, size, sent = 0) => ({ state, file: { size }, sent });
  assert.deepEqual(summarize([job("done", 10), job("sending", 20, 5), job("waiting", 30)]), { count: 3, done: 1, failed: 0, active: 2, bytes: 60, sent: 15, state: "sending" });
  assert.equal(summarize([job("done", 10), job("failed", 20, 5)]).state, "failed");
  assert.equal(summarize([job("done", 10), job("done", 20)]).state, "done");
  assert.equal(summarize([job("failed", 20, 99)]).sent, 20, "never more than the file");
});

import { countByUser, pick } from "../../crates/feroxd/ui/pages/operations-model.js";

test("what is under way is counted by account, and one account's can be picked", () => {
  const list = [
    { id: "task:1", user: "anna", cancellable: true },
    { id: "task:2", user: "anna", cancellable: false },
    { id: "upload:x", user: "paul", cancellable: true },
    { id: "task:3", user: "", cancellable: false },
  ];
  assert.deepEqual([...countByUser(list)], [["anna", 2], ["paul", 1], ["", 1]]);
  assert.equal(pick(list, null).shown.length, 4);
  assert.deepEqual(pick(list, "anna").stoppable, 1);
  assert.equal(pick(list, "nobody").shown.length, 0);
});
