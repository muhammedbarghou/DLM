import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";

import { LOW_CONTRAST, startBrowser } from "./browser.mjs";

const MIB = 1024 * 1024;
const now = () => Math.floor(Date.now() / 1000);

/** A download, 40 of 100 MiB done; `changes` says what is different. */
function item(id, changes = {}) {
  return {
    id,
    name: `file-${id}.iso`,
    site: "x.test",
    shown: "Downloading",
    bytes: 40 * MIB,
    size: 100 * MIB,
    parts: [{ size: 100 * MIB, done: 40 * MIB }],
    folder: "/home/you/Downloads",
    added: now() - 120,
    category: "Compressed",
    error: null,
    ...changes,
  };
}

const queue = (items, recent = []) => ({ items, recent });

/** One of each status, oldest first. */
const EACH = [
  item(1, { shown: "Failed", error: "server answered HTTP 404", category: null }),
  item(2, { shown: "Completed", bytes: 100 * MIB, name: "a.pdf", category: "Documents" }),
  item(3, { shown: "Paused" }),
  item(4, { shown: "Waiting", bytes: 0 }),
  item(5, { shown: "Checking", bytes: 100 * MIB }),
  item(6, { shown: "Pausing" }),
  item(7),
];

let browser;
before(async () => (browser = await startBrowser()));
after(() => browser.close());

/** Runs `check` on a fresh page that shows `items`, then looks for errors. */
async function onPage(items, options, check) {
  const page = await browser.open({ ...options, replies: { queue: queue(items, options.recent), version: "1.2.3" } });
  try {
    await check(page);
    assert.deepEqual(page.problems, []);
  } finally {
    await page.close();
  }
}

const row = (id) => `document.querySelector('#rows [data-id="${id}"]')`;
const text = (selector) => `document.querySelector('${selector}').textContent.trim()`;
const names = `[...document.querySelectorAll("#rows .name")].map((e) => e.textContent)`;

// Several pages at once: each has its own state.
describe("list", { concurrency: 4 }, () => {
  test("shows the queue at once, newest first", () =>
    onPage([item(1), item(2)], {}, async (page) => {
      await page.until(`${names}.length === 2`);
      assert.deepEqual(await page.run(names), ["file-2.iso", "file-1.iso"]);
      assert.equal(await page.run(text("#version")), "1.2.3");
    }));

  test("follows changes: new, changed and removed downloads", () =>
    onPage([item(1), item(2)], {}, async (page) => {
      await page.until(row(2));
      await page.send("queue", queue([item(2, { bytes: 75 * MIB }), item(3)]));
      assert.deepEqual(await page.run(names), ["file-3.iso", "file-2.iso"]);
      assert.match(await page.run(`${row(2)}.textContent`), /75% of 100\.0 MiB/);
      assert.equal(await page.run(`${row(2)}.querySelector("[role=progressbar]").ariaValueNow`), "75");
    }));

  test("a late first answer doesn't replace newer news", () =>
    onPage([item(1)], {}, async (page) => {
      await page.until(row(1));
      // Load the module again with a slow answer, and let an event come first.
      const shown = await page.run(`(async () => {
        const { firstThenEvents } = await import("/list.js");
        const seen = [];
        let answer, event;
        const done = firstThenEvents(() => new Promise((r) => (answer = r)), async (h) => { event = h; }, (q) => seen.push(q));
        await Promise.resolve();
        event("new");
        answer("old");
        await done;
        return seen;
      })()`);
      assert.deepEqual(shown, ["new"]);
    }));

  test("every status has its label, progress and button", () =>
    onPage(EACH, {}, async (page) => {
      await page.until(row(7));
      const all = await page.run(`[...document.querySelectorAll("#rows [data-id]")].reverse().map((row) => ({
        status: row.querySelector(".status").textContent,
        progress: row.querySelector(".progress").innerText.trim().replace(/\\s+/g, " "),
        bar: Boolean(row.querySelector("[role=progressbar]").checkVisibility()),
        button: row.querySelector(".main").ariaLabel,
        remove: row.querySelector(".remove").ariaLabel,
      }))`);
      assert.deepEqual(all, [
        { status: "Failed", progress: "server answered HTTP 404", bar: false, button: "Try again: file-1.iso", remove: "Remove file-1.iso" },
        { status: "Completed", progress: "100.0 MiB", bar: false, button: "Show in folder: a.pdf", remove: "Remove a.pdf" },
        { status: "Paused", progress: "40% of 100.0 MiB", bar: true, button: "Resume file-3.iso", remove: "Remove file-3.iso" },
        { status: "Waiting", progress: "0% of 100.0 MiB", bar: true, button: "Pause file-4.iso", remove: "Remove file-4.iso" },
        { status: "Checking…", progress: "100% of 100.0 MiB", bar: true, button: "Pause file-5.iso", remove: "Remove file-5.iso" },
        { status: "Pausing…", progress: "40% of 100.0 MiB", bar: true, button: "Resume file-6.iso", remove: "Remove file-6.iso" },
        { status: "Downloading", progress: "40% of 100.0 MiB", bar: true, button: "Pause file-7.iso", remove: "Remove file-7.iso" },
      ]);
    }));

  test("an unknown size shows only the bytes", () =>
    onPage([item(1, { size: null, parts: [] })], {}, async (page) => {
      await page.until(row(1));
      assert.equal(await page.run(`${row(1)}.querySelector(".progress").innerText.trim()`), "40.0 MiB");
      assert.equal(await page.run(`${row(1)}.querySelector("[role=progressbar]").checkVisibility()`), false);
    }));

  test("filters and counts", () =>
    onPage(EACH, {}, async (page) => {
      await page.until(row(7));
      const counts = await page.run(`Object.fromEntries([...document.querySelectorAll("[data-filter]")]
        .map((b) => [b.dataset.filter, b.querySelector(".count").textContent]))`);
      assert.deepEqual(counts, {
        All: "7", Downloading: "3", Waiting: "1", Paused: "1", Completed: "1", Failed: "1",
        Documents: "1", Compressed: "5", Videos: "", Music: "", Images: "", Programs: "",
      });
      const choose = (filter) => page.run(`document.querySelector('[data-filter="${filter}"]').click()`);
      await choose("Downloading");
      assert.deepEqual(await page.run(names), ["file-7.iso", "file-6.iso", "file-5.iso"]);
      assert.equal(await page.run(`document.querySelector('[data-filter="Downloading"]').ariaCurrent`), "true");
      // The filter stays when the queue changes.
      await page.send("queue", queue([item(7, { shown: "Paused" }), item(8)]));
      assert.deepEqual(await page.run(names), ["file-8.iso"]);
      await choose("Documents");
      assert.deepEqual(await page.run(names), []);
      assert.match(await page.run(text("#empty")), /Nothing here/);
    }));

  test("an empty queue says what to do", () =>
    onPage([], {}, async (page) => {
      await page.until(`document.getElementById("empty").checkVisibility()`);
      assert.match(await page.run(text("#empty")), /No downloads yet/);
    }));

  test("a strange name is plain text", () =>
    onPage([item(1, { name: "<img src=x onerror=alert(1)>.txt", error: "<b>x</b>", shown: "Failed" })], {}, async (page) => {
      await page.until(row(1));
      assert.deepEqual(await page.run(names), ["<img src=x onerror=alert(1)>.txt"]);
      assert.equal(await page.run(`document.querySelectorAll("#rows img, #rows b:not(.name)").length`), 0);
    }));

  test("every id is unique and every icon exists", () =>
    onPage(EACH, {}, async (page) => {
      await page.until(row(7));
      const wrong = await page.run(`(() => {
        const ids = [...document.querySelectorAll("[id]")].map((e) => e.id);
        const twice = ids.filter((id, i) => ids.indexOf(id) !== i);
        const missing = [...document.querySelectorAll("use")].map((u) => u.getAttribute("href"))
          .filter((href) => document.querySelector(href)?.tagName !== "symbol");
        return [...twice, ...missing];
      })()`);
      assert.deepEqual(wrong, []);
    }));

  test("cards show number, speed and today's total", () => {
    const recent = [{ at: now(), bytes: 3 * MIB }, { at: now() - 3 * 24 * 60 * 60, bytes: 50 * MIB }];
    return onPage(EACH, { recent }, async (page) => {
      await page.until(row(7));
      assert.equal(await page.run(text("#active")), "3");
      assert.equal(await page.run(text("#speed")), "0 B/s");
      assert.equal(await page.run(text("#today")), "3.0 MiB");
    });
  });

  test("a running download gets a speed and a time left", () =>
    onPage([item(1)], {}, async (page) => {
      await page.until(row(1));
      await page.run(`(() => {
        let bytes = 40 * ${MIB};
        const send = () => window.fake.send("queue", { recent: [], items: [{ ...${JSON.stringify(item(1))}, bytes: (bytes += ${MIB}) }] });
        setInterval(send, 200);
      })()`);
      await page.until(`/MiB\\/s/.test(${row(1)}.querySelector(".speed").textContent) && / left/.test(${row(1)}.textContent)`);
      await page.until(`/MiB\\/s/.test(${text("#speed")})`);
    }));

  test("numbers and times are written for people", () =>
    onPage([], {}, async (page) => {
      const result = await page.run(`(async () => {
        const f = await import("/format.js");
        const speed = new f.Speed();
        const at = (time, bytes) => { speed.add(time, bytes); return speed.perSecond(); };
        const noon = new Date(2026, 11, 22, 12, 0, 0);
        const ago = (...date) => f.ago(new Date(...date) / 1000, noon);
        const midnight = new Date(2026, 11, 22) / 1000;
        return {
          bytes: [0, 1023, 1536, 5.7 * 1024 ** 3].map(f.bytes),
          duration: [4.2, 65, 3700, Infinity].map(f.duration),
          ago: [ago(2026, 11, 22, 11, 59, 40), ago(2026, 11, 22, 11, 55), ago(2026, 11, 22, 3), ago(2026, 11, 21, 23), ago(2026, 11, 19)],
          speed: [at(0, 0), at(1, 1000), at(2, 3000), ...[3, 4, 5, 6, 7].map((t) => at(t, 3000)), at(8, 0)],
          today: f.today([{ at: midnight - 1, bytes: 1 }, { at: midnight, bytes: 10 }, { at: midnight + 5, bytes: 100 }], noon),
        };
      })()`);
      assert.deepEqual(result.bytes, ["0 B", "1023 B", "1.5 KiB", "5.7 GiB"]);
      assert.deepEqual(result.duration, ["5s", "1m 5s", "1h 1m", ""]);
      assert.deepEqual(result.ago, ["Just now", "5m ago", "Today", "Yesterday", "3 days ago"]);
      // Over the last 5 seconds; a stall brings it to 0, and so does starting over.
      assert.deepEqual(result.speed, [null, 1000, 1500, 1000, 750, 600, 400, 0, 0]);
      assert.equal(result.today, 110);
    }));

  test("buttons stay reachable at the smallest size", () =>
    onPage(EACH, { width: 900, height: 600 }, async (page) => {
      await page.until(row(7));
      const outside = await page.run(`[...document.querySelectorAll("#rows [data-id='7'] button, header button, nav button")].filter((b) => {
        const box = b.getBoundingClientRect();
        const top = document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2);
        return box.right > innerWidth || !(b === top || b.contains(top));
      }).map((b) => b.ariaLabel || b.textContent)`);
      assert.deepEqual(outside, []);
      assert.equal(await page.run(`document.documentElement.scrollWidth`), 900);
      assert.equal(await page.run(`document.querySelector('[data-filter="Videos"]').title`), "Videos");
    }));

  test("keyboard focus survives updates", () =>
    onPage([item(1), item(2)], {}, async (page) => {
      await page.until(row(1));
      await page.run(`${row(1)}.querySelector(".main").focus()`);
      await page.send("queue", queue([item(1, { bytes: 50 * MIB }), item(2), item(3)]));
      assert.equal(await page.run(`document.activeElement === ${row(1)}.querySelector(".main")`), true);
    }));

  for (const dark of [false, true]) {
    test(`text is easy to read in ${dark ? "dark" : "light"}`, () =>
      onPage(EACH, { dark }, async (page) => {
        await page.until(row(7));
        assert.deepEqual(await page.run(LOW_CONTRAST), []);
      }));
  }

  test("five thousand downloads", () => {
    const many = Array.from({ length: 5000 }, (_, i) => item(i + 1, { shown: i % 2 ? "Completed" : "Waiting" }));
    return onPage([], {}, async (page) => {
      await page.until(`document.getElementById("empty").checkVisibility()`);
      const start = Date.now();
      await page.send("queue", queue(many));
      assert.equal(await page.run(`${names}.length`), 500);
      assert.ok(Date.now() - start < 2000, `took ${Date.now() - start} ms`);
      assert.equal(await page.run(text('[data-filter="All"] .count')), "5000");
      await page.run(`document.getElementById("more").click()`);
      assert.equal(await page.run(`${names}.length`), 1000);
      assert.equal(await page.run(`${names}[999]`), "file-4001.iso");
    });
  });

  test("the window's buttons work", () =>
    onPage([], {}, async (page) => {
      for (const id of ["minimize", "maximize", "close"]) await page.run(`document.getElementById("${id}").click()`);
      const calls = await page.run(`window.fake.calls.map(([name]) => name)`);
      assert.deepEqual(calls.filter((name) => ["minimize", "toggleMaximize", "close"].includes(name)), ["minimize", "toggleMaximize", "close"]);
    }));
});
