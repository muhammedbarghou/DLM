import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";

import { LOW_CONTRAST, startBrowser } from "./browser.mjs";

let browser;
before(async () => (browser = await startBrowser()));
after(() => browser.close());

/** Runs `check` on a page whose window has `problem`, then looks for errors. */
async function withProblem(problem, replies, check) {
  const page = await browser.open({ replies: { queue: { items: [], recent: [] }, version: "1", problem, ...replies } });
  try {
    await check(page);
    assert.deepEqual(page.problems, []);
  } finally {
    await page.close();
  }
}

const isShown = `document.getElementById("problem").checkVisibility()`;
const text = `document.getElementById("problem-text").textContent`;
const button = `document.getElementById("problem-button")`;
const buttonText = `(${button}.checkVisibility() ? ${button}.textContent : null)`;
const calls = `window.fake.calls.map(([name]) => name).filter((name) => /queue$|daemon|dlm/.test(name) && name !== "queue")`;

describe("problem", { concurrency: 4 }, () => {
  test("no bar when all is well, and downloads are started at once", () =>
    withProblem(null, {}, async (page) => {
      await page.until(`${calls}.includes("start_queue")`);
      assert.equal(await page.run(isShown), false);
    }));

  test("stopped: says why, and Start tries again", () =>
    withProblem({ kind: "Stopped" }, { start_queue: { error: "bad config" } }, async (page) => {
      await page.until(isShown);
      assert.equal(await page.run(text), "Downloads aren't running: bad config");
      assert.equal(await page.run(buttonText), "Start");
      await page.run(`window.fakeReplies.start_queue = null; ${button}.click()`);
      await page.until(`${calls}.length === 2`);
      // Started: the watcher then says that all is well.
      await page.send("problem", null);
      assert.equal(await page.run(isShown), false);
      // A later stop has its own reason, not the old one.
      await page.send("problem", { kind: "Stopped" });
      assert.equal(await page.run(text), "Downloads aren't running.");
    }));

  test("the bar waits while downloads are being started", () =>
    withProblem({ kind: "Stopped" }, {}, async (page) => {
      const shown = await page.run(`(async () => {
        const bar = await import("/problem.js");
        let finish;
        const done = bar.fix("Starting…", () => new Promise((r) => (finish = r)));
        bar.show({ kind: "Stopped" });
        const during = [${isShown} && ${text}, ${button}.disabled];
        finish();
        await done;
        return [during, ${button}.disabled];
      })()`);
      assert.deepEqual(shown, [["Starting…", true], false]);
    }));

  test("no false alarm between starting and the first good news", () =>
    withProblem({ kind: "Stopped" }, {}, async (page) => {
      await page.until(`${calls}.length === 1`);
      // Started, but the watcher hasn't looked again yet.
      await page.run(`new Promise((r) => setTimeout(r, 200))`);
      assert.equal(await page.run(text), "Starting…");
      await page.send("problem", null);
      assert.equal(await page.run(isShown), false);
    }));

  test("a reason from long ago isn't blamed for a new problem", () =>
    withProblem(null, { start_queue: { error: "bad config" } }, async (page) => {
      await page.until(`${calls}.length === 1`);
      await page.run(`(() => { const later = Date.now() + 60_000; Date.now = () => later; })()`);
      await page.send("problem", { kind: "Stopped" });
      assert.equal(await page.run(text), "Downloads aren't running.");
    }));

  const cases = [
    [{ kind: "InTerminal" }, /run in a terminal/, null, null],
    [{ kind: "Unreadable", text: "state file problem: <b>x</b>" }, /^state file problem: <b>x<\/b>$/, null, null],
    [{ kind: "OldDaemon", fix: { how: "Restart" } }, /older dlm is running/, "Restart", "restart_daemon"],
    [{ kind: "OldDaemon", fix: { how: "UseThisDlm", instead_of: "/old/dlm" } }, /\/old\/dlm/, "Use the new dlm", "use_this_dlm"],
    [{ kind: "OldDaemon", fix: { how: "StopIt" } }, /pkill -f "dlm daemon"/, null, null],
    [{ kind: "OldDaemon", fix: { how: "EditService", file: "/x/dlm.service" } }, /change it there: \/x\/dlm\.service/, "Restart", "restart_daemon"],
    [{ kind: "NewerDaemon" }, /updated.*Close this window and open it again/, null, null],
  ];
  for (const [problem, expected, label, command] of cases) {
    test(`says and does the right thing: ${JSON.stringify(problem)}`, () =>
      withProblem(problem, {}, async (page) => {
        await page.until(isShown);
        assert.match(await page.run(text), expected);
        assert.equal(await page.run(buttonText), label);
        assert.deepEqual(await page.run(LOW_CONTRAST), []);
        if (!command) return;
        await page.run(`${button}.click()`);
        await page.until(`${calls}.includes("${command}")`);
      }));
  }
});
