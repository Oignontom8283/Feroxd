// The Files page: the explorer (explorer/explorer.js), moving through the address of the page (#/files/Share/Folder/…):
// the back and forward buttons of the browser and of the mouse move through it, a reload stays there.

import { loadPlace, explorerView } from "../explorer/explorer.js";
import { parseRoute, routeOf } from "../explorer/model.js";

function here() {
  return parseRoute(location.hash) || { share: null, path: "" };
}

export function load() {
  return loadPlace(here());
}

export function render(data, { reload }) {
  return explorerView(data, {
    go(share, path = "") {
      const target = routeOf(share, path);
      if (location.hash !== target) location.hash = target;
    },
    back: () => history.back(),
    forward: () => history.forward(),
    reload,
  });
}
