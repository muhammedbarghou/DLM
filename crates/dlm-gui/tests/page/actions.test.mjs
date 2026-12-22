import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";

import { LOW_CONTRAST, startBrowser } from "./browser.mjs";

const MIB = 1024 * 1024;

function item(id, changes = {}) {
  return {
    id,
    name: `file-${id}.iso`,
    site: "x.test",
    shown: "Downloading",
    bytes: 40 * MIB,
    size: 100 * MIB,
    parts: [],
    folder: "/home/you/Downloads",
    added: Math.floor(Date.now() / 1000),
    category: "Compressed",
    error: null,
    ...changes,
  };
}

let browser;
before(async () => (browser = await startBrowser()));
after(() => browser.close());

async function onPage(items, replies, check, options = {}) {
  const page = await browser.open({ ...options, replies: { queue: { items, recent: [] }, version: "1", ...replies } });
  try {
    await page.until(`window.fake.calls.some(([name]) => name === "start_queue")`);
    if (items.length) await page.until(`document.querySelector("#rows [data-id]")`);
    await page.run(`window.fake.calls.length = 0`);
    await check(page);
    assert.deepEqual(page.problems, []);
  } finally {
    await page.close();
  }
}

const calls = `window.fake.calls`;
const click = (page, selector) => page.run(`document.querySelector(${JSON.stringify(selector)}).click()`);
const isOpen = (id) => `document.getElementById("${id}").open`;
const message = `(document.getElementById("message").checkVisibility() ? document.getElementById("message").textContent : null)`;

describe("actions", { concurrency: 4 }, () => {
  const buttons = [
    ["Downloading", "pause"],
    ["Checking", "pause"],
    ["Waiting", "pause"],
    ["Paused", "resume"],
    ["Pausing", "resume"],
    ["Failed", "resume"],
    ["Completed", "show_folder"],
  ];
  test("the first button does what it says, once", () =>
    onPage(buttons.map(([shown], i) => item(i + 1, { shown })), {}, async (page) => {
      for (const [i, [, command]] of buttons.entries()) {
        await page.run(`${calls}.length = 0`);
        await click(page, `[data-id="${i + 1}"] .main`);
        await page.until(`${calls}.length > 0`);
        assert.deepEqual((await page.run(calls))[0], [command, { id: i + 1 }]);
        // Resuming also makes sure that something downloads.
        const more = command === "resume" ? [["start_queue", {}]] : [];
        await page.until(`${calls}.length === ${1 + more.length}`);
        assert.deepEqual((await page.run(calls)).slice(1), more);
      }
    }));

  test("removing asks only if something would be lost", () =>
    onPage([item(1), item(2, { shown: "Waiting", bytes: 0 }), item(3, { shown: "Completed" })], {}, async (page) => {
      for (const id of [2, 3]) {
        await page.run(`${calls}.length = 0`);
        await click(page, `[data-id="${id}"] .remove`);
        await page.until(`${calls}.length === 1`);
        assert.deepEqual(await page.run(calls), [["remove", { id }]]);
      }
      await page.run(`${calls}.length = 0`);
      await click(page, `[data-id="1"] .remove`);
      await page.until(isOpen("confirm"));
      assert.match(await page.run(`document.getElementById("confirm").textContent`), /file-1\.iso.*40\.0 MiB/s);
      await click(page, "#confirm .cancel");
      await page.until(`!${isOpen("confirm")}`);
      assert.deepEqual(await page.run(calls), []);
      await click(page, `[data-id="1"] .remove`);
      await click(page, "#confirm .primary");
      await page.until(`${calls}.length === 1`);
      assert.deepEqual(await page.run(calls), [["remove", { id: 1 }]]);
    }));

  test("Escape keeps the download", () =>
    onPage([item(1)], {}, async (page) => {
      await click(page, `[data-id="1"] .remove`);
      await page.until(isOpen("confirm"));
      await page.press("Escape");
      await page.until(`!${isOpen("confirm")}`);
      assert.deepEqual(await page.run(calls), []);
    }));

  test("pause all, resume all and clear", () =>
    onPage([item(1), item(2, { shown: "Paused" }), item(3, { shown: "Completed" })], {}, async (page) => {
      const label = `document.getElementById("toggle-all").textContent.trim()`;
      assert.equal(await page.run(label), "Pause all");
      await click(page, "#toggle-all");
      await click(page, "#clear");
      await page.until(`${calls}.length === 2`);
      assert.deepEqual(await page.run(calls), [["pause_all", {}], ["clear", {}]]);

      const paused = [item(1, { shown: "Pausing" }), item(2, { shown: "Paused" })];
      await page.send("queue", { items: paused, recent: [] });
      assert.equal(await page.run(label), "Resume all");
      assert.equal(await page.run(`document.getElementById("clear").disabled`), true);
      await click(page, "#toggle-all");
      await page.until(`${calls}.length === 4`);
      assert.deepEqual((await page.run(calls)).slice(2), [["resume_all", {}], ["start_queue", {}]]);

      await page.send("queue", { items: [item(3, { shown: "Completed" })], recent: [] });
      assert.equal(await page.run(`document.getElementById("toggle-all").disabled`), true);
    }));

  test("a failed download doesn't hide Resume all", () =>
    onPage([item(1, { shown: "Paused" }), item(2, { shown: "Failed" })], {}, async (page) => {
      assert.equal(await page.run(`document.getElementById("toggle-all").textContent.trim()`), "Resume all");
      await page.send("queue", { items: [item(2, { shown: "Failed" })], recent: [] });
      assert.equal(await page.run(`document.getElementById("toggle-all").disabled`), true);
    }));

  test("a double click adds only once", () =>
    onPage([], { add: 1 }, async (page) => {
      await page.run(`window.fakeDelay = 100; document.getElementById("link").value = "https://x.test/a"`);
      const add = `document.querySelector("#add .primary").click()`;
      await page.run(`${add}; ${add}`);
      await page.until(`document.getElementById("link").value === ""`);
      await page.run(add.replace(".click()", ".blur()"));
      assert.equal(await page.run(`${calls}.filter(([name]) => name === "add").length`), 1);
      assert.equal(await page.run(`document.getElementById("link-error").checkVisibility()`), false);
    }));

  test("parts that aren't a whole number are a mistake in that field", () =>
    onPage([], { add: 1 }, async (page) => {
      await click(page, "#options");
      await page.run(`document.querySelector('#add-dialog [name="link"]').value = "https://x.test/a"`);
      for (const [text, sent] of [["2.5", 0], ["-1", 0], ["300", 255], ["e", 0]]) {
        await page.run(`${calls}.length = 0; window.fakeReplies.add = { error: [{ field: "parts", text: "1 to 16" }] }; document.querySelector('#add-dialog [name="parts"]').select()`);
        await page.run(`document.querySelector('#add-dialog [name="parts"]').focus()`);
        await page.type(text);
        await click(page, "#add-dialog .primary");
        await page.until(`${calls}.length > 0`);
        assert.equal((await page.run(calls))[0][1].new.parts, sent, text);
      }
    }));

  test("a failed action says why", () =>
    onPage([item(1)], { pause: { error: "no download with ID 1" } }, async (page) => {
      await click(page, `[data-id="1"] .main`);
      await page.until(message);
      assert.equal(await page.run(message), "no download with ID 1");
    }));

  test("Enter adds a link with the usual settings", () =>
    onPage([], { add: 7 }, async (page) => {
      await page.run(`document.getElementById("link").focus()`);
      await page.type("https://x.test/a.iso");
      await page.press("Enter");
      await page.until(`${calls}.length === 2`);
      assert.deepEqual(await page.run(calls), [["add", { new: { link: "https://x.test/a.iso" } }], ["start_queue", {}]]);
      assert.equal(await page.run(`document.getElementById("link").value`), "");
    }));

  test("a bad link says why and stays", () =>
    onPage([], { add: { error: [{ field: "link", text: "Paste a link" }] } }, async (page) => {
      await page.run(`document.getElementById("link").focus()`);
      await page.type("nonsense");
      await page.press("Enter");
      await page.until(`document.getElementById("link-error").checkVisibility()`);
      assert.equal(await page.run(`document.getElementById("link-error").textContent`), "Paste a link");
      assert.equal(await page.run(`document.getElementById("link").value`), "nonsense");
      assert.deepEqual(await page.run(`${calls}.map(([name]) => name)`), ["add"]);
      await page.type("!"); // typing again takes the message away
      assert.equal(await page.run(`document.getElementById("link-error").checkVisibility()`), false);
    }));

  test("the options dialog sends every field and shows every mistake", () => {
    const errors = ["link", "name", "folder", "parts", "sha256"].map((field) => ({ field, text: `bad ${field}` }));
    return onPage([], { add: { error: errors }, choose_folder: "/data/isos" }, async (page) => {
      await page.run(`document.getElementById("link").value = "https://x.test/a.iso"`);
      await click(page, "#options");
      await page.until(isOpen("add-dialog"));
      const field = (name) => `document.querySelector('#add-dialog [name="${name}"]')`;
      assert.equal(await page.run(`${field("link")}.value`), "https://x.test/a.iso");
      await click(page, "#choose-folder");
      await page.until(`${field("folder")}.value === "/data/isos"`);
      await page.run(`${field("name")}.value = "b.iso"; ${field("parts")}.value = "8"; ${field("sha256")}.value = "ab"`);
      await page.run(`${calls}.length = 0`);
      await click(page, "#add-dialog .primary");
      const shown = `[...document.querySelectorAll("#add-dialog .error")].filter((e) => e.checkVisibility()).map((e) => e.textContent)`;
      await page.until(`${shown}.length === 5`);
      assert.deepEqual(await page.run(shown), errors.map((e) => e.text));
      const sent = { link: "https://x.test/a.iso", name: "b.iso", folder: "/data/isos", parts: 8, sha256: "ab" };
      assert.deepEqual(await page.run(calls), [["add", { new: sent }]]);
      assert.equal(await page.run(`document.activeElement === ${field("link")}`), true);
      assert.deepEqual(await page.run(LOW_CONTRAST), []);

      await page.run(`window.fakeReplies.add = 8`);
      await click(page, "#add-dialog .primary");
      await page.until(`!${isOpen("add-dialog")}`);
      assert.equal(await page.run(`document.getElementById("link").value`), "");
      // Opened again, it is empty.
      await click(page, "#options");
      assert.deepEqual(await page.run(`[...document.querySelectorAll("#add-dialog input")].map((i) => i.value)`), ["", "", "", "", ""]);
      assert.deepEqual(await page.run(shown), []);
      await page.press("Escape");
      await page.until(`!${isOpen("add-dialog")}`);
    });
  });

  test("empty options are not sent", () =>
    onPage([], { add: 1 }, async (page) => {
      await click(page, "#options");
      await page.run(`document.querySelector('#add-dialog [name="link"]').value = "https://x.test/a"`);
      await click(page, "#add-dialog .primary");
      await page.until(`${calls}.length > 0`);
      const [, { new: sent }] = (await page.run(calls))[0];
      assert.deepEqual(sent, { link: "https://x.test/a", name: "", folder: "", parts: null, sha256: "" });
    }));
});
