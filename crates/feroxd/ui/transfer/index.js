// The ways a file travels. Each one is `{id, available(job), run(job, changed)}`; the first that is available runs.
// A job is `{file | name, share, path, …}` and is changed as it goes (see upload.js and download.js for what is kept in
// it); `changed()` asks the window to draw it again. The methods that only some browsers have (Chromium: writing the
// file being downloaded straight into a file the person chose, sending a folder as it is) are added here, before the
// generic ones.

import { uploadBlocks } from "./upload.js";
import { downloadBlocks } from "./download.js";
import { pickSink } from "./sinks.js";

export const uploaders = [{ id: "blocks", available: () => true, run: uploadBlocks }];

export const downloaders = [{ id: "blocks", available: (job) => pickSink(job.file.size) !== null, run: downloadBlocks }];

export function pick(list, job) {
  return list.find((m) => m.available(job)) || null;
}
