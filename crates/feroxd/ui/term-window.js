// Terminals in floating windows: the frame of the terminal (terminal.html) on a session of its own, which ends with the
// window.

import { h } from "./dom.js";
import { t } from "./i18n.js";
import { api } from "./api.js";
import { button, openFloating, toast } from "./components.js";

/** Opens a window on the session `open()` makes (it resolves to its number). */
export async function openTerminalWindow({ title, open, width = 820, height = 520 }) {
  let id = await open();
  let win = null;
  const frame = () => {
    const f = h("iframe", { class: "term-frame", src: `/terminal.html?session=${id}`, title, allow: "clipboard-read; clipboard-write" });
    f.addEventListener("feroxd:ended", () => {
      id = null;
      again.disabled = false;
    });
    // a click in the frame does not reach the window: it comes to the front all the same
    f.addEventListener("load", () => f.contentDocument?.addEventListener("mousedown", () => win.front()));
    return f;
  };
  const again = button(t("devices.ssh.again"), {
    iconName: "refresh",
    disabled: true,
    onClick: async () => {
      again.disabled = true;
      try {
        id = await open();
        win.body.replaceChildren(frame());
      } catch (e) {
        again.disabled = false;
        toast(e.message, "error");
      }
    },
  });
  // the page is closed with the window open: the session ends too
  const leave = () => id && fetch(`/api/terminal/${id}`, { method: "DELETE", credentials: "same-origin", keepalive: true });
  window.addEventListener("pagehide", leave);
  win = openFloating({
    title,
    body: frame(),
    tools: again,
    width,
    height,
    onClose: () => {
      window.removeEventListener("pagehide", leave);
      if (id) api.closeTerminal(id).catch(() => {});
      id = null;
    },
  });
  win.win.classList.add("term-win");
}

/** A new shell of the machine in a window. */
export async function openShellWindow() {
  try {
    await openTerminalWindow({ title: t("nav.terminal"), open: async () => (await api.openTerminal({ cols: 100, rows: 30 })).id });
  } catch (e) {
    toast(e.message, "error");
  }
}
