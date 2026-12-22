// Stands in for `ui/backend.js` in the page tests: no window, no Rust. A test
// sets `window.fakeReplies` before the page loads, and looks at `calls`.

const handlers = new Map();
const calls = [];

export async function call(command, args = {}) {
  calls.push([command, args]);
  // As slow as the test wants Rust to be.
  if (window.fakeDelay) await new Promise((resolve) => setTimeout(resolve, window.fakeDelay));
  const reply = window.fakeReplies?.[command];
  if (reply?.error !== undefined) throw reply.error;
  return structuredClone(reply ?? null);
}

export async function on(event, handler) {
  handlers.set(event, handler);
}

export const chooseFolder = () => call("choose_folder");

export const appWindow = {
  minimize: () => calls.push(["minimize"]),
  toggleMaximize: () => calls.push(["toggleMaximize"]),
  close: () => calls.push(["close"]),
  isMaximized: async () => false,
};

window.fake = {
  calls,
  /** What Rust does with `emit`. */
  send: (event, payload) => handlers.get(event)(payload),
};
