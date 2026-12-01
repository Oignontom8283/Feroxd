// Who may use a share, as tags in one field: click it and the accounts and groups appear; type to narrow the list;
// Enter or a click makes a tag. A name that starts with @ is a group, `*` is everybody. Each tag says what it may do
// (read, or read and write): a click on that part switches it; the cross takes the tag away. Nothing typed is
// turned into markup: names are text.

import { h, icon } from "./dom.js";
import { t } from "./i18n.js";

const EVERYONE = "*";

/** The names worth suggesting: the administrator, the users Feroxd manages, the groups, every account. */
function candidates(accounts) {
  const list = [{ key: EVERYONE, label: t("access.everyone"), kind: "everyone" }];
  const users = ((accounts && accounts.users) || []).map((u) => u.name);
  // the administrator is a user like the others: it has every permission, so it opens every share anyway, but it may be named
  if (accounts && !users.includes("admin")) users.unshift("admin");
  for (const name of users) list.push({ key: name, label: name, kind: "user" });
  for (const g of (accounts && accounts.groups) || []) list.push({ key: `@${g.name}`, label: `@${g.name}`, kind: "group" });
  return list;
}

function isValidKey(key) {
  return key === EVERYONE || /^@?[A-Za-z0-9._-]{1,32}$/.test(key);
}

/**
 * The field. `access`: `{who: "r"|"rw"}` as `shares.toml` has it. Returns `{node, value()}`; `value()` gives the same
 * form back.
 */
export function accessTags(accounts, access, { id = "access" } = {}) {
  const chosen = new Map(Object.entries(access || {}));
  const all = candidates(accounts);
  const tags = h("span", { class: "tags" });
  const input = h("input", {
    id,
    type: "text",
    class: "tag-input",
    autocomplete: "off",
    spellcheck: "false",
    role: "combobox",
    "aria-expanded": "false",
    "aria-autocomplete": "list",
    "aria-controls": `${id}-list`,
    placeholder: t("access.placeholder"),
  });
  const list = h("ul", { class: "tag-list", id: `${id}-list`, role: "listbox" });
  list.hidden = true;
  const box = h("div", { class: "tag-box" }, tags, input, list);
  let active = 0;

  const labelOf = (key) => (key === EVERYONE ? t("access.everyone") : key);

  function drawTags() {
    tags.replaceChildren(
      ...[...chosen.entries()].map(([key, right]) => {
        const kind = key === EVERYONE ? "everyone" : key.startsWith("@") ? "group" : "user";
        const rightButton = h(
          "button",
          { type: "button", class: `tag-right ${right}`, title: t("access.switch"), "aria-label": `${labelOf(key)}: ${t(`access.${right}`)}` },
          t(`access.${right}.short`),
        );
        rightButton.addEventListener("click", () => {
          chosen.set(key, chosen.get(key) === "rw" ? "r" : "rw");
          drawTags();
        });
        const remove = h("button", { type: "button", class: "tag-x", "aria-label": t("access.remove", { name: labelOf(key) }) }, icon("close"));
        remove.addEventListener("click", () => {
          chosen.delete(key);
          drawTags();
          input.focus();
        });
        return h("span", { class: `tag ${kind}` }, icon(kind === "group" ? "users" : kind === "everyone" ? "users" : "user"), h("span", { class: "tag-name" }, labelOf(key)), rightButton, remove);
      }),
    );
  }

  function matches() {
    const text = input.value.trim().toLowerCase();
    return all.filter((c) => !chosen.has(c.key) && (!text || c.key.toLowerCase().includes(text) || c.label.toLowerCase().includes(text)));
  }

  function drawList() {
    const found = matches();
    const typed = input.value.trim();
    // what is typed and is not known can still be added: an account of the machine, a group
    if (typed && !found.some((c) => c.key === typed) && !chosen.has(typed) && isValidKey(typed)) {
      found.push({ key: typed, label: typed, kind: typed.startsWith("@") ? "group" : "user", typed: true });
    }
    active = Math.min(active, Math.max(found.length - 1, 0));
    list.replaceChildren(
      ...found.map((c, i) => {
        const item = h(
          "li",
          { role: "option", class: i === active ? "active" : "", "aria-selected": String(i === active) },
          icon(c.kind === "user" ? "user" : "users"),
          h("span", {}, c.label),
          c.typed ? h("span", { class: "muted small" }, t("access.typed")) : null,
        );
        item.addEventListener("mousedown", (e) => {
          e.preventDefault();
          pick(c.key);
        });
        return item;
      }),
    );
    list.hidden = found.length === 0 || document.activeElement !== input;
    input.setAttribute("aria-expanded", String(!list.hidden));
    return found;
  }

  function pick(key) {
    if (!isValidKey(key)) return;
    // reading only is the safe default; one click on the tag gives writing
    chosen.set(key, "r");
    input.value = "";
    active = 0;
    drawTags();
    drawList();
    input.focus();
  }

  input.addEventListener("focus", drawList);
  input.addEventListener("input", () => {
    active = 0;
    drawList();
  });
  input.addEventListener("blur", () => {
    list.hidden = true;
    input.setAttribute("aria-expanded", "false");
  });
  input.addEventListener("keydown", (e) => {
    const found = matches();
    if (e.key === "ArrowDown") {
      e.preventDefault();
      active += 1;
      drawList();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      active = Math.max(active - 1, 0);
      drawList();
    } else if (e.key === "Enter" || e.key === ",") {
      e.preventDefault();
      const shown = drawList();
      const typed = input.value.trim();
      if (shown[active]) pick(shown[active].key);
      else if (typed) pick(typed);
      void found;
    } else if (e.key === "Backspace" && !input.value && chosen.size) {
      chosen.delete([...chosen.keys()].pop());
      drawTags();
    } else if (e.key === "Escape" && !list.hidden) {
      e.stopPropagation();
      list.hidden = true;
    }
  });
  box.addEventListener("mousedown", (e) => {
    if (e.target === box || e.target === tags) {
      e.preventDefault();
      input.focus();
    }
  });
  drawTags();
  return {
    node: box,
    value: () => Object.fromEntries(chosen),
  };
}
