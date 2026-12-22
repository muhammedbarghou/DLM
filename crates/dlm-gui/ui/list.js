// The sidebar, the cards and the list of downloads.
//
// File names and errors come from strangers' websites. They only ever go into
// `textContent`, which shows them as plain text, never into `innerHTML`.

import { Speed, ago, bytes, duration, today } from "./format.js";
import { setIcon, setText } from "./page.js";

/** Rows shown at first, and more with each click on "Show more". */
const PAGE = 500;

/** Statuses that count as another one in the sidebar and look like it. */
const GROUPS = { Pausing: "Downloading", Checking: "Downloading" };
const LABELS = { Pausing: "Pausing…", Checking: "Checking…" };

const ICONS = {
  Documents: "document",
  Compressed: "archive",
  Videos: "video",
  Music: "music",
  Images: "image",
  Programs: "program",
};

const $ = (id) => document.getElementById(id);
const group = (item) => GROUPS[item.shown] ?? item.shown;

let queue = { items: [], recent: [] };
let filter = "All";
let limit = PAGE;
/** Called after each change of the page. */
let onRender = () => {};
/** The elements of each row shown, by item ID. */
const rows = new Map();
/** The speed of each running download, by item ID. */
const speeds = new Map();

/**
 * Shows what `ask` answers, then whatever comes through `listen`. If news
 * comes first, the answer is older and is dropped.
 */
export async function firstThenEvents(ask, listen, show) {
  let hasNews = false;
  await listen((news) => {
    hasNews = true;
    show(news);
  });
  const first = await ask();
  if (!hasNews) show(first);
}

/** Shows `newQueue`, as `view.rs` describes it. */
export function show(newQueue) {
  queue = newQueue;
  render();
}

/** The item with this ID, if it is still there. */
export const find = (id) => queue.items.find((item) => item.id === id);

/** Whether a download is over, one way or the other. */
const isOver = ({ shown }) => shown === "Completed" || shown === "Failed";

/** Whether everything that isn't over is paused, and there is something. */
export function areAllPaused() {
  const open = queue.items.filter((item) => !isOver(item));
  return open.length > 0 && open.every(({ shown }) => shown === "Paused" || shown === "Pausing");
}

/** Shows the list, with only what fits `newFilter`. */
export function choose(newFilter) {
  document.body.classList.remove("in-settings");
  filter = newFilter;
  limit = PAGE;
  $("scroll").scrollTop = 0;
  render();
}

/** `afterRender` brings other parts of the page up to date. */
export function start(afterRender) {
  onRender = afterRender;
  for (const button of document.querySelectorAll("[data-filter]")) {
    button.title = button.querySelector(".label").textContent; // for the narrow sidebar
    button.addEventListener("click", () => choose(button.dataset.filter));
  }
  $("more").addEventListener("click", () => {
    limit += PAGE;
    render();
  });
  // Rust sends the queue only when it changes. The clock also brings the
  // speed down when a download stalls, and keeps "2m ago" true.
  setInterval(() => {
    measure();
    render();
  }, 1000);
}

function measure() {
  const running = new Set();
  for (const item of queue.items) {
    if (item.shown !== "Downloading") continue;
    running.add(item.id);
    if (!speeds.has(item.id)) speeds.set(item.id, new Speed());
    speeds.get(item.id).add(performance.now() / 1000, item.bytes);
  }
  for (const id of speeds.keys()) if (!running.has(id)) speeds.delete(id);
}

const matches = (item) => filter === "All" || group(item) === filter || item.category === filter;

/** Brings the page up to date. */
export function render() {
  renderTop();
  renderSidebar();
  renderCards();
  renderRows();
  onRender();
}

function renderTop() {
  const isDone = (item) => item.shown === "Completed";
  const allPaused = areAllPaused();
  setText($("toggle-all").querySelector("span"), allPaused ? "Resume all" : "Pause all");
  setIcon($("toggle-all").querySelector("use"), allPaused ? "play" : "pause");
  $("toggle-all").disabled = queue.items.every(isOver);
  $("clear").disabled = !queue.items.some(isDone);
}

function renderSidebar() {
  const inSettings = document.body.classList.contains("in-settings");
  const counts = { All: queue.items.length };
  for (const item of queue.items) {
    for (const key of [group(item), item.category]) counts[key] = (counts[key] ?? 0) + 1;
  }
  for (const button of document.querySelectorAll("[data-filter]")) {
    const key = button.dataset.filter;
    setText(button.querySelector(".count"), counts[key] ?? "");
    button.ariaCurrent = key === filter && !inSettings ? "true" : null;
  }
  $("settings").ariaCurrent = inSettings ? "true" : null;
}

function renderCards() {
  let speed = 0;
  for (const item of queue.items) {
    if (item.shown === "Downloading") speed += speedOf(item.id) ?? 0;
  }
  setText($("active"), queue.items.filter((item) => group(item) === "Downloading").length);
  setText($("speed"), `${bytes(speed)}/s`);
  setText($("today"), bytes(today(queue.recent)));
}

/**
 * Changes rows in place instead of building them again, so a button keeps
 * the keyboard focus while the numbers change.
 */
function renderRows() {
  const all = queue.items.filter(matches).sort((a, b) => b.id - a.id);
  const shown = all.slice(0, limit);
  const ids = new Set(shown.map((item) => item.id));
  for (const [id, row] of rows) {
    if (ids.has(id)) continue;
    row.element.remove();
    rows.delete(id);
  }
  // Rows are always in ID order, so a new one only needs its place.
  let next = $("rows").firstElementChild;
  for (const item of shown) {
    let row = rows.get(item.id);
    if (row) {
      next = row.element.nextElementSibling;
    } else {
      row = newRow(item.id);
      rows.set(item.id, row);
      $("rows").insertBefore(row.element, next);
    }
    renderRow(row, item);
  }
  $("more").hidden = all.length <= limit;
  $("empty").hidden = all.length > 0;
  setText($("empty"), filter === "All" ? "No downloads yet. Paste a link above to add one." : "Nothing here");
}

function newRow(id) {
  const element = $("row").content.firstElementChild.cloneNode(true);
  element.dataset.id = id;
  const find = (selector) => element.querySelector(selector);
  return {
    element,
    kind: find(".kind"),
    kindIcon: find(".kind use"),
    name: find(".name"),
    site: find(".site"),
    status: find(".status"),
    bar: find(".bar"),
    fill: find(".bar i"),
    progress: find(".progress small"),
    speed: find(".speed"),
    left: find(".left"),
    added: find(".added"),
    main: find(".main"),
    mainIcon: find(".main use"),
    remove: find(".remove"),
  };
}

/** What the first button of a download does: icon, text, and text before a name. */
export function mainAction(item) {
  if (item.shown === "Completed") return ["folder", "Show in folder", "Show in folder:"];
  if (item.shown === "Failed") return ["retry", "Try again", "Try again:"];
  if (item.shown === "Paused" || item.shown === "Pausing") return ["play", "Resume", "Resume"];
  return ["pause", "Pause", "Pause"];
}

/** How a download looks, in the list and in the details. */
export function look(item) {
  return {
    group: group(item),
    label: LABELS[item.shown] ?? item.shown,
    icon: ICONS[item.category] ?? "file",
    percent: item.size ? Math.min(100, Math.floor((item.bytes / item.size) * 100)) : 0,
  };
}

/** Bytes per second; `null` if it doesn't run or isn't known yet. */
export const speedOf = (id) => speeds.get(id)?.perSecond() ?? null;

function renderRow(row, item) {
  const hasBar = Boolean(item.size) && !isOver(item);
  const { group, label: status, icon: kind, percent } = look(item);

  row.element.className = `row ${group}`;
  row.kind.className = `kind ${item.category ?? ""}`;
  setIcon(row.kindIcon, kind);
  setText(row.name, item.name);
  row.name.title = item.name;
  setText(row.site, item.site);
  setText(row.status, status);

  row.bar.hidden = !hasBar;
  row.bar.ariaValueNow = percent;
  row.bar.ariaLabel = `Progress of ${item.name}`;
  row.fill.style.width = `${percent}%`;
  setText(row.progress, progressText(item, hasBar, percent));

  const speed = speedOf(item.id);
  const left = speed && item.size ? duration((item.size - item.bytes) / speed) : "";
  setText(row.speed, speed === null ? "–" : `${bytes(speed)}/s`);
  setText(row.left, left && `${left} left`);
  setText(row.added, ago(item.added));

  const [icon, title, label] = mainAction(item);
  setIcon(row.mainIcon, icon);
  row.main.title = title;
  row.main.ariaLabel = `${label} ${item.name}`;
  row.remove.ariaLabel = `Remove ${item.name}`;
}

function progressText(item, hasBar, percent) {
  if (item.shown === "Failed") return item.error ?? "";
  if (item.shown === "Completed") return bytes(item.size ?? item.bytes);
  return hasBar ? `${percent}% of ${bytes(item.size)}` : bytes(item.bytes);
}
