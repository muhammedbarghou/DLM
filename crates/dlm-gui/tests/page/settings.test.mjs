import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";

import { LOW_CONTRAST, startBrowser } from "./browser.mjs";

const SETTINGS = {
  folder: "/home/you/Downloads",
  parallel: 3,
  segments: 4,
  limit: "5M",
  fixed_parallel: false,
  fixed_limit: false,
  autostart: { state: "On" },
  browsers: [
    { name: "Brave-Browser", setup: "Done" },
    { name: "chromium", setup: "Again" },
    { name: "google-chrome", setup: "Missing" },
  ],
  extension: "/data/extension",
};

let browser;
before(async () => (browser = await startBrowser()));
after(() => browser.close());

/** Opens Settings with `changes` to `SETTINGS`. */
async function inSettings(changes, check, options = {}) {
  const settings = { ...SETTINGS, ...changes };
  const page = await browser.open({ ...options, replies: { queue: { items: [], recent: [] }, version: "1", settings, ...options.replies } });
  try {
    await page.until(`window.fake.calls.some(([name]) => name === "start_queue")`);
    await page.run(`document.getElementById("settings").click()`);
    await page.until(`document.getElementById("settings-page").checkVisibility() && ${field("folder")}.value`);
    await page.run(`window.fake.calls.length = 0`);
    await check(page);
    assert.deepEqual(page.problems, []);
  } finally {
    await page.close();
  }
}

const field = (name) => `document.querySelector('#settings-page [name="${name}"]')`;
const changes = `window.fake.calls.filter(([name]) => name !== "settings")`;
const error = (name) => `(() => { const e = document.querySelector('#settings-page [data-for="${name}"]'); return e.checkVisibility() ? e.textContent : null; })()`;

/** Types `text` over what is in the field. */
async function type(page, name, text) {
  await page.run(`${field(name)}.focus(); ${field(name)}.select()`);
  await page.type(text);
}

describe("settings", { concurrency: 4 }, () => {
  test("shows what is set, and a filter leads back to the list", () =>
    inSettings({}, async (page) => {
      const values = await page.run(`["folder", "parallel", "segments", "limit"].map((n) => document.querySelector('#settings-page [name="' + n + '"]').value)`);
      assert.deepEqual(values, ["/home/you/Downloads", "3", "4", "5"]);
      assert.deepEqual(await page.run(`[${field("limited")}.checked, ${field("autostart")}.checked]`), [true, true]);
      assert.equal(await page.run(`document.getElementById("scroll").checkVisibility()`), false);
      const current = `[...document.querySelectorAll("nav [aria-current=true]")].map((b) => b.id || b.dataset.filter)`;
      assert.deepEqual(await page.run(current), ["settings"]);
      await page.run(`document.querySelector('[data-filter="Paused"]').click()`);
      assert.equal(await page.run(`document.getElementById("settings-page").checkVisibility()`), false);
      assert.equal(await page.run(`document.getElementById("scroll").checkVisibility()`), true);
      assert.deepEqual(await page.run(current), ["Paused"]);
    }));

  test("a link added here leads to the list, where it can be seen", () =>
    inSettings({}, async (page) => {
      await page.run(`document.querySelector('[data-filter="Failed"]').click(); document.getElementById("settings").click()`);
      await page.run(`document.getElementById("link").value = "https://x.test/a"; document.querySelector("#add .primary").click()`);
      await page.until(`document.getElementById("scroll").checkVisibility()`);
      assert.equal(await page.run(`document.querySelector("nav [aria-current=true]").dataset.filter`), "All");
    }, { replies: { add: 1 } }));

  test("saves the limit once, when editing ends", () =>
    inSettings({}, async (page) => {
      await type(page, "limit", "1");
      await page.type("2");
      assert.deepEqual(await page.run(changes), []);
      await page.press("Enter");
      await page.until(`${changes}.length > 0`);
      await page.run(`${field("limit")}.blur()`);
      await page.run(`new Promise((r) => setTimeout(r, 100))`);
      assert.deepEqual(await page.run(changes), [["change_setting", { setting: { speed_limit: "12M" } }]]);
    }));

  test("saving one field doesn't disturb typing in the next", () =>
    inSettings({}, async (page) => {
      await page.run(`window.fakeDelay = 200`);
      await type(page, "parallel", "7");
      await type(page, "segments", "1"); // leaves the first field, which is saved
      await page.run(`new Promise((r) => setTimeout(r, 600))`); // the answers come
      await page.type("6");
      assert.equal(await page.run(`${field("segments")}.value`), "16");
      await page.press("Enter");
      await page.until(`${changes}.length === 2`);
      const sent = (await page.run(changes)).map(([, { setting }]) => setting);
      assert.deepEqual(sent, [{ parallel_downloads: 7 }, { segments: 16 }]);
    }));

  test("every field sends its own setting", () =>
    inSettings({}, async (page) => {
      const cases = [
        ["folder", "/data", { download_dir: "/data" }],
        ["parallel", "8", { parallel_downloads: 8 }],
        ["segments", "16", { segments: 16 }],
        ["limit", "500k", { speed_limit: "500K" }],
      ];
      for (const [name, text, setting] of cases) {
        await page.run(`window.fake.calls.length = 0`);
        await type(page, name, text);
        await page.press("Enter");
        await page.until(`${changes}.length > 0`);
        assert.deepEqual(await page.run(changes), [["change_setting", { setting }]]);
      }
    }));

  test("the limit's switch", () =>
    inSettings({}, async (page) => {
      // As Rust would answer afterwards.
      await page.run(`window.fakeReplies.settings.limit = null; ${field("limited")}.click()`);
      await page.until(`window.fake.calls.length === 2 && !${field("limited")}.checked`);
      assert.equal(await page.run(`${field("limit")}.value`), "5", "kept for the next time");
      await page.run(`window.fakeReplies.settings.limit = "5M"; ${field("limited")}.click()`);
      await page.until(`${changes}.length === 2`);
      const sent = (await page.run(changes)).map(([, { setting }]) => setting);
      assert.deepEqual(sent, [{ speed_limit: null }, { speed_limit: "5M" }]);
    }));

  test("without a limit, a number is only kept for later", () =>
    inSettings({ limit: null }, async (page) => {
      assert.equal(await page.run(`${field("limited")}.checked`), false);
      await type(page, "limit", "7");
      await page.press("Enter");
      await page.run(`new Promise((r) => setTimeout(r, 100))`);
      assert.deepEqual(await page.run(changes), []);
      await page.run(`${field("limited")}.click()`);
      await page.until(`${changes}.length === 1`);
      assert.deepEqual((await page.run(changes))[0][1], { setting: { speed_limit: "7M" } });
    }));

  test("a limit that isn't whole MiB stays as it is", () =>
    inSettings({ limit: "500K" }, async (page) => {
      assert.equal(await page.run(`${field("limit")}.value`), "500K");
      await page.run(`${field("limit")}.focus(); ${field("limit")}.blur()`);
      assert.deepEqual(await page.run(changes), []);
    }));

  test("a bad value says why, and the old one comes back", () =>
    inSettings({}, async (page) => {
      await page.run(`window.fakeReplies.change_setting = { error: "1 to 8" }`);
      await type(page, "parallel", "99");
      await page.press("Enter");
      await page.until(error("parallel"));
      assert.equal(await page.run(error("parallel")), "1 to 8");
      assert.equal(await page.run(`${field("parallel")}.value`), "3");
      assert.equal(await page.run(error("segments")), null);
      await page.run(`window.fakeReplies.change_setting = null`);
      await type(page, "parallel", "2");
      await page.press("Enter");
      await page.until(`${error("parallel")} === null`);
    }));

  test("a setting fixed by the daemon's options is locked and says why", () =>
    inSettings({ fixed_limit: true, fixed_parallel: true }, async (page) => {
      assert.deepEqual(await page.run(`["limit", "limited", "parallel", "segments"].map((n) => document.querySelector('#settings-page [name="' + n + '"]').disabled)`), [true, true, true, false]);
      const hints = await page.run(`[...document.querySelectorAll("#settings-page .fixed")].filter((e) => e.checkVisibility()).map((e) => e.textContent)`);
      assert.equal(hints.length, 2);
      assert.match(hints[0], /when the daemon was started/);
    }));

  test("the folder can be chosen", () =>
    inSettings({}, async (page) => {
      await page.run(`document.querySelector("#settings-page .choose").click()`);
      await page.until(`${changes}.length === 2`);
      assert.deepEqual((await page.run(changes))[1], ["change_setting", { setting: { download_dir: "/data/isos" } }]);
    }, { replies: { choose_folder: "/data/isos" } }));

  test("start with the computer", () =>
    inSettings({}, async (page) => {
      await page.run(`${field("autostart")}.click()`);
      await page.until(`${changes}.length === 1`);
      assert.deepEqual(await page.run(changes), [["set_autostart", { on: false }]]);
    }));

  test("a service with a missing dlm can be repaired", () =>
    inSettings({ autostart: { state: "Broken", dlm: "/old/dlm" } }, async (page) => {
      assert.match(await page.run(`document.getElementById("settings-page").textContent`), /Points to a missing dlm: \/old\/dlm/);
      await page.run(`document.querySelector("#settings-page .repair").click()`);
      await page.until(`${changes}.length === 1`);
      assert.deepEqual(await page.run(changes), [["repair_service", {}]]);
    }));

  test("browsers: their state, and the steps after setting up", () =>
    inSettings({}, async (page) => {
      const list = await page.run(`[...document.querySelectorAll("#settings-page .browser")].map((e) => [...e.children].map((c) => c.textContent))`);
      assert.deepEqual(list, [["Brave-Browser", "Set up"], ["chromium", "Set up again"], ["google-chrome", "Not set up"]]);
      const steps = `document.querySelector("#settings-page .steps")`;
      assert.equal(await page.run(`${steps}.checkVisibility()`), false);
      await page.run(`document.querySelector("#settings-page .set-up").click()`);
      await page.until(`${steps}.checkVisibility()`);
      assert.match(await page.run(`${steps}.textContent`), /Load unpacked.*\/data\/extension/s);
      assert.deepEqual(await page.run(changes), [["set_up_browsers", {}]]);
    }));

  test("no browser and a failed set-up", () =>
    inSettings({ browsers: [] }, async (page) => {
      assert.match(await page.run(`document.getElementById("settings-page").textContent`), /No Brave, Chrome or Chromium found/);
      await page.run(`document.querySelector("#settings-page .set-up").click()`);
      await page.until(error("browsers"));
      assert.equal(await page.run(error("browsers")), "found no Brave");
    }, { replies: { set_up_browsers: { error: "found no Brave" } } }));

  test("the theme: changes at once and survives a reload", () =>
    inSettings({}, async (page) => {
      const back = `getComputedStyle(document.querySelector(".window")).backgroundColor`;
      const light = await page.run(back);
      const choose = (value) => page.run(`document.querySelector('[name="theme"][value="${value}"]').click()`);
      assert.equal(await page.run(`document.querySelector('[name="theme"]:checked').value`), "system");
      await choose("dark");
      const dark = await page.run(back);
      assert.notEqual(dark, light);
      // The old page looks the same and lives on for a moment: tell them apart.
      await page.run(`window.isOldPage = true; location.reload()`).catch(() => {});
      await page.until(`!window.isOldPage && document.readyState === "complete" && document.querySelector('[name="theme"]:checked')?.value === "dark"`);
      assert.equal(await page.run(back), dark);
      await choose("system");
      assert.equal(await page.run(back), light);
    }));

  test("a broken config says why", async () => {
    const page = await browser.open({ replies: { queue: { items: [], recent: [] }, version: "1", settings: { error: "config.toml: mistake" } } });
    await page.run(`document.getElementById("settings").click()`);
    await page.until(`document.getElementById("settings-error").checkVisibility()`);
    assert.equal(await page.run(`document.getElementById("settings-error").textContent`), "config.toml: mistake");
    await page.close();
  });

  for (const dark of [false, true]) {
    test(`is easy to read and fits in ${dark ? "dark" : "light"}`, () =>
      inSettings({ fixed_parallel: true, autostart: { state: "Broken", dlm: "/old/dlm" } }, async (page) => {
        assert.deepEqual(await page.run(LOW_CONTRAST), []);
        assert.equal(await page.run(`document.documentElement.scrollWidth`), 900);
        const unnamed = await page.run(`[...document.querySelectorAll("#settings-page input")].filter((i) => !i.ariaLabel && !i.closest("label")).map((i) => i.name)`);
        assert.deepEqual(unnamed, []);
      }, { dark, width: 900, height: 600 }));
  }
});
