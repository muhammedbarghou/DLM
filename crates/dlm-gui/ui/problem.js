// The bar at the top: says when nothing downloads, or not as it should.

import { call } from "./backend.js";

const $ = (id) => document.getElementById(id);

const OLD = "An older dlm is running: changed settings and today's total won't work.";

/** What the bar says about each `Problem` from `daemon.rs`, and its button. */
const BARS = {
  Stopped: () => ({
    text: failure ? `Downloads aren't running: ${failure}` : "Downloads aren't running.",
    button: "Start",
    busy: "Starting…",
    command: "start_queue",
  }),
  InTerminal: () => ({
    text: "Downloads run in a terminal. They stop when it is closed, and changed settings apply after that.",
  }),
  Unreadable: ({ text }) => ({ text }),
  NewerDaemon: () => ({ text: "dlm was updated. Close this window and open it again." }),
  OldDaemon: ({ fix }) => {
    if (fix.how === "Restart") {
      return { text: withFailure(OLD), button: "Restart", busy: "Restarting…", command: "restart_daemon" };
    }
    if (fix.how === "UseThisDlm") {
      return {
        text: withFailure(`${OLD} It is started from ${fix.instead_of}.`),
        button: "Use the new dlm",
        busy: "Restarting…",
        command: "use_this_dlm",
      };
    }
    if (fix.how === "EditService") {
      return {
        text: withFailure(`${OLD} If a restart doesn't help, its service starts another dlm; change it there: ${fix.file}`),
        button: "Restart",
        busy: "Restarting…",
        command: "restart_daemon",
      };
    }
    return { text: `${OLD} Stop it with: pkill -f "dlm daemon"` };
  },
};

let problem = null;
/** Why the last attempt to fix it failed. */
let failure = "";
let failedAt = 0;
/** What is being done right now. */
let busy = "";
/** Called when Rust says something else than "Stopped". */
let onNews = () => {};

const withFailure = (text) => (failure ? `${text} That didn't work: ${failure}` : text);

/** Shows `newProblem`; `null` if all is well. */
export function show(newProblem) {
  // Another problem than before: the old reason doesn't belong to it. Without
  // one before, the reason may just have come first.
  if (problem ? newProblem?.kind !== problem.kind : Date.now() - failedAt > 3000) failure = "";
  problem = newProblem;
  // "Stopped" may still be from before the start.
  if (newProblem?.kind !== "Stopped") onNews();
  render();
}

/** Waits until Rust says that it isn't stopped any more, but not longer than `ms`. */
const news = (ms) =>
  new Promise((resolve) => {
    onNews = resolve;
    setTimeout(resolve, ms);
  });

/** Runs `action`, and says `text` meanwhile. */
export async function fix(text, action) {
  busy = text;
  render();
  let reason = "";
  try {
    await action();
    // Rust looks only once a second whether all is well now.
    await news(1500);
  } catch (error) {
    reason = String(error);
    failedAt = Date.now();
  }
  busy = "";
  failure = reason;
  render();
}

/** Starts the daemon if nobody downloads the queue. */
export const ensureRunning = () => fix("Starting…", () => call("start_queue"));

export function start() {
  $("problem-button").addEventListener("click", () => {
    const { busy, command } = BARS[problem.kind](problem);
    fix(busy, () => call(command));
  });
  ensureRunning();
}

function render() {
  $("problem").hidden = !problem;
  if (!problem) return;
  const { text, button } = BARS[problem.kind](problem);
  $("problem-text").textContent = busy || text;
  $("problem-button").textContent = button ?? "";
  $("problem-button").hidden = !button;
  $("problem-button").disabled = Boolean(busy);
}
