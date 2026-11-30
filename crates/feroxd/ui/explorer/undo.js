// What Ctrl+Z undoes and Ctrl+Y does again, as in Windows: moves, copies, renames, new folders, what went to the
// recycle bin and what came back from it. Kept as long as the page is open, for every folder. Something that changed
// in the meantime (a file moved by someone else) makes the server refuse: the step is then dropped.

import { api } from "../api.js";
import { parentOf } from "./model.js";

const LIMIT = 50;
const done = [];
const undone = [];

const leaf = (p) => p.split("/").pop();

/** Things moved or copied back or again, folder by folder: [{from, to}] full paths, `from` in `fromShare`. */
async function paste(fromShare, toShare, pairs, cut) {
  const groups = new Map();
  for (const pair of pairs) {
    const dir = parentOf(pair.to);
    if (!groups.has(dir)) groups.set(dir, []);
    groups.get(dir).push(pair);
  }
  for (const [dir, list] of groups) {
    const names = {};
    for (const { from, to } of list) if (leaf(from) !== leaf(to)) names[from] = leaf(to);
    await api.pasteFiles(toShare, { from_share: fromShare, paths: list.map((x) => x.from), to: dir, cut, replace: [], names });
  }
}

/** Keeps a step that can be undone; a new one forgets what was undone before it. */
function record(step) {
  done.push(step);
  if (done.length > LIMIT) done.shift();
  undone.length = 0;
}

/** The name of the step Ctrl+Z would undo (a key of the texts), or null. */
export const nextUndo = () => done.at(-1)?.what ?? null;
/** The name of the step Ctrl+Y would do again, or null. */
export const nextRedo = () => undone.at(-1)?.what ?? null;

/** Undoes the last step. Resolves to whether there was one; throws (and forgets the step) when it cannot be done. */
export async function undo() {
  const step = done.pop();
  if (!step) return false;
  await step.undo();
  undone.push(step);
  return true;
}

/** Does again the last step undone. */
export async function redo() {
  const step = undone.pop();
  if (!step) return false;
  await step.redo();
  done.push(step);
  return true;
}

/** Things moved (`cut`) or copied: [{from, to}] full paths, from `fromShare` into `toShare`. */
export function moved(fromShare, toShare, pairs, cut) {
  const back = pairs.map(({ from, to }) => ({ from: to, to: from }));
  if (cut) {
    record({ what: "files.op.move", undo: () => paste(toShare, fromShare, back, true), redo: () => paste(fromShare, toShare, pairs, true) });
  } else {
    record({
      what: "files.op.copy",
      undo: () => api.deleteFiles(toShare, pairs.map((x) => x.to)),
      redo: () => paste(fromShare, toShare, pairs, false),
    });
  }
}

/** A thing renamed: full paths. */
export function renamed(share, from, to) {
  record({ what: "files.op.rename", undo: () => api.renameFile(share, to, from), redo: () => api.renameFile(share, from, to) });
}

/** A new folder: undone only while it is empty (as Windows, which asks; here nothing in it is ever lost). */
export function madeFolder(share, path, notEmpty) {
  record({
    what: "files.op.new_folder",
    undo: async () => {
      if ((await api.files(share, path)).entries.length) throw new Error(notEmpty);
      await api.deleteFiles(share, [path], true);
    },
    redo: () => api.makeDir(share, path),
  });
}

/** Things put in the recycle bin: their paths before, and where they went in the bin. */
export function binned(share, inBin) {
  const step = {
    what: "files.op.delete",
    places: inBin,
    undo: async () => {
      step.back = (await api.restoreFiles(share, step.places)).places;
    },
    redo: async () => {
      step.places = (await api.deleteFiles(share, step.back)).in_bin;
    },
  };
  record(step);
}

/** Things taken back out of the recycle bin: where they went. */
export function restored(share, places) {
  const step = {
    what: "files.op.restore",
    places,
    undo: async () => {
      step.inBin = (await api.deleteFiles(share, step.places)).in_bin;
    },
    redo: async () => {
      step.places = (await api.restoreFiles(share, step.inBin)).places;
    },
  };
  record(step);
}
