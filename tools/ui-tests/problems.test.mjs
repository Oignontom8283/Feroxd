// What the home page reports as wrong.
import { test } from "node:test";
import assert from "node:assert/strict";
import { problems } from "../../crates/feroxd/ui/problems.js";

test("a degraded array and a volume nearly full are reported", () => {
  const summary = {
    raids: [{ name: "md0", degraded: 1 }, { name: "md1", degraded: 0 }, { name: "md2", degraded: null }],
    volumes: [
      { mount_point: "/", used_bytes: 89, available_bytes: 11 },
      { mount_point: "/data", used_bytes: 95, available_bytes: 5 },
      { mount_point: "/empty", used_bytes: 0, available_bytes: 0 },
    ],
  };
  assert.deepEqual(problems(summary), [
    { kind: "raid_degraded", name: "md0" },
    { kind: "volume_full", name: "/data", percent: 95 },
  ]);
  assert.deepEqual(problems({}), []);
});
