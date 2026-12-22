// The panel: shows dlm's queue and sends what you click to dlm.
//
// File names and errors come from strangers' websites. They only ever go into
// `textContent`, which shows them as plain text, never into `innerHTML`.

import { HOST, NO_CONNECTION } from "./common.js";

// The speed is an average over this many seconds.
const SPEED_SECONDS = 5;

const $ = (id) => document.getElementById(id);

let items = [];
// By item ID: the row's elements, and `[time, bytes]` samples for the speed.
const rows = new Map();

const connection = chrome.runtime.connectNative(HOST);
connection.onMessage.addListener((reply) => {
  if (reply.type !== "list") return showError(reply.message);
  items = reply.items;
  render();
});
connection.onDisconnect.addListener(() => {
  void chrome.runtime.lastError;
  if ($("error").hidden) showError(NO_CONNECTION);
});
connection.postMessage({ type: "watch" });
tellBackground();

// dlm sends a list only after a change. The clock also moves the speed down
// when a download stalls.
setInterval(() => {
  sample();
  render();
}, 1000);

function sample() {
  for (const item of items) {
    const row = rows.get(item.id);
    if (!row) continue;
    if (item.status !== "Downloading") {
      row.samples = [];
      continue;
    }
    row.samples.push([performance.now() / 1000, item.bytes]);
    row.samples = row.samples.slice(-SPEED_SECONDS - 1);
  }
}

// Bytes per second; `null` if not known yet.
function speed({ samples }) {
  if (samples.length < 2) return null;
  const [startTime, startBytes] = samples[0];
  const [endTime, endBytes] = samples.at(-1);
  // Fewer bytes than before: the download started over.
  return Math.max(0, endBytes - startBytes) / (endTime - startTime);
}

// Changes rows in place instead of building them again, so a button keeps
// the keyboard focus while the numbers change.
function render() {
  const ids = new Set(items.map((item) => item.id));
  for (const [id, row] of rows) {
    if (!ids.has(id)) {
      row.element.remove();
      rows.delete(id);
    }
  }
  for (const item of items) {
    if (!rows.has(item.id)) rows.set(item.id, addRow(item.id));
    renderRow(rows.get(item.id), item);
  }
  $("empty").hidden = items.length > 0;
  const unfinished = items.filter((item) => item.status !== "Completed");
  $("toggle-all").disabled = unfinished.length === 0;
  $("toggle-all").textContent = allHeld() ? "Resume all" : "Pause all";
  $("clear").disabled = unfinished.length === items.length;
}

function allHeld() {
  const unfinished = items.filter((item) => item.status !== "Completed");
  return unfinished.length > 0 && unfinished.every((item) => item.held);
}

// Lists come in ID order, so putting each new row on top shows the newest first.
function addRow(id) {
  const element = $("row").content.firstElementChild.cloneNode(true);
  const find = (selector) => element.querySelector(selector);
  const row = {
    element,
    samples: [],
    name: find(".name"),
    main: find(".main"),
    remove: find(".remove"),
    progress: find("progress"),
    status: find(".status"),
  };
  row.main.addEventListener("click", () => {
    const item = items.find((item) => item.id === id);
    if (item) send({ type: mainAction(item).type, id });
  });
  row.remove.addEventListener("click", () => send({ type: "remove", id }));
  $("items").prepend(element);
  return row;
}

function mainAction(item) {
  if (item.status === "Completed") return { type: "show_folder", icon: "📂", label: "Show folder of" };
  if (item.held) return { type: "resume", icon: "↻", label: "Resume" };
  if (item.status === "Failed") return { type: "resume", icon: "↻", label: "Try again:" };
  return { type: "pause", icon: "⏸\uFE0E", label: "Pause" };
}

function renderRow(row, item) {
  const { icon, label } = mainAction(item);
  row.element.className = item.status.toLowerCase();
  row.name.textContent = item.name;
  row.name.title = item.name;
  row.main.textContent = icon;
  row.main.title = label.replace(/ of$|:$/, "");
  row.main.setAttribute("aria-label", `${label} ${item.name}`);
  row.remove.title = "Remove";
  row.remove.setAttribute("aria-label", `Remove ${item.name}`);
  row.remove.hidden = item.status === "Completed";
  row.progress.hidden = !item.size || item.status === "Completed";
  row.progress.value = item.size ? item.bytes / item.size : 0;
  row.progress.setAttribute("aria-label", `Progress of ${item.name}`);
  row.status.textContent = statusText(row, item);
}

function statusText(row, item) {
  const done = item.size
    ? `${Math.floor((item.bytes / item.size) * 100)}% of ${bytes(item.size)}`
    : bytes(item.bytes);
  if (item.status === "Completed") return `done · ${bytes(item.size ?? item.bytes)}`;
  if (item.status === "Failed") return `failed: ${item.error}`;
  if (item.status !== "Downloading") return `${item.held ? "paused" : "waiting"} · ${done}`;
  if (item.held) return "pausing…";
  const perSecond = speed(row);
  if (perSecond === null) return done;
  const left = item.size && perSecond ? ` · ${duration((item.size - item.bytes) / perSecond)} left` : "";
  return `${done} · ${bytes(perSecond)}/s${left}`;
}

function bytes(count) {
  if (count < 1024) return `${Math.round(count)} B`;
  const units = ["KiB", "MiB", "GiB", "TiB"];
  let unit = -1;
  do {
    count /= 1024;
    unit += 1;
  } while (count >= 1024 && unit < units.length - 1);
  return `${count.toFixed(1)} ${units[unit]}`;
}

function duration(seconds) {
  const s = Math.ceil(seconds);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${s % 60}s`;
  return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
}

// Has the background script follow the queue again, for the badge and the
// notifications: it stops when nothing is active.
function tellBackground() {
  chrome.runtime.sendMessage("queue changed").catch(() => {});
}

// Sends one request on its own connection. The open one then brings the
// changed list.
async function send(message) {
  $("error").hidden = true;
  try {
    const reply = await chrome.runtime.sendNativeMessage(HOST, message);
    if (reply.type === "error") showError(reply.message);
    tellBackground();
  } catch {
    showError(NO_CONNECTION);
  }
}

function showError(text) {
  $("error").textContent = text;
  $("error").hidden = false;
}

$("toggle-all").addEventListener("click", () => send({ type: allHeld() ? "resume_all" : "pause_all" }));
$("clear").addEventListener("click", () => send({ type: "clear" }));
$("enabled").addEventListener("change", (event) => {
  chrome.storage.local.set({ enabled: event.target.checked });
});

async function showStored() {
  const { enabled = true, lastRefusal } = await chrome.storage.local.get(["enabled", "lastRefusal"]);
  $("enabled").checked = enabled;
  $("refusal").hidden = !lastRefusal;
  if (lastRefusal) {
    $("refusal").textContent = `Your browser downloaded ${lastRefusal.name}: ${lastRefusal.reason}`;
  }
}
chrome.storage.onChanged.addListener(showStored);
showStored();
