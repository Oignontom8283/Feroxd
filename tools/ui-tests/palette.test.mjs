// What Ctrl+K finds.
import { test } from "node:test";
import assert from "node:assert/strict";
import { matching } from "../../crates/feroxd/ui/palette.js";

test("every word typed is in the label, whatever the case and the accents", () => {
  const entries = [{ label: "Paramètres" }, { label: "Tâches planifiées" }, { label: "Photos – Ouvrir dans une fenêtre" }];
  const found = (typed) => matching(entries, typed).map((e) => e.label);
  assert.deepEqual(found("parametres"), ["Paramètres"]);
  assert.deepEqual(found("FENETRE photo"), ["Photos – Ouvrir dans une fenêtre"]);
  assert.deepEqual(found(""), entries.map((e) => e.label));
  assert.deepEqual(found("nothing"), []);
});
