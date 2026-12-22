// What the buttons for downloads do.

import { call } from "./backend.js";
import { bytes } from "./format.js";
import * as list from "./list.js";
import * as problem from "./problem.js";

const $ = (id) => document.getElementById(id);

let hideMessage;

/** Shows `text` at the bottom for a while. */
export function say(text) {
  $("message").textContent = text;
  $("message").hidden = false;
  clearTimeout(hideMessage);
  hideMessage = setTimeout(() => ($("message").hidden = true), 6000);
}

/** Runs `command`; says why if it fails. Returns whether it worked. */
async function run(command, args) {
  try {
    await call(command, args);
    return true;
  } catch (error) {
    say(String(error));
    return false;
  }
}

/** Runs `command`, then makes sure that something downloads. */
async function runAndStart(command, args) {
  if (await run(command, args)) await problem.ensureRunning();
}

/** What the first button of a download with this status does. */
const COMMANDS = { Completed: "show_folder", Failed: "resume", Paused: "resume", Pausing: "resume" };

export function mainAction({ id, shown }) {
  const command = COMMANDS[shown] ?? "pause";
  return command === "resume" ? runAndStart(command, { id }) : run(command, { id });
}

/** Removes `item`, after asking if that would delete something. */
export async function remove(item) {
  const isLost = item.shown !== "Completed" && item.bytes > 0;
  if (isLost && !(await confirmRemoval(item))) return;
  await run("remove", { id: item.id });
}

function confirmRemoval(item) {
  $("confirm-text").textContent = `Remove \u201c${item.name}\u201d and delete the ${bytes(item.bytes)} already downloaded?`;
  const dialog = $("confirm");
  dialog.showModal();
  // Not the "close" event: it comes late, perhaps during the next question.
  return new Promise((resolve) => {
    dialog.querySelector("form").onsubmit = ({ submitter }) => resolve(submitter.value === "remove");
    dialog.oncancel = () => resolve(false); // Escape
  });
}

export function start() {
  $("rows").addEventListener("click", ({ target }) => {
    const button = target.closest("button");
    const item = button && list.find(Number(button.closest("[data-id]").dataset.id));
    if (!item) return;
    if (button.classList.contains("main")) mainAction(item);
    if (button.classList.contains("remove")) remove(item);
  });
  $("toggle-all").addEventListener("click", () => (list.areAllPaused() ? runAndStart("resume_all", {}) : run("pause_all", {})));
  $("clear").addEventListener("click", () => run("clear", {}));
}
