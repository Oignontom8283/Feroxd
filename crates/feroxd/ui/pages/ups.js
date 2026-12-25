// UPS page: the state of the battery, and how the machine follows it.

import { h } from "../dom.js";
import { t } from "../i18n.js";
import { api } from "../api.js";
import * as fmt from "../format.js";
import { badge, button, checkbox, field, notice, openDialog, pageBar, panel, properties, toast } from "../components.js";
import { can } from "../perm.js";

export async function load() {
  return api.ups();
}

async function attempt(work, done) {
  try {
    await work();
    if (done) toast(done);
  } catch (e) {
    toast(e.message, "error");
  }
}

function stateBadges(words) {
  const kinds = { OL: "ok", OB: "warn", LB: "bad", RB: "bad" };
  return h("span", {}, words.map((w) => badge(kinds[w] || "", ["OL", "OB", "LB", "RB", "CHRG", "DISCHRG"].includes(w) ? t(`ups.word.${w}`) : w)));
}

function livePanel(live) {
  return panel(
    live.model || t("ups.title"),
    properties([
      [t("ups.state"), stateBadges(live.status)],
      live.charge === null ? null : [t("ups.charge"), `${fmt.number(live.charge, 0)} %`],
      live.runtime_seconds === null ? null : [t("ups.runtime"), fmt.duration(live.runtime_seconds)],
      live.load === null ? null : [t("ups.load"), `${fmt.number(live.load, 0)} %`],
      live.input_voltage === null ? null : [t("ups.voltage"), `${fmt.number(live.input_voltage, 0)} V`],
      live.test_result ? [t("ups.test_result"), live.test_result] : null,
    ]),
  );
}

function showClient(login) {
  openDialog({
    title: t("ups.client"),
    body: properties([[t("ups.client_user"), h("code", {}, login.user)], [t("ups.client_password"), h("code", { class: "app-key-secret" }, login.password)]]),
    actions: [],
  });
}

function settingsDialog(current, reload) {
  const s = current || { name: "ups", description: "", driver: "usbhid-ups", port: "auto", serial: "", shutdown: true, minutes: 0, low_charge: 0, network: false };
  const text = (id, value) => h("input", { id, type: "text", value, autocomplete: "off", spellcheck: "false" });
  const number = (id, value, max) => h("input", { id, type: "number", class: "num-input", min: "0", max: String(max), value: String(value) });
  const name = text("ups-name", s.name);
  const description = text("ups-description", s.description);
  const driver = text("ups-driver", s.driver);
  const port = text("ups-port", s.port);
  const serial = text("ups-serial", s.serial);
  const shutdown = checkbox("ups-shutdown", t("ups.shutdown"), s.shutdown);
  const minutes = number("ups-minutes", s.minutes, 1440);
  const low = number("ups-low", s.low_charge, 95);
  const network = checkbox("ups-network", t("ups.network"), s.network);
  const fresh = checkbox("ups-fresh", t("ups.new_password"), false);
  const found = h("div", {});
  const detect = button(t("ups.detect"), {
    iconName: "search",
    onClick: async () => {
      detect.disabled = true;
      try {
        const list = await api.detectUps();
        found.replaceChildren(
          ...(list.length
            ? list.map((u) => button([u.vendor, u.product].filter(Boolean).join(" ") || u.driver, {
                onClick: () => {
                  driver.value = u.driver;
                  port.value = u.port;
                  serial.value = u.serial;
                  description.value = [u.vendor, u.product].filter(Boolean).join(" ").slice(0, 80);
                },
              }))
            : [h("p", { class: "muted" }, t("ups.none_found"))]),
        );
      } catch (e) {
        toast(e.message, "error");
      }
      detect.disabled = false;
    },
  });
  openDialog({
    title: t("ups.configure"),
    body: h(
      "div",
      {},
      detect,
      found,
      field("ups-name", t("ups.name"), name),
      field("ups-description", t("ups.description"), description),
      field("ups-driver", t("ups.driver"), driver),
      field("ups-port", t("ups.port"), port),
      field("ups-serial", t("ups.serial"), serial),
      shutdown.row,
      field("ups-minutes", t("ups.minutes"), minutes),
      field("ups-low", t("ups.low_charge"), low),
      network.row,
      current && current.network ? fresh.row : null,
    ),
    actions: [
      {
        label: t("shares.save"),
        kind: "primary",
        run: async () => {
          const done = await api.saveUps(
            {
              name: name.value.trim(),
              description: description.value.trim(),
              driver: driver.value.trim(),
              port: port.value.trim(),
              serial: serial.value.trim(),
              shutdown: shutdown.input.checked,
              minutes: Number(minutes.value),
              low_charge: Number(low.value),
              network: network.input.checked,
            },
            fresh.input.checked,
          );
          reload();
          if (done.client) setTimeout(() => showClient(done.client), 0);
        },
      },
    ],
  });
}

export function render(data, { reload }) {
  const manage = can("ups.manage");
  const root = h("div", { class: "page" });
  root.append(
    pageBar(
      t("ups.title"),
      button(t("ups.configure"), { iconName: "gear", disabled: !manage || !data.installed, onClick: () => settingsDialog(data.settings, reload) }),
      button(t("ups.test"), { iconName: "refresh", disabled: !manage || !data.live, onClick: () => attempt(() => api.testUps(), t("ups.test_started")) }),
      button(t("ups.remove"), {
        iconName: "trash",
        kind: "danger",
        disabled: !manage || !data.settings,
        onClick: () =>
          openDialog({
            title: t("ups.remove"),
            body: h("p", {}, t("ups.remove_text")),
            actions: [{ label: t("ups.remove"), kind: "danger", run: async () => {
              await api.forgetUps();
              reload();
            } }],
          }),
      }),
    ),
  );
  if (!data.installed) root.append(notice("warn", t("ups.not_installed"), h("p", {}, h("a", { href: "#/settings" }, t("nav.settings")))));
  if (data.problem) root.append(notice("error", "", data.problem));
  if (data.live) root.append(livePanel(data.live));
  if (data.settings) {
    const s = data.settings;
    root.append(
      panel(
        t("ups.settings"),
        properties([
          [t("ups.name"), s.name],
          [t("ups.driver"), `${s.driver} (${s.port})`],
          [t("ups.shutdown"), s.shutdown ? (s.minutes ? t("ups.after", { n: s.minutes }) : t("ups.when_low")) : t("ups.never")],
          [t("ups.network"), s.network ? t("ups.yes") : t("ups.no")],
        ]),
      ),
    );
  }
  return root;
}
