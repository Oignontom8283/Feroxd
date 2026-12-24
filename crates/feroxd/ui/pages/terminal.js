// The terminal: a frame on its own page (terminal.html, where xterm.js runs), so that the styles that library sets do
// not weaken the policy of the interface.

import { h } from "../dom.js";

export function load() {
  return Promise.resolve({});
}

export function render() {
  return h("div", { class: "page terminal-page" }, h("iframe", { class: "term-frame", src: "/terminal.html", title: "Terminal", allow: "clipboard-read; clipboard-write" }));
}
