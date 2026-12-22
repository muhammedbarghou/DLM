import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";

import { LOW_CONTRAST, startBrowser } from "./browser.mjs";

const MIB = 1024 * 1024;

/** 40 of 100 MiB done, in two parts. */
function item(id, changes = {}) {
  return {
    id,
    name: `file-${id}.iso`,
    site: "x.test",
    shown: "Downloading",
    bytes: 40 * MIB,
    size: 100 * MIB,
    parts: [
      { size: 50 * MIB, done: 30 * MIB },
      { size: 50 * MIB, done: 10 * MIB },
    ],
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

async function onPage(items, check, options = {}) {
  const page = await browser.open({ ...options, replies: { queue: { items, recent: [] }, version: "1" } });
  try {
    await page.until(`document.querySelector("#rows [data-id]")`);
    await check(page);
    assert.deepEqual(page.problems, []);
  } finally {
    await page.close();
  }
}

const isOpen = `document.getElementById("details").checkVisibility()`;
const row = (id) => `document.querySelector('#rows [data-id="${id}"]')`;
const open = (page, id) => page.run(`${row(id)}.querySelector(".name").click()`);
const fact = (name) => `document.querySelector('#details [data-fact="${name}"]').textContent`;
const title = `document.querySelector("#details .name").textContent`;
const send = (page, items) => page.send("queue", { items, recent: [] });
const ring = `document.querySelector("#details .ring")`;
const segmentsTab = `document.querySelector('#details [data-tab="segments"]')`;

describe("details", { concurrency: 4 }, () => {
  test("a click opens it, another one closes it", () =>
    onPage([item(1), item(2)], async (page) => {
      assert.equal(await page.run(isOpen), false);
      await open(page, 1);
      assert.equal(await page.run(isOpen), true);
      assert.equal(await page.run(title), "file-1.iso");
      await open(page, 2); // another download: it stays open
      assert.equal(await page.run(title), "file-2.iso");
      assert.equal(await page.run(`${row(2)}.ariaCurrent`), "true");
      assert.equal(await page.run(`${row(1)}.ariaCurrent`), null);
      await open(page, 2);
      assert.equal(await page.run(isOpen), false);
    }));

  test("the buttons of a row don't open it", () =>
    onPage([item(1)], async (page) => {
      await page.run(`${row(1)}.querySelector(".main").click()`);
      assert.equal(await page.run(isOpen), false);
    }));

  test("by keyboard: Enter opens, Escape closes, focus goes in and comes back", () =>
    onPage([item(1)], async (page) => {
      await page.run(`${row(1)}.focus()`);
      await page.press("Enter");
      assert.equal(await page.run(isOpen), true);
      assert.equal(await page.run(`document.getElementById("details").contains(document.activeElement)`), true);
      await page.press("Escape");
      assert.equal(await page.run(isOpen), false);
      assert.equal(await page.run(`document.activeElement === ${row(1)}`), true);
      await open(page, 1);
      await page.run(`document.querySelector("#details .close").click()`);
      assert.equal(await page.run(isOpen), false);
    }));

  test("shows every fact and follows changes", () =>
    onPage([item(1)], async (page) => {
      await open(page, 1);
      const facts = `Object.fromEntries([...document.querySelectorAll("#details [data-fact]")].map((e) => [e.dataset.fact, e.textContent]))`;
      assert.deepEqual(await page.run(facts), {
        status: "Downloading", speed: "–", done: "40.0 MiB", size: "100.0 MiB", left: "–",
        added: "Just now", folder: "/home/you/Downloads",
      });
      assert.equal(await page.run(`${ring}.textContent.trim()`), "40%");
      await send(page, [item(1, { bytes: 75 * MIB })]);
      assert.equal(await page.run(`${ring}.textContent.trim()`), "75%");
      assert.equal(await page.run(fact("done")), "75.0 MiB");
      // Three quarters of the circle are drawn, once it has moved there.
      await page.until(`(() => {
        const circle = document.querySelector("#details .ring .fill");
        const [length] = getComputedStyle(circle).strokeDasharray.split(",").map(parseFloat);
        return Math.abs(length / (2 * Math.PI * circle.r.baseVal.value) - 0.75) < 0.01;
      })()`);
      await send(page, [item(1, { shown: "Completed", bytes: 100 * MIB })]);
      assert.equal(await page.run(fact("status")), "Completed");
      assert.equal(await page.run(`document.querySelector("#details .main").textContent.trim()`), "Show in folder");
    }));

  test("a running download gets its speed and time left", () =>
    onPage([item(1)], async (page) => {
      await open(page, 1);
      await page.run(`(() => {
        let bytes = 40 * ${MIB};
        setInterval(() => window.fake.send("queue", { recent: [], items: [{ ...${JSON.stringify(item(1))}, bytes: (bytes += ${MIB}) }] }), 200);
      })()`);
      await page.until(`/MiB\\/s/.test(${fact("speed")}) && /s$/.test(${fact("left")})`);
    }));

  test("segments: one bar per part", () =>
    onPage([item(1)], async (page) => {
      await open(page, 1);
      await page.run(`${segmentsTab}.click()`);
      const parts = `[...document.querySelectorAll("#details .part")].map((e) => [e.innerText.replace(/\\s+/g, " ").trim(), e.querySelector("[role=progressbar]").ariaValueNow])`;
      assert.deepEqual(await page.run(parts), [["Part 1 60% of 50.0 MiB", "60"], ["Part 2 20% of 50.0 MiB", "20"]]);
      assert.equal(await page.run(`${ring}.checkVisibility()`), false);
      await send(page, [item(1, { parts: [{ size: 100 * MIB, done: 100 * MIB }] })]);
      assert.deepEqual(await page.run(parts), [["Part 1 100% of 100.0 MiB", "100"]]);
    }));

  test("an unknown size: only the bytes", () =>
    onPage([item(1)], async (page) => {
      await open(page, 1);
      await page.run(`${segmentsTab}.click()`);
      // It starts over, and the server doesn't say how long the file is.
      await send(page, [item(1, { size: null, parts: [] })]);
      assert.equal(await page.run(`${ring}.checkVisibility()`), false);
      assert.equal(await page.run(`${segmentsTab}.checkVisibility()`), false);
      assert.equal(await page.run(fact("done")), "40.0 MiB");
      assert.equal(await page.run(fact("size")), "Unknown");
    }));

  test("a failed download says why, as plain text", () =>
    onPage([item(1, { shown: "Failed", error: "HTTP 404 <img src=x>", name: "<b>x</b>" })], async (page) => {
      await open(page, 1);
      assert.match(await page.run(`document.querySelector("#details .error").textContent`), /HTTP 404 <img src=x>/);
      assert.equal(await page.run(title), "<b>x</b>");
      assert.equal(await page.run(`document.querySelectorAll("#details img, #details .name *").length`), 0);
    }));

  test("its buttons work, and it closes when its download is gone", () =>
    onPage([item(1, { shown: "Paused", bytes: 0 }), item(2)], async (page) => {
      await open(page, 1);
      await page.run(`window.fake.calls.length = 0; document.querySelector("#details .main").click()`);
      await page.until(`window.fake.calls.length === 2`);
      await page.run(`document.querySelector("#details .remove").click()`);
      await page.until(`window.fake.calls.length === 3`);
      const names = await page.run(`window.fake.calls.map(([name]) => name)`);
      assert.deepEqual(names, ["resume", "start_queue", "remove"]);
      await send(page, [item(2)]);
      assert.equal(await page.run(isOpen), false);
    }));

  for (const dark of [false, true]) {
    test(`is easy to read, and nothing is cut off in ${dark ? "dark" : "light"}`, () =>
      onPage([item(1, { name: "a-very-long-name-".repeat(12) + ".iso", folder: "/home/you/" + "deep/".repeat(40) })], async (page) => {
        await open(page, 1);
        await page.run(`new Promise((r) => setTimeout(r, 400))`); // until it has slid in
        assert.deepEqual(await page.run(LOW_CONTRAST), []);
        const box = await page.run(`(() => { const b = document.getElementById("details").getBoundingClientRect(); return [b.left >= 0, b.right <= innerWidth, document.getElementById("details").scrollWidth <= b.width]; })()`);
        assert.deepEqual(box, [true, true, true]);
        // The window's own buttons stay in reach.
        const top = await page.run(`(() => { const b = document.getElementById("close").getBoundingClientRect(); return document.elementFromPoint(b.x + 8, b.y + 8).closest("button")?.id; })()`);
        assert.equal(top, "close");
      }, { dark, width: 900, height: 600 }));
  }
});
