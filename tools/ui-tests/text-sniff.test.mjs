// The explorer decides how to open a file from its first bytes.
import { test } from "node:test";
import assert from "node:assert/strict";
import { sniff } from "../../crates/feroxd/ui/explorer/viewers.js";

const bytes = (...b) => Uint8Array.from(b);
const text = (s) => new TextEncoder().encode(s);

test("valid UTF-8 is text in UTF-8", () => {
  assert.deepEqual(sniff(text("Café crème\r\n")), { encoding: "utf-8", bom: false, binary: false });
});

test("bytes that are not UTF-8 but have no controls are Latin-1 text", () => {
  assert.deepEqual(sniff(bytes(0x43, 0x61, 0x66, 0xe9, 0x0a)), { encoding: "latin1", bom: false, binary: false });
});

test("byte order marks give the encoding and are remembered", () => {
  assert.deepEqual(sniff(bytes(0xef, 0xbb, 0xbf, 0x61)), { encoding: "utf-8", bom: true, binary: false });
  assert.deepEqual(sniff(bytes(0xff, 0xfe, 0x61, 0x00)), { encoding: "utf-16le", bom: true, binary: false });
});

test("a NUL byte or many control characters is not text", () => {
  assert.equal(sniff(bytes(0x61, 0x00, 0x62)).binary, true);
  assert.equal(sniff(Uint8Array.from({ length: 100 }, (_, i) => (i % 3 ? 0x61 : 0x01))).binary, true);
});

test("a UTF-8 character cut at the end of a long sample is not an error", () => {
  const big = text("é".repeat(40000));
  assert.equal(sniff(big).encoding, "utf-8");
});
