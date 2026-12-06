// Where the blocks of a download go while they arrive, then how the finished file reaches the person. A sink has
// `write(index, buffer)`, `has(index)`, `finish(name)` and `abort()`.
//
// The one here works in every browser: the blocks are kept (as Blobs, which a browser may keep on disk) and the file is
// handed over when the last one is there. It is limited by the memory of the browser, so it takes files up to
// `BLOB_LIMIT`; a bigger one is left to the download of the browser itself.
//
// This is the place for the methods that only Chromium has: a sink that writes each block into a file the person
// chose (the File System Access API, `showSaveFilePicker`) needs no memory and takes any size. Add it to `sinks`
// before the generic one, with an `available(size)` that checks `window.showSaveFilePicker`; `create(job)` may open the
// file picker (it is called from the click that began the download).

export const BLOB_LIMIT = 1024 * 1024 * 1024;

class BlobSink {
  constructor() {
    this.parts = [];
  }

  async write(index, buffer) {
    this.parts[index] = new Blob([buffer]);
  }

  has(index) {
    return Boolean(this.parts[index]);
  }

  async finish(name) {
    const url = URL.createObjectURL(new Blob(this.parts));
    const a = document.createElement("a");
    a.href = url;
    a.download = name;
    document.body.append(a);
    a.click();
    a.remove();
    // the browser reads the file after the click: the address is kept a little
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    this.parts = [];
  }

  abort() {
    this.parts = [];
  }
}

export const sinks = [{ id: "blob", available: (size) => size <= BLOB_LIMIT, create: () => new BlobSink() }];

/** The first sink that can take a file of this size, or null. */
export function pickSink(size) {
  return sinks.find((s) => s.available(size)) || null;
}
