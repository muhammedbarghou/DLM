// Opens the page in a real browser, with `fake-backend.js` in place of Rust.
// No packages: Node starts the browser and talks to its debugging connection.

import { spawn } from "node:child_process";
import { accessSync, constants, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const UI = path.join(HERE, "../../ui");
const CSP = JSON.parse(readFileSync(path.join(HERE, "../../tauri.conf.json"))).app.security.csp;
// In the project, not in /tmp, which can be a small disk in memory.
const WORK = path.join(HERE, "../../../../target/page-tests");

const BROWSERS = [
  process.env.DLM_TEST_BROWSER,
  "/usr/bin/google-chrome",
  "/usr/bin/chromium",
  "/opt/brave.com/brave/brave",
  "/opt/brave.com/brave-origin-nightly/brave",
];
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2" };

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function isProgram(file) {
  try {
    accessSync(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}

/** Starts the page's server and the browser; close it with `close`. */
export async function startBrowser() {
  const program = BROWSERS.find((file) => file && isProgram(file));
  if (!program) throw new Error("no Chrome, Chromium or Brave found; set DLM_TEST_BROWSER");

  const server = http.createServer((request, response) => {
    const name = new URL(request.url, "http://x").pathname.slice(1) || "index.html";
    const file = name === "backend.js" ? path.join(HERE, "fake-backend.js") : path.join(UI, name);
    // Browsers ask for this by themselves; the real window has none.
    if (name === "favicon.ico") return response.writeHead(204).end();
    if (!existsSync(file)) return response.writeHead(404).end();
    // The same rules as in the real window.
    response.writeHead(200, { "content-type": TYPES[path.extname(file)] ?? "", "content-security-policy": CSP });
    response.end(readFileSync(file));
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const origin = `http://127.0.0.1:${server.address().port}`;

  mkdirSync(WORK, { recursive: true });
  const profile = mkdtempSync(path.join(WORK, "profile-"));
  const args = ["--headless=new", `--user-data-dir=${profile}`, "--remote-debugging-port=0", "--no-first-run", "about:blank"];
  const child = spawn(program, args, {
    stdio: "ignore",
    env: { ...process.env, XDG_CONFIG_HOME: profile, XDG_CACHE_HOME: profile },
  });
  const portFile = path.join(profile, "DevToolsActivePort");
  for (let i = 0; !existsSync(portFile) || !readFileSync(portFile, "utf8").includes("\n"); i += 1) {
    if (i > 600) throw new Error(`${program} did not start`);
    await sleep(50);
  }
  const [port, address] = readFileSync(portFile, "utf8").trim().split("\n");
  const socket = new WebSocket(`ws://127.0.0.1:${port}${address}`);
  await new Promise((resolve, reject) => {
    socket.onopen = resolve;
    socket.onerror = reject;
  });

  let lastId = 0;
  const waiting = new Map();
  const listeners = new Map();
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) waiting.get(message.id)(message);
    else listeners.get(message.sessionId)?.(message);
  };
  const send = (method, params = {}, sessionId) =>
    new Promise((resolve, reject) => {
      lastId += 1;
      waiting.set(lastId, ({ error, result }) => (error ? reject(new Error(`${method}: ${error.message}`)) : resolve(result)));
      socket.send(JSON.stringify({ id: lastId, method, params, sessionId }));
    });

  return {
    open: (options) => openPage(send, listeners, origin, options),
    async close() {
      const ended = new Promise((resolve) => child.once("exit", resolve));
      child.kill();
      server.closeAllConnections();
      server.close();
      await ended;
      rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
    },
  };
}

async function openPage(send, listeners, origin, { width = 1240, height = 760, dark = false, replies = {} } = {}) {
  const { targetId } = await send("Target.createTarget", { url: "about:blank" });
  const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
  const to = (method, params) => send(method, params, sessionId);
  const problems = [];
  listeners.set(sessionId, ({ method, params }) => {
    if (method === "Runtime.exceptionThrown") problems.push(params.exceptionDetails.exception?.description);
    if (method === "Log.entryAdded" && params.entry.level === "error") problems.push(params.entry.text);
    if (method === "Page.javascriptDialogOpening") problems.push(`dialog: ${params.message}`);
    if (method === "Network.requestWillBeSent" && !params.request.url.startsWith(origin)) problems.push(params.request.url);
  });
  for (const domain of ["Runtime", "Log", "Page", "Network"]) await to(`${domain}.enable`);
  // Several pages are open at once; each must behave as if it had the keyboard.
  await to("Emulation.setFocusEmulationEnabled", { enabled: true });
  await to("Emulation.setDeviceMetricsOverride", { width, height, deviceScaleFactor: 1, mobile: false });
  await to("Emulation.setEmulatedMedia", { features: [{ name: "prefers-color-scheme", value: dark ? "dark" : "light" }] });
  await to("Page.addScriptToEvaluateOnNewDocument", { source: `window.fakeReplies = ${JSON.stringify(replies)}` });
  await to("Page.navigate", { url: `${origin}/` });

  const page = {
    /** Errors, dialogs and requests to other places. */
    problems,
    /** Runs `code` in the page and returns its value. */
    async run(code) {
      const { result, exceptionDetails } = await to("Runtime.evaluate", { expression: code, awaitPromise: true, returnByValue: true });
      if (exceptionDetails) throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
      return result.value;
    },
    /** Waits until `code` is true in the page. */
    async until(code, ms = 10_000) {
      for (const end = Date.now() + ms; Date.now() < end; await sleep(25)) {
        if (await page.run(`Boolean(${code})`).catch(() => false)) return;
      }
      throw new Error(`never true: ${code}`);
    },
    send: (event, payload) => page.run(`window.fake.send(${JSON.stringify(event)}, ${JSON.stringify(payload)})`),
    async press(key) {
      const code = { Tab: 9, Enter: 13, Escape: 27 }[key] ?? 0;
      const text = key === "Enter" ? "\r" : undefined;
      await to("Input.dispatchKeyEvent", { type: "keyDown", key, code: key, windowsVirtualKeyCode: code, text });
      await to("Input.dispatchKeyEvent", { type: "keyUp", key, code: key, windowsVirtualKeyCode: code });
    },
    type: (text) => to("Input.insertText", { text }),
    async picture() {
      return Buffer.from((await to("Page.captureScreenshot", { format: "png" })).data, "base64");
    },
    close: () => send("Target.closeTarget", { targetId }),
  };
  await page.until("window.fake && document.readyState === 'complete'");
  return page;
}

/** Texts whose contrast with their background is below 4.5. */
export const LOW_CONTRAST = `(() => {
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  const mix = (colors) => {
    canvas.clearRect(0, 0, 1, 1);
    for (const color of colors) { canvas.fillStyle = color; canvas.fillRect(0, 0, 1, 1); }
    return [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
  };
  const light = (rgb) => rgb.map((v) => v / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4))
    .reduce((sum, v, i) => sum + v * [0.2126, 0.7152, 0.0722][i], 0);
  const low = [];
  for (const element of document.querySelectorAll("body *")) {
    const hasText = [...element.childNodes].some((n) => n.nodeType === 3 && n.textContent.trim());
    if (!hasText || !element.checkVisibility() || element.closest(":disabled")) continue;
    const backs = ["#fff"];
    for (let e = element; e; e = e.parentElement) backs.splice(1, 0, getComputedStyle(e).backgroundColor);
    const [a, b] = [light(mix(backs)), light(mix([...backs, getComputedStyle(element).color]))];
    const contrast = (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
    if (contrast < 4.5) low.push(element.textContent.trim().slice(0, 30) + " " + contrast.toFixed(2));
  }
  return low;
})()`;
