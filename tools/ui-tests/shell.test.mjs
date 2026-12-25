// A path typed into a terminal is one word, and nothing in it presses Enter.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { shellQuote } from "../../crates/feroxd/ui/shell.js";

const names = ["plain", "with space", "it's", "$(reboot) `id` ; rm", "back\\slash", "new\nline", "tab\there\r", "bell\x07 '\\", "-n", "été"];

test("a quoted path is read back by the shell as it was", () => {
  for (const name of names) {
    const quoted = shellQuote(`/srv/${name}`);
    assert.doesNotMatch(quoted, /[\x00-\x1f\x7f]/, JSON.stringify(name));
    const read = execFileSync("bash", ["-c", `printf %s ${quoted}`], { encoding: "utf8" });
    assert.equal(read, `/srv/${name}`);
  }
});
