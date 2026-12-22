// Adding downloads: the field at the top, and the dialog with all options.

import { call, chooseFolder } from "./backend.js";
import * as list from "./list.js";
import { wholeNumber } from "./page.js";
import * as problem from "./problem.js";

const $ = (id) => document.getElementById(id);

/** Runs `action` on submit, but not again while it still runs. */
function onSubmit(form, action) {
  let isRunning = false;
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (isRunning) return; // a double click
    isRunning = true;
    await action();
    isRunning = false;
  });
}

/** Adds `download`; returns the mistakes, none if it worked. */
async function add(download) {
  try {
    await call("add", { new: download });
  } catch (errors) {
    // Something else than mistakes in fields: show it at the link.
    return Array.isArray(errors) ? errors : [{ field: "link", text: String(errors) }];
  }
  list.choose("All"); // where the new download can be seen
  problem.ensureRunning(); // may take seconds, so nobody waits for it
  return [];
}

function showLinkError(text) {
  $("link-error").textContent = text;
  $("link-error").hidden = !text;
}

function startField() {
  $("link").addEventListener("input", () => showLinkError(""));
  onSubmit($("add"), async () => {
    const link = $("link").value;
    const [mistake] = await add({ link });
    showLinkError(mistake?.text ?? "");
    // Unless something new was typed meanwhile.
    if (!mistake && $("link").value === link) $("link").value = "";
  });
}

function startDialog() {
  const dialog = $("add-dialog");
  const form = dialog.querySelector("form");
  const field = (name) => form.elements.namedItem(name);
  const showMistakes = (mistakes) => {
    for (const element of form.querySelectorAll(".error")) {
      const mistake = mistakes.find(({ field }) => field === element.dataset.for);
      element.textContent = mistake?.text ?? "";
      element.hidden = !mistake;
      field(element.dataset.for).ariaInvalid = mistake ? "true" : null;
    }
    if (mistakes.length) field(mistakes[0].field).focus();
  };

  $("options").addEventListener("click", () => {
    form.reset();
    showMistakes([]);
    showLinkError("");
    field("link").value = $("link").value;
    dialog.showModal();
  });
  $("choose-folder").addEventListener("click", async () => {
    const folder = await chooseFolder();
    if (folder) field("folder").value = folder;
  });
  form.querySelector(".cancel").addEventListener("click", () => dialog.close());
  onSubmit(form, async () => {
    const text = (name) => field(name).value;
    const mistakes = await add({
      link: text("link"),
      name: text("name"),
      folder: text("folder"),
      parts: wholeNumber(field("parts")),
      sha256: text("sha256"),
    });
    showMistakes(mistakes);
    if (mistakes.length) return;
    $("link").value = "";
    dialog.close();
  });
}

export function start() {
  startField();
  startDialog();
}
