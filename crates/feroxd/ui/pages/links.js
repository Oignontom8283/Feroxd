// Links to share: an address that gives a file or a folder to whoever has it, with no account and no password. The page
// lists the links of the account (all of them for who manages links) with what went through each, and the same window
// makes one from the explorer.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { field, checkbox, openDialog, toast, button, grid, pageBar } from "../components.js";
import { can } from "../perm.js";

let selectedToken = null;
let showAll = false;

export async function load() {
  const [links, shares] = await Promise.all([api.shareLinks(showAll && can("links.manage")), api.myShares().catch(() => [])]);
  return { links, shares };
}

const DURATIONS = [
  ["0", "links.never"],
  [String(3600), "links.1h"],
  [String(86400), "links.1d"],
  [String(7 * 86400), "links.7d"],
  [String(30 * 86400), "links.30d"],
];

export function addressOf(link) {
  return `${location.origin}/s/${link.token}`;
}

async function copy(text) {
  try {
    await navigator.clipboard.writeText(text);
    toast(t("links.copied"));
  } catch {
    toast(text);
  }
}

function showAddress(link) {
  const box = h("input", { type: "text", readonly: "readonly", value: addressOf(link), id: "lk-url" });
  box.addEventListener("focus", () => box.select());
  openDialog({
    title: t("links.ready"),
    body: h("div", {}, h("p", {}, t("links.anyone")), field("lk-url", t("links.address"), box)),
    actions: [{ label: t("links.copy"), kind: "primary", run: async () => copy(addressOf(link)) }],
  });
}

/** The window that makes a link (`link` null: for `share` and `path`) or changes one. `kind` is `file` or `dir`. */
export function openLinkDialog({ share = "", path = "", kind = "dir", link = null, shares = [], done = () => {} }) {
  const editing = Boolean(link);
  const shareBox = shares.length
    ? h("select", { id: "lk-share", disabled: editing || Boolean(share) }, shares.map((s) => h("option", { value: s.name, selected: s.name === (link ? link.share : share) }, s.name)))
    : h("input", { id: "lk-share", type: "text", value: link ? link.share : share, disabled: true });
  const pathBox = h("input", { id: "lk-path", type: "text", value: link ? link.path : path, disabled: editing || kind === "file" || Boolean(path), autocomplete: "off" });
  const label = h("input", { id: "lk-label", type: "text", value: link ? link.label : "", maxlength: "80", autocomplete: "off" });
  const mode = h("select", { id: "lk-mode", disabled: editing || kind === "file" }, ["read", "upload", "both"].map((m) => h("option", { value: m, selected: link ? link.mode === m : m === "read" }, t(`links.mode.${m}`))));
  const expires = h("select", { id: "lk-expires" }, [
    ...(editing && link.expires ? [h("option", { value: "keep", selected: true }, t("links.keep_date", { date: new Date(link.expires * 1000).toLocaleString(undefined, { hour12: false }) }))] : []),
    ...DURATIONS.map(([v, k]) => h("option", { value: v, selected: !editing && v === String(7 * 86400) }, t(k))),
  ]);
  const max = h("input", { id: "lk-max", type: "number", min: "0", value: String(link ? link.max_downloads : 0) });
  const per = h("input", { id: "lk-per", type: "number", min: "0", value: String(link ? link.per_address : 0) });
  const view = h("select", { id: "lk-view", disabled: editing || kind === "file" }, ["simple", "explorer"].map((v) => h("option", { value: v, selected: link ? link.view === v : v === "simple" }, t(`links.view.${v}`))));
  const enabled = checkbox("lk-on", t("links.enabled"), link ? link.enabled : true);
  openDialog({
    title: editing ? t("links.edit") : t("links.new"),
    body: h(
      "div",
      {},
      field("lk-share", t("links.share"), shareBox),
      kind === "file" ? null : field("lk-path", t("links.path"), pathBox),
      field("lk-label", t("links.label"), label),
      field("lk-mode", t("links.mode"), mode),
      kind === "file" ? null : field("lk-view", t("links.view"), view),
      field("lk-expires", t("links.expires"), expires),
      field("lk-max", t("links.max"), max, t("links.zero")),
      field("lk-per", t("links.per"), per, t("links.zero")),
      editing ? enabled.row : null,
    ),
    actions: [
      {
        label: editing ? t("shares.save") : t("links.make"),
        kind: "primary",
        run: async () => {
          const choice = expires.value;
          const end = choice === "keep" ? link.expires : choice === "0" ? 0 : Math.floor(Date.now() / 1000) + Number(choice);
          const limits = { label: label.value.trim(), expires: end, max_downloads: Number(max.value) || 0, per_address: Number(per.value) || 0 };
          if (editing) {
            await api.changeShareLink(link.token, { ...limits, enabled: enabled.input.checked });
            done();
            return;
          }
          const made = await api.createShareLink({ share: shareBox.value, path: kind === "file" ? path : pathBox.value.trim(), mode: kind === "file" ? "read" : mode.value, view: kind === "file" || mode.value === "upload" ? "simple" : view.value, ...limits });
          done();
          showAddress(made);
        },
      },
    ],
  });
}

function removeDialog(link, reload) {
  openDialog({
    title: t("app.remove"),
    body: h("p", {}, t("links.remove_text")),
    actions: [{ label: t("app.remove"), kind: "danger", run: async () => {
      await api.removeShareLink(link.token);
      selectedToken = null;
      reload();
    } }],
  });
}

export function render(data, { reload }) {
  const root = h("div", { class: "page" });
  const links = data.links;
  if (!links.some((l) => l.token === selectedToken)) selectedToken = null;
  const selected = links.find((l) => l.token === selectedToken) || null;
  const shares = data.shares;
  const target = (l) => `${l.share}${l.path ? `/${l.path}` : ""}`;
  const stateText = (l) => t(`links.state.${l.state}`);
  const bar = [
    button(t("app.add"), { iconName: "plus", onClick: () => openLinkDialog({ shares, done: reload }) }),
    button(t("links.copy"), { iconName: "copy", disabled: !selected, onClick: () => copy(addressOf(selected)) }),
    button(t("links.edit"), { iconName: "gear", disabled: !selected, onClick: () => openLinkDialog({ link: selected, done: reload }) }),
    button(t("app.remove"), { iconName: "trash", disabled: !selected, onClick: () => removeDialog(selected, reload) }),
    button(t("app.reload"), { iconName: "refresh", onClick: reload }),
  ];
  if (can("links.manage")) {
    const all = h("input", { type: "checkbox", id: "lk-all" });
    all.checked = showAll;
    all.addEventListener("change", () => {
      showAll = all.checked;
      reload();
    });
    bar.push(h("label", { class: "inline-check", for: "lk-all" }, all, t("links.all")));
  }
  root.append(
    pageBar(t("links.title"), ...bar),
    grid(
      [
        { title: t("links.label"), cell: (l) => h("span", { class: "strong" }, icon(l.mode === "upload" ? "upload" : "download"), l.label || target(l)) },
        { title: t("links.target"), cell: (l) => target(l) + (showAll ? ` (${l.owner})` : "") },
        { title: t("links.mode"), cell: (l) => t(`links.mode.${l.mode}`) },
        { title: t("links.downloads"), cell: (l) => `${l.stats.downloads}${l.max_downloads ? ` / ${l.max_downloads}` : ""} · ${l.stats.addresses} IP${l.stats.uploads ? ` · ↑ ${l.stats.uploads}` : ""}` },
        { title: t("links.expires"), cell: (l) => (l.expires ? new Date(l.expires * 1000).toLocaleString(undefined, { hour12: false }) : t("links.never")) },
        { title: t("links.status"), cell: (l) => h("span", { class: l.state === "active" ? "" : "bad" }, stateText(l)) },
      ],
      links,
      {
        empty: t("links.none"),
        label: t("links.title"),
        onSelect: (l) => {
          selectedToken = l.token;
          reload();
        },
        isSelected: (l) => l.token === selectedToken,
        menu: (l) => [
          { label: t("links.copy"), iconName: "copy", onClick: () => copy(addressOf(l)) },
          { label: t("links.edit"), iconName: "gear", onClick: () => openLinkDialog({ link: l, done: reload }) },
          { separator: true },
          { label: t("app.remove"), iconName: "trash", danger: true, onClick: () => removeDialog(l, reload) },
        ],
      },
    ),
  );
  return root;
}
