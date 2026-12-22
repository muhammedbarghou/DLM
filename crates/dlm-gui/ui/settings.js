// The Settings page. Every change is saved at once; Rust checks it.

import { call, chooseFolder } from "./backend.js";
import * as list from "./list.js";
import { setText, wholeNumber } from "./page.js";

const page = document.getElementById("settings-page");
const $ = (selector) => page.querySelector(selector);
const field = (name) => $(`[name="${name}"]`);

const SETUPS = { Done: "Set up", Again: "Set up again", Missing: "Not set up" };

/** The settings as they are saved; see `settings.rs`. */
let saved = null;

/** `5M` as `5`, because the field counts in MiB/s; others stay, like `500K`. */
const limitText = (limit) => limit.match(/^(\d+)M$/i)?.[1] ?? limit;
const limitFrom = (text) => (/^\d+$/.test(text.trim()) ? `${text.trim()}M` : text.trim().toUpperCase());

/** The fields with text: how to show the setting, and what to save. */
const FIELDS = {
  folder: { show: () => saved.folder, setting: (text) => ({ download_dir: text.trim() }) },
  parallel: { show: () => String(saved.parallel), setting: () => ({ parallel_downloads: wholeNumber(field("parallel")) ?? 0 }) },
  segments: { show: () => String(saved.segments), setting: () => ({ segments: wholeNumber(field("segments")) ?? 0 }) },
  limit: {
    // Without a limit, the number waits here for the switch.
    show: () => (saved.limit === null ? field("limit").value || "5" : limitText(saved.limit)),
    setting: (text) => ({ speed_limit: limitFrom(text) }),
  },
};

function showError(name, text) {
  const element = $(`[data-for="${name}"]`);
  element.textContent = text;
  element.hidden = !text;
}

/** Runs `action`, shows its error at `name`, and reads the settings again. */
async function change(name, action) {
  let error = "";
  try {
    await action();
  } catch (reason) {
    error = String(reason);
  }
  showError(name, error);
  await refresh();
  return !error;
}

const save = (name, setting) => change(name, () => call("change_setting", { setting }));

async function refresh() {
  try {
    saved = await call("settings");
  } catch (error) {
    document.getElementById("settings-error").textContent = String(error);
    document.getElementById("settings-error").hidden = false;
    return;
  }
  document.getElementById("settings-error").hidden = true;
  render();
}

/** What each field showed last, and what was last sent from it. */
const shown = {};
const sent = {};

/** Whether somebody is changing the field right now: hands off. */
function isTyping(name) {
  const { value } = field(name);
  return document.activeElement === field(name) && value !== shown[name] && value !== sent[name];
}

function render() {
  for (const [name, { show }] of Object.entries(FIELDS)) {
    if (!isTyping(name)) field(name).value = shown[name] = show();
  }
  field("limited").checked = saved.limit !== null;
  field("limit").disabled = field("limited").disabled = saved.fixed_limit;
  field("parallel").disabled = saved.fixed_parallel;
  $(".limit .fixed").hidden = !saved.fixed_limit;
  $(".parallel .fixed").hidden = !saved.fixed_parallel;

  const isBroken = saved.autostart.state === "Broken";
  field("autostart").checked = saved.autostart.state !== "Off";
  $(".broken").hidden = !isBroken;
  if (isBroken) setText($(".broken span"), `Points to a missing dlm: ${saved.autostart.dlm}`);

  $(".browsers").replaceChildren(...saved.browsers.map(browserRow));
  $(".no-browser").hidden = saved.browsers.length > 0;
  setText($(".steps code"), saved.extension);
}

function browserRow({ name, setup }) {
  const row = document.createElement("div");
  row.className = `browser ${setup}`;
  for (const text of [name, SETUPS[setup]]) row.appendChild(document.createElement("span")).textContent = text;
  return row;
}

function open() {
  document.body.classList.add("in-settings");
  $(".steps").hidden = true;
  for (const element of page.querySelectorAll("[data-for]")) element.hidden = true;
  list.render();
  refresh();
}

export function start() {
  document.getElementById("settings").addEventListener("click", open);

  for (const [name, { setting }] of Object.entries(FIELDS)) {
    // "change" comes once, when editing ends: on Enter or on leaving.
    field(name).addEventListener("change", () => {
      if (name === "limit" && saved.limit === null) return;
      sent[name] = field(name).value;
      save(name, setting(field(name).value));
    });
  }
  field("limited").addEventListener("change", ({ target }) => {
    save("limit", { speed_limit: target.checked ? limitFrom(field("limit").value) : null });
  });
  $(".choose").addEventListener("click", async () => {
    const folder = await chooseFolder();
    if (folder) save("folder", { download_dir: folder });
  });
  field("autostart").addEventListener("change", ({ target }) => {
    change("autostart", () => call("set_autostart", { on: target.checked }));
  });
  $(".repair").addEventListener("click", () => change("autostart", () => call("repair_service")));
  $(".set-up").addEventListener("click", async () => {
    $(".steps").hidden = !(await change("browsers", () => call("set_up_browsers")));
  });

  for (const choice of page.querySelectorAll('[name="theme"]')) {
    choice.checked = choice.value === window.theme.get();
    choice.addEventListener("change", () => window.theme.set(choice.value));
  }
}
