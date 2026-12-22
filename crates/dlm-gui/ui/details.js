// The panel with everything about one download.

import * as actions from "./actions.js";
import { ago, bytes, duration } from "./format.js";
import * as list from "./list.js";
import { setIcon, setText } from "./page.js";

const $ = (selector) => document.querySelector(`#details ${selector}`);
const panel = document.getElementById("details");
const rows = document.getElementById("rows");

/** The length of the ring's circle, whose radius is in `index.html`. */
const CIRCLE = 2 * Math.PI * 60;

/** The ID of the download shown; `null` while the panel is closed. */
let id = null;
let tab = "overview";

const rowOf = (id) => rows.querySelector(`[data-id="${id}"]`);

function toggle(newId) {
  if (newId === id) return close();
  const wasClosed = id === null;
  id = newId;
  tab = "overview";
  render();
  if (wasClosed) $(".close").focus();
}

function close() {
  const row = rowOf(id);
  const hadFocus = panel.contains(document.activeElement);
  id = null;
  render();
  if (hadFocus) row?.focus();
}

/** Brings the panel up to date with the list. */
export function render() {
  const item = id === null ? undefined : list.find(id);
  if (!item) id = null; // closed, or its download was removed
  for (const row of rows.querySelectorAll("[aria-current]")) if (Number(row.dataset.id) !== id) row.ariaCurrent = null;
  panel.hidden = !item;
  if (!item) return;
  const row = rowOf(id);
  if (row) row.ariaCurrent = "true";

  const look = list.look(item);
  panel.className = look.group;
  $(".kind").className = `kind ${item.category ?? ""}`;
  setIcon($(".kind use"), look.icon);
  setText($(".name"), item.name);
  $(".name").title = item.name;
  setText($(".site"), item.site);

  const [icon, label] = list.mainAction(item);
  setIcon($(".main use"), icon);
  setText($(".main span"), label);

  const hasParts = Boolean(item.size) && item.parts.length > 0;
  if (!hasParts) tab = "overview";
  $(`[data-tab="segments"]`).hidden = !hasParts;
  for (const button of panel.querySelectorAll("[data-tab]")) button.ariaSelected = String(button.dataset.tab === tab);
  $(".overview").hidden = tab !== "overview";
  $(".segments").hidden = tab !== "segments";
  renderOverview(item, look);
  renderParts(item.parts);
}

function renderOverview(item, look) {
  $(".ring").toggleAttribute("hidden", !item.size);
  setText($(".ring text"), `${look.percent}%`);
  $(".ring .fill").style.strokeDasharray = `${(CIRCLE * look.percent) / 100} ${CIRCLE}`;
  setText($(".error"), item.error ?? "");
  $(".error").hidden = !item.error;

  const speed = list.speedOf(item.id);
  const facts = {
    status: look.label,
    speed: speed === null ? "–" : `${bytes(speed)}/s`,
    done: bytes(item.bytes),
    size: item.size === null ? "Unknown" : bytes(item.size),
    left: (speed && item.size && duration((item.size - item.bytes) / speed)) || "–",
    added: ago(item.added),
    folder: item.folder,
  };
  for (const [name, text] of Object.entries(facts)) setText($(`[data-fact="${name}"]`), text);
}

function renderParts(parts) {
  const all = $(".parts");
  while (all.children.length > parts.length) all.lastElementChild.remove();
  while (all.children.length < parts.length) all.append(document.getElementById("part").content.cloneNode(true));
  parts.forEach(({ size, done }, i) => {
    const percent = size ? Math.min(100, Math.floor((done / size) * 100)) : 0;
    const element = all.children[i];
    setText(element.querySelector("b"), `Part ${i + 1}`);
    setText(element.querySelector("small"), `${percent}% of ${bytes(size)}`);
    const bar = element.querySelector(".bar");
    bar.ariaValueNow = percent;
    bar.ariaLabel = `Progress of part ${i + 1}`;
    bar.firstElementChild.style.width = `${percent}%`;
  });
}

export function start() {
  rows.addEventListener("click", ({ target }) => {
    if (target.closest("button")) return;
    const row = target.closest("[data-id]");
    if (row) toggle(Number(row.dataset.id));
  });
  rows.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || !event.target.matches("[data-id]")) return;
    event.preventDefault(); // or the button that gets the focus is pressed too
    toggle(Number(event.target.dataset.id));
  });
  document.addEventListener("keydown", (event) => {
    // An open dialog closes itself.
    if (event.key === "Escape" && id !== null && !document.querySelector("dialog[open]")) close();
  });
  $(".close").addEventListener("click", close);
  $(".main").addEventListener("click", () => actions.mainAction(list.find(id)));
  $(".remove").addEventListener("click", () => actions.remove(list.find(id)));
  for (const button of panel.querySelectorAll("[data-tab]")) {
    button.addEventListener("click", () => {
      tab = button.dataset.tab;
      render();
    });
  }
}
