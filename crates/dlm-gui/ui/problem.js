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
    return { text: `${OLD} Stop it, or log out and in again.` };
  },
};

let problem = null;
/** Why the last attempt to fix it failed. */
let failure = "";
/** What is being done right now. */
let busy = "";

const withFailure = (text) => (failure ? `${text} That didn't work: ${failure}` : text);

/** Shows `newProblem`; `null` if all is well. */
export function show(newProblem) {
  // Another problem than before: the old reason doesn't belong to it. At the
  // start there is none yet, and the reason may come first.
  if (problem && newProblem?.kind !== problem.kind) failure = "";
  problem = newProblem;
  render();
}

/** Runs `action`, and says `text` meanwhile. */
export async function fix(text, action) {
  busy = text;
  render();
  let reason = "";
  try {
    await action();
  } catch (error) {
    reason = String(error);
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
