// Catches the browser's downloads and offers them to dlm. dlm decides whether
// it takes one; if not, or if anything goes wrong, the browser downloads it.

import { HOST, NO_CONNECTION, isActive } from "./common.js";

// dlm answers within 10 seconds. After 15 the browser stops waiting for us.
const ANSWER_TIMEOUT_MS = 13_000;

const NO_ANSWER = "dlm didn't answer in time.";

// The browser asks for the file name before it finishes a download, and waits
// until `suggest` is called. That is the time dlm gets to take it.
chrome.downloads.onDeterminingFilename.addListener((item, suggest) => {
  if (!canOffer(item)) return false;
  offer(item)
    .catch(() => false)
    .then((taken) => {
      if (!taken) suggest(); // the browser goes on, with its own file name
    });
  return true; // `suggest` is called later
});

function canOffer(item) {
  return (
    !item.incognito &&
    !item.byExtensionId &&
    item.danger === "safe" &&
    [item.url, item.finalUrl].every((url) => /^https?:/i.test(url))
  );
}

// Offers `item` to dlm. Returns whether dlm took it.
async function offer(item) {
  const { enabled = true } = await chrome.storage.local.get("enabled");
  if (!enabled) return false;

  const reply = await ask(await describe(item));
  if (reply.type !== "taken") {
    const reason = reply.reason ?? reply.message;
    await chrome.storage.local.set({ lastRefusal: { name: item.filename, reason } });
    return false;
  }
  await chrome.downloads.cancel(item.id);
  watch(reply.id);
  await chrome.downloads.erase({ id: item.id });
  await chrome.storage.local.remove("lastRefusal");
  return true;
}

// What dlm needs to know to download `item` the way the browser would.
async function describe(item) {
  const urls = [...new Set([item.url, item.finalUrl])];
  const candidates = urls.map(async (url) => {
    const cookies = await chrome.cookies.getAll({ url });
    return { url, cookies: cookies.map((c) => `${c.name}=${c.value}`) };
  });
  return {
    type: "download",
    candidates: await Promise.all(candidates),
    file_name: item.filename || null,
    size: item.totalBytes >= 0 ? item.totalBytes : null,
    mime: item.mime || null,
    referrer: item.referrer || null,
    user_agent: navigator.userAgent,
  };
}

// Starts dlm, sends `message` and returns its answer. Only the first of the
// three events below counts: a promise can be resolved only once.
function ask(message) {
  return new Promise((resolve) => {
    const port = chrome.runtime.connectNative(HOST);
    const timer = setTimeout(() => {
      port.disconnect(); // tells dlm to take the item back
      resolve({ type: "refused", reason: NO_ANSWER });
    }, ANSWER_TIMEOUT_MS);
    port.onMessage.addListener((reply) => {
      // Don't disconnect: after a refusal dlm still cleans up, then exits.
      clearTimeout(timer);
      resolve(reply);
    });
    port.onDisconnect.addListener(() => {
      void chrome.runtime.lastError; // read it, or the browser logs a warning
      clearTimeout(timer);
      resolve({ type: "refused", reason: NO_CONNECTION });
    });
    port.postMessage(message);
  });
}

// The badge and the notifications. While dlm downloads something, one
// connection stays open, and dlm sends the queue after each change.

let connection = null;
// The status of each item in the last list, by ID.
let seen = new Map();
let firstList = true;
// Items whose failure was reported: the daemon tries some again every minute.
const reportedFailures = new Set();

chrome.runtime.onStartup.addListener(() => watch());
chrome.runtime.onInstalled.addListener(() => watch());
// The panel was opened or changed something, perhaps while nobody watched.
chrome.runtime.onMessage.addListener(() => watch());

// Follows the queue until nothing is active. `takenId` is an item dlm just
// took: it may already be finished in the first list.
function watch(takenId) {
  if (!connection) {
    seen = new Map();
    firstList = true;
    connection = chrome.runtime.connectNative(HOST);
    connection.onMessage.addListener((reply) => {
      if (reply.type === "list") update(reply.items);
    });
    connection.onDisconnect.addListener(() => {
      void chrome.runtime.lastError;
      stopWatching();
    });
    connection.postMessage({ type: "watch" });
  }
  if (takenId !== undefined && !seen.has(takenId)) seen.set(takenId, "Queued");
}

function stopWatching() {
  connection = null;
  chrome.action.setBadgeText({ text: "" });
}

function update(items) {
  for (const item of items) {
    // In the first list, only what dlm just took can be news.
    const isNews = seen.has(item.id) ? seen.get(item.id) !== item.status : !firstList;
    if (isNews) report(item);
  }
  seen = new Map(items.map((item) => [item.id, item.status]));
  firstList = false;

  const active = items.filter(isActive).length;
  chrome.action.setBadgeText({ text: active ? String(active) : "" });
  if (!active) {
    connection?.disconnect(); // ends dlm; doesn't call our own onDisconnect
    stopWatching();
  }
}

function report(item) {
  if (item.status === "Completed") {
    reportedFailures.delete(item.id);
    notify("Download finished", item.name);
  } else if (item.status === "Failed" && !reportedFailures.has(item.id)) {
    reportedFailures.add(item.id);
    notify("Download failed", `${item.name}: ${item.error}`);
  }
}

function notify(title, message) {
  chrome.notifications.create({ type: "basic", iconUrl: "icon.png", title, message });
}
