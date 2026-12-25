// The certificates: the certificate authorities of the NAS (their certificate is what a computer installs to trust it)
// and the certificates services show (HTTPS of the interface, WebDAV, FTP), made here or imported, and which one HTTPS uses.

import { h, icon } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import { notice, field, openDialog, toast, button, grid, pageBar, panel, properties } from "../components.js";
import { can } from "../perm.js";

let selectedName = null;

export async function load() {
  return { view: await api.certs() };
}

const date = (s) => new Date(s * 1000).toLocaleDateString(document.documentElement.lang || undefined);

/** How long until it ends, and a mark when it is close. */
function endCell(c) {
  const days = Math.floor((c.not_after * 1000 - Date.now()) / 86400000);
  const cls = days < 0 ? "bad" : days < 30 ? "warn-text" : "";
  return h("span", { class: cls, title: date(c.not_after) }, days < 0 ? t("certs.ended") : t("certs.days_left", { n: days, date: date(c.not_after) }));
}

function authorityDialog(reload) {
  const name = h("input", { id: "c-name", type: "text", maxlength: "64", autocomplete: "off", value: "nas-ca" });
  const cn = h("input", { id: "c-cn", type: "text", maxlength: "120", autocomplete: "off", value: t("certs.default_cn") });
  const years = h("input", { id: "c-years", type: "number", min: "1", max: "30", value: "10" });
  openDialog({
    title: t("certs.new_authority"),
    body: h("form", { onsubmit: (e) => e.preventDefault() }, field("c-name", t("certs.name"), name), field("c-cn", t("certs.cn"), cn), field("c-years", t("certs.years"), years)),
    actions: [
      {
        label: t("certs.create"),
        kind: "primary",
        run: async () => {
          const made = await api.certAuthority({ name: name.value.trim(), common_name: cn.value.trim(), years: Number(years.value) });
          selectedName = made.name;
          toast(t("certs.made", { name: made.name }));
          reload();
        },
      },
    ],
  });
}

function certificateDialog(view, reload) {
  const authorities = view.certs.filter((c) => c.authority && c.has_key && c.made);
  const name = h("input", { id: "c-name", type: "text", maxlength: "64", autocomplete: "off", value: "nas" });
  const authority = h("select", { id: "c-authority" }, authorities.map((c) => h("option", { value: c.name }, `${c.name} (${c.subject})`)));
  // the names a browser may use to reach this NAS: its name, its name on the network, its address
  const host = location.hostname;
  const names = h("textarea", { id: "c-names", rows: "4", spellcheck: "false" });
  const short = host.replace(/\..*$/, "");
  names.value = [...new Set([host, `${short}.local`])].filter(Boolean).join("\n");
  const days = h("input", { id: "c-days", type: "number", min: "1", max: "825", value: "825" });
  openDialog({
    title: t("certs.new_certificate"),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      authorities.length ? null : notice("warn", t("certs.no_authority"), h("p", {}, t("certs.no_authority_text"))),
      field("c-name", t("certs.name"), name),
      field("c-authority", t("certs.authority"), authority),
      field("c-names", t("certs.names"), names, t("certs.names_help")),
      field("c-days", t("certs.days"), days),
    ),
    actions: [
      {
        label: t("certs.create"),
        kind: "primary",
        run: async () => {
          const made = await api.certCreate({ name: name.value.trim(), authority: authority.value, names: names.value.split(/[\n,]/).map((n) => n.trim()).filter(Boolean), days: Number(days.value) });
          selectedName = made.name;
          toast(t("certs.made", { name: made.name }));
          reload();
        },
      },
    ],
  });
}

function importDialog(reload) {
  const name = h("input", { id: "c-name", type: "text", maxlength: "64", autocomplete: "off" });
  const cert = h("textarea", { id: "c-cert", rows: "6", spellcheck: "false", placeholder: "-----BEGIN CERTIFICATE-----" });
  const key = h("textarea", { id: "c-key", rows: "5", spellcheck: "false", placeholder: "-----BEGIN PRIVATE KEY-----" });
  // a file chosen on the computer fills its field
  const picker = (target) => {
    const input = h("input", { type: "file", accept: ".pem,.crt,.cer,.key" });
    input.addEventListener("change", async () => {
      if (input.files[0]) target.value = await input.files[0].text();
    });
    const b = h("button", { type: "button", class: "btn" }, t("certs.from_file"));
    b.addEventListener("click", () => input.click());
    return b;
  };
  openDialog({
    title: t("certs.import"),
    body: h(
      "form",
      { onsubmit: (e) => e.preventDefault() },
      field("c-name", t("certs.name"), name),
      field("c-cert", t("certs.cert_pem"), h("div", {}, cert, picker(cert))),
      field("c-key", t("certs.key_pem"), h("div", {}, key, picker(key)), t("certs.key_help")),
    ),
    actions: [
      {
        label: t("certs.import"),
        kind: "primary",
        run: async () => {
          const made = await api.certImport({ name: name.value.trim(), cert: cert.value, key: key.value.trim() ? key.value : null });
          selectedName = made.name;
          toast(t("certs.made", { name: made.name }));
          reload();
        },
      },
    ],
  });
}

function removeDialog(c, reload) {
  openDialog({
    title: t("certs.remove_title", { name: c.name }),
    body: h("p", {}, t(c.authority ? "certs.remove_authority_text" : "certs.remove_text")),
    actions: [
      {
        label: t("app.remove"),
        kind: "danger",
        run: async () => {
          await api.certRemove(c.name);
          selectedName = null;
          reload();
        },
      },
    ],
  });
}

async function useCert(name, reload) {
  try {
    const answer = await api.certUse(name);
    if (answer && answer.warning) toast(answer.warning, "error");
    else toast(t("settings.saved"));
  } catch (e) {
    toast(e.message, "error");
  }
  reload();
}

function download(c) {
  const a = h("a", { href: `/api/certs/${encodeURIComponent(c.name)}/download`, download: `${c.name}.crt` });
  document.body.append(a);
  a.click();
  a.remove();
}

function details(c, inUse) {
  return properties([
    [t("certs.subject"), c.subject],
    [t("certs.issuer"), c.issuer],
    [t("certs.names"), c.names.join(", ") || "—"],
    [t("certs.valid"), `${date(c.not_before)} → ${date(c.not_after)}`],
    [t("certs.fingerprint"), h("code", { class: "wrap" }, c.fingerprint)],
    [t("certs.origin"), c.made ? (c.made.authority ? t("certs.made_by", { name: c.made.authority }) : t("certs.made_here")) : t("certs.imported")],
    inUse ? [t("certs.use"), t("certs.https_uses")] : null,
  ].filter(Boolean));
}

export function render(data, { reload }) {
  const { view } = data;
  const manage = can("settings.manage");
  const root = h("div", { class: "page" });
  const certs = view.certs;
  if (!certs.some((c) => c.name === selectedName)) selectedName = null;
  const selected = certs.find((c) => c.name === selectedName) || null;
  const pick = (c) => {
    selectedName = c.name;
    reload();
  };
  const usable = (c) => c && !c.authority && c.has_key;
  const menu = (c) => [
    { label: t("certs.download"), iconName: "download", onClick: () => download(c) },
    { label: t("certs.use_for_https"), iconName: "lock", disabled: !(manage && usable(c)) || view.in_use === c.name, reason: c.authority ? t("certs.authority_not_served") : t("app.not_allowed"), onClick: () => useCert(c.name, reload) },
    { label: t("certs.renew"), iconName: "refresh", disabled: !(manage && c.made), reason: t("certs.not_made_here"), onClick: async () => {
        try {
          await api.certRenew(c.name);
          toast(t("certs.renewed", { name: c.name }));
        } catch (e) {
          toast(e.message, "error");
        }
        reload();
      } },
    { separator: true },
    { label: t("app.remove"), iconName: "trash", danger: true, disabled: !manage || view.in_use === c.name, reason: view.in_use === c.name ? t("certs.in_use") : t("app.not_allowed"), onClick: () => removeDialog(c, reload) },
  ];
  root.append(
    pageBar(
      t("certs.title"),
      button(t("certs.new_authority"), { iconName: "plus", disabled: !manage, onClick: () => authorityDialog(reload) }),
      button(t("certs.new_certificate"), { iconName: "plus", disabled: !manage, onClick: () => certificateDialog(view, reload) }),
      button(t("certs.import"), { iconName: "upload", disabled: !manage, onClick: () => importDialog(reload) }),
      button(t("certs.download"), { iconName: "download", disabled: !selected, onClick: () => selected && download(selected) }),
      button(t("app.reload"), { iconName: "refresh", onClick: reload }),
    ),
  );
  // HTTPS: what is served now, and with what
  const httpsText = view.https_running
    ? t("certs.https_on", { bind: view.https_bind, name: view.in_use || "cert/cert_key" })
    : view.in_use
      ? t("certs.https_restart", { name: view.in_use })
      : t("certs.https_off");
  root.append(
    panel(
      "HTTPS",
      h("p", {}, icon(view.https_running ? "lock" : "warn"), " ", httpsText),
      view.in_use && manage ? h("p", {}, button(t("certs.stop_https"), { iconName: "close", onClick: () => useCert(null, reload) })) : null,
    ),
  );
  const columns = [
    { title: t("certs.name"), cell: (c) => h("span", { class: "strong" }, icon(c.authority ? "check" : "lock"), c.name, view.in_use === c.name ? h("span", { class: "svc-tag on" }, "HTTPS") : null) },
    { title: t("certs.kind"), cell: (c) => (c.authority ? t("certs.kind_authority") : t("certs.kind_certificate")) },
    { title: t("certs.for"), cell: (c) => (c.authority ? c.subject : c.names.join(", ")) },
    { title: t("certs.until"), cell: endCell },
    { title: t("certs.origin"), cell: (c) => (c.made ? (c.made.authority ? t("certs.made_by", { name: c.made.authority }) : t("certs.made_here")) : t("certs.imported")) },
  ];
  root.append(
    grid(columns, certs, {
      onSelect: pick,
      isSelected: (c) => c.name === selectedName,
      empty: t("certs.none"),
      label: t("certs.title"),
      menu,
      emptyMenu: () => [
        { label: t("certs.new_authority"), iconName: "plus", disabled: !manage, onClick: () => authorityDialog(reload) },
        { label: t("certs.new_certificate"), iconName: "plus", disabled: !manage, onClick: () => certificateDialog(view, reload) },
        { label: t("certs.import"), iconName: "upload", disabled: !manage, onClick: () => importDialog(reload) },
      ],
    }),
  );
  if (selected) root.append(panel(selected.name, details(selected, view.in_use === selected.name)));
  return root;
}
