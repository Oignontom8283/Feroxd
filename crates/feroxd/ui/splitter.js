// Splitters: a thin handle between two parts of the window that is dragged with the mouse (or a finger, or the arrow
// keys) to change the size of one of them. The size is a CSS variable on the frame, so the layout does the rest, and
// it is remembered by this browser. A double click (or Home) gives back the usual size.

import { h } from "./dom.js";

const PREFIX = "feroxd.size.";

function read(name) {
  try {
    const value = Number(localStorage.getItem(PREFIX + name));
    return Number.isFinite(value) && value > 0 ? value : null;
  } catch {
    return null;
  }
}

function write(name, value) {
  try {
    localStorage.setItem(PREFIX + name, String(value));
  } catch {
    // private window or blocked storage: the size only lasts until the page is closed
  }
}

/**
 * A handle to put inside the element it sits on the edge of.
 *
 * - `axis`: `"x"` changes a width (a vertical handle), `"y"` a height (a horizontal handle).
 * - `frame`: the element that carries the CSS variable `cssVar` (in pixels).
 * - `from`: `"start"` when the part grows as the pointer goes right or down (the navigation, measured from the left of
 *   `frame`), `"end"` when it grows as the pointer goes left or up (the log panel, measured from the bottom).
 * - `min`, `maxShare`, `keep`: the smallest size in pixels, the largest as a share of the frame (0 to 1), and the room
 *   that must always be left to the rest of the window (pixels).
 * - `collapse` (optional): `{ isCollapsed(), set(collapsed) }`. Dragging the handle past half of `min` folds the part
 *   away; dragging it back out unfolds it.
 */
export function splitter({ name, label, axis, frame, cssVar, from, min, maxShare, keep, fallback, collapse = null }) {
  // what the person chose, which is shown as far as the window allows (a small window shows less, then gives it back)
  let wanted = read(name) ?? fallback;
  let size = wanted;

  const room = () => (axis === "x" ? frame.clientWidth : frame.clientHeight);
  const limit = () => Math.max(min, Math.min(Math.floor(room() * maxShare), room() - keep));
  const handle = h("div", {
    class: `splitter splitter-${axis}`,
    role: "separator",
    "aria-orientation": axis === "x" ? "vertical" : "horizontal",
    "aria-label": label,
    tabindex: "0",
  });

  function apply(pixels, save) {
    wanted = Math.min(limit(), Math.max(min, Math.round(pixels)));
    show(save);
  }

  function show(save) {
    size = Math.min(limit(), wanted);
    frame.style.setProperty(cssVar, `${size}px`);
    handle.setAttribute("aria-valuemin", String(min));
    handle.setAttribute("aria-valuemax", String(limit()));
    handle.setAttribute("aria-valuenow", String(size));
    if (save) write(name, wanted);
  }

  function fromPointer(event) {
    const box = frame.getBoundingClientRect();
    if (axis === "x") return from === "start" ? event.clientX - box.left : box.right - event.clientX;
    return from === "start" ? event.clientY - box.top : box.bottom - event.clientY;
  }

  handle.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    event.preventDefault();
    handle.setPointerCapture(event.pointerId);
    handle.classList.add("dragging");
    document.body.classList.add(axis === "x" ? "resizing-x" : "resizing-y");
  });
  handle.addEventListener("pointermove", (event) => {
    if (!handle.hasPointerCapture(event.pointerId)) return;
    const pixels = fromPointer(event);
    if (collapse) {
      const folded = pixels < min / 2;
      if (folded !== collapse.isCollapsed()) collapse.set(folded);
      if (folded) return;
    }
    apply(pixels, false);
  });
  const done = (event) => {
    if (!handle.hasPointerCapture(event.pointerId)) return;
    handle.releasePointerCapture(event.pointerId);
    handle.classList.remove("dragging");
    document.body.classList.remove("resizing-x", "resizing-y");
    if (!(collapse && collapse.isCollapsed())) apply(wanted, true);
  };
  handle.addEventListener("pointerup", done);
  handle.addEventListener("pointercancel", done);
  handle.addEventListener("dblclick", () => apply(fallback, true));
  handle.addEventListener("keydown", (event) => {
    const step = event.shiftKey ? 64 : 16;
    // the arrow that pushes the handle away from the part makes the part bigger
    const bigger = axis === "x" ? (from === "start" ? "ArrowRight" : "ArrowLeft") : from === "start" ? "ArrowDown" : "ArrowUp";
    const smaller = axis === "x" ? (from === "start" ? "ArrowLeft" : "ArrowRight") : from === "start" ? "ArrowUp" : "ArrowDown";
    let next = null;
    if (event.key === bigger) next = size + step;
    else if (event.key === smaller) next = size - step;
    else if (event.key === "Home") next = fallback;
    if (next === null) return;
    event.preventDefault();
    apply(next, true);
  });
  window.addEventListener("resize", () => {
    if (frame.isConnected) show(false);
  });

  show(false);
  // a handle made before its frame is on the page measures nothing yet: measure again once it is shown
  requestAnimationFrame(() => {
    if (frame.isConnected) show(false);
  });
  return handle;
}
