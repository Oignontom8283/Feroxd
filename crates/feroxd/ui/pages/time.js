// Time and SNMP page: the clock of the machine and its servers, and the monitoring agent.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { badge, button, checkbox, field, notice, openDialog, pageBar, panel, properties, toast } from "../components.js";
import { can } from "../perm.js";

export async function load() {
  const [clock, snmp] = await Promise.all([can("time.view") ? api.clock() : null, can("snmp.manage") ? api.snmp() : null]);
  return { clock, snmp };
}

const lines = (text) => text.split(/[\s,]+/).filter(Boolean);
const yesNo = (v) => (v === null ? "–" : v ? t("ups.yes") : t("ups.no"));

function clockDialog(clock, reload) {
  const zone = h("select", { id: "tm-zone" }, clock.timezone ? h("option", { value: clock.timezone }, clock.timezone) : null);
  api.clockZones().then((zones) => {
    zone.replaceChildren(...zones.map((z) => h("option", { value: z }, z)));
    zone.value = clock.timezone || "";
  }, (e) => toast(e.message, "error"));
  const ntp = checkbox("tm-ntp", t("time.ntp"), Boolean(clock.ntp));
  const servers = h("textarea", { id: "tm-servers", rows: "3", spellcheck: "false" });
  const chosen = clock.servers_chosen ? clock.servers.join("\n") : "";
  servers.value = chosen;
  servers.placeholder = clock.servers.join("\n");
  const serve = h("input", { id: "tm-serve", type: "text", value: clock.serve.join(", "), placeholder: clock.local_networks.join(", "), autocomplete: "off", spellcheck: "false" });
  openDialog({
    title: t("time.change"),
    body: h(
      "div",
      {},
      field("tm-zone", t("time.zone"), zone),
      clock.keeper ? ntp.row : null,
      clock.keeper ? field("tm-servers", t("time.servers"), servers) : null,
      clock.keeper === "chrony" ? field("tm-serve", t("time.serve"), serve) : null,
    ),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          const change = {};
          if (zone.value && zone.value !== clock.timezone) change.timezone = zone.value;
          if (clock.keeper && ntp.input.checked !== Boolean(clock.ntp)) change.ntp = ntp.input.checked;
          if (clock.keeper && servers.value !== chosen) change.servers = lines(servers.value);
          if (clock.keeper === "chrony" && serve.value !== clock.serve.join(", ")) change.serve = lines(serve.value);
          await api.setClock(change);
          reload();
        },
      },
    ],
  });
}

function clockPanel(clock, reload) {
  return panel(
    t("time.title"),
    h("div", { class: "pad" }, properties([
      [t("time.now"), new Date(clock.now * 1000).toLocaleString(undefined, { hour12: false, timeZone: clock.timezone || undefined })],
      [t("time.zone"), clock.timezone || "–"],
      [t("time.ntp"), yesNo(clock.ntp)],
      [t("time.synchronized"), yesNo(clock.synchronized)],
      clock.offset_seconds === null ? null : [t("time.offset"), `${fmt.number(clock.offset_seconds * 1000, 1)} ms`],
      clock.servers.length ? [t("time.servers"), clock.servers.join(", ")] : null,
      clock.sources.length ? [t("time.sources"), clock.sources.map((s) => h("div", {}, h("code", {}, s.address), s.selected ? badge("ok", t("time.followed")) : null, s.reachable ? null : badge("warn", t("time.unreachable"))))] : null,
      clock.serve.length ? [t("time.serve"), clock.serve.join(", ")] : null,
    ])),
    h("div", { class: "toolbar" }, button(t("time.change"), { iconName: "gear", disabled: !can("time.manage"), onClick: () => clockDialog(clock, reload) })),
  );
}

/** The secrets just made: shown this once. */
function showSecrets(shown) {
  const rows = [];
  const secret = (v) => h("code", { class: "app-key-secret" }, v);
  if (shown.user) {
    const u = shown.user;
    rows.push([t("snmp.user"), secret(u.user)]);
    rows.push([t("snmp.auth", { protocol: u.auth_protocol }), secret(u.auth_passphrase)]);
    rows.push([t("snmp.privacy", { protocol: u.privacy_protocol }), secret(u.privacy_passphrase)]);
  }
  if (shown.community) rows.push([t("snmp.community"), secret(shown.community)]);
  if (rows.length) openDialog({ title: t("snmp.secrets"), body: properties(rows), actions: [] });
}

function snmpDialog(snmp, reload) {
  const s = snmp.settings;
  const text = (id, value, placeholder = "") => h("input", { id, type: "text", value, placeholder, autocomplete: "off", spellcheck: "false" });
  const name = text("sn-name", s.name);
  const location = text("sn-location", s.location);
  const contact = text("sn-contact", s.contact);
  const user = text("sn-user", snmp.users.length ? "" : "monitor");
  const v2c = checkbox("sn-v2c", t("snmp.v2c"), s.v2c);
  const networks = text("sn-networks", s.networks.join(", "), snmp.local_networks.join(", "));
  const fresh = checkbox("sn-fresh", t("snmp.new_community"), false);
  openDialog({
    title: t("snmp.title"),
    body: h(
      "div",
      {},
      field("sn-name", t("snmp.name"), name),
      field("sn-location", t("snmp.location"), location),
      field("sn-contact", t("snmp.contact"), contact),
      snmp.users.length ? null : field("sn-user", t("snmp.user"), user),
      v2c.row,
      field("sn-networks", t("snmp.networks"), networks),
      s.v2c ? fresh.row : null,
    ),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          const shown = await api.saveSnmp({
            settings: { name: name.value.trim(), location: location.value.trim(), contact: contact.value.trim(), v2c: v2c.input.checked, networks: lines(networks.value) },
            user: snmp.users.length ? null : user.value.trim() || null,
            new_community: fresh.input.checked,
          });
          reload();
          setTimeout(() => showSecrets(shown), 0);
        },
      },
    ],
  });
}

function userDialog(reload) {
  const name = h("input", { id: "sn-new", type: "text", autocomplete: "off", spellcheck: "false" });
  openDialog({
    title: t("snmp.add_user"),
    body: h("div", {}, field("sn-new", t("snmp.user"), name)),
    actions: [
      {
        label: t("app.add"),
        kind: "primary",
        run: async () => {
          const made = await api.addSnmpUser(name.value.trim());
          reload();
          setTimeout(() => showSecrets({ user: made }), 0);
        },
      },
    ],
  });
}

function snmpPanel(snmp, reload) {
  const remove = (user) =>
    button(t("snmp.remove"), {
      iconName: "trash",
      onClick: async () => {
        try {
          await api.removeSnmpUser(user);
          reload();
        } catch (e) {
          toast(e.message, "error");
        }
      },
    });
  return panel(
    t("snmp.title"),
    snmp.installed ? null : notice("warn", t("snmp.not_installed"), h("p", {}, h("a", { href: "#/settings" }, t("nav.settings")))),
    h("div", { class: "pad" }, properties([
      [t("snmp.state"), snmp.enabled ? (snmp.active ? t("snmp.on") : t("snmp.stopped")) : t("snmp.off")],
      snmp.users.length ? [t("snmp.users"), snmp.users.map((u) => h("div", { class: "toolbar" }, h("code", {}, u), remove(u)))] : null,
      snmp.settings.v2c ? [t("snmp.v2c"), snmp.settings.networks.join(", ")] : null,
    ])),
    h(
      "div",
      { class: "toolbar" },
      button(t("snmp.configure"), { iconName: "gear", disabled: !snmp.installed, onClick: () => snmpDialog(snmp, reload) }),
      button(t("snmp.add_user"), { iconName: "plus", disabled: !snmp.enabled, onClick: () => userDialog(reload) }),
      button(t("snmp.disable"), {
        iconName: "close",
        disabled: !snmp.enabled,
        onClick: async () => {
          try {
            await api.disableSnmp();
            reload();
          } catch (e) {
            toast(e.message, "error");
          }
        },
      }),
    ),
  );
}

export function render({ clock, snmp }, { reload }) {
  return h("div", { class: "page" }, pageBar(t("nav.time")), clock ? clockPanel(clock, reload) : null, snmp ? snmpPanel(snmp, reload) : null);
}
