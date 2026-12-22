// Puts the page together. Moving the window and double-clicking its top are
// done by Tauri, for every element with `data-tauri-drag-region`.

import { appWindow, call, on } from "./backend.js";
import * as actions from "./actions.js";
import * as add from "./add.js";
import * as details from "./details.js";
import * as list from "./list.js";
import * as problem from "./problem.js";
import * as settings from "./settings.js";

const $ = (id) => document.getElementById(id);

$("minimize").addEventListener("click", () => appWindow.minimize());
$("maximize").addEventListener("click", () => appWindow.toggleMaximize());
$("close").addEventListener("click", () => appWindow.close());

// Rounded corners only while the window floats.
async function showShape() {
  document.body.classList.toggle("maximized", await appWindow.isMaximized());
}
window.addEventListener("resize", showShape);
showShape();

list.start(details.render);
details.start();
actions.start();
add.start();
settings.start();
list.firstThenEvents(() => call("queue"), (show) => on("queue", show), list.show);
list.firstThenEvents(() => call("problem"), (show) => on("problem", show), problem.show);
problem.start();
$("version").textContent = await call("version");
