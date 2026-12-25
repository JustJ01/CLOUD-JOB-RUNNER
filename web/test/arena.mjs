import assert from "node:assert/strict";
import { readFile, mkdir } from "node:fs/promises";
import { chromium } from "playwright-core";
const offline = process.argv.includes("--offline");
const keys = offline
  ? {}
  : Object.fromEntries(
      (
        await readFile(
          new URL("../../.local/api-keys", import.meta.url),
          "utf8",
        )
      )
        .trim()
        .split(/\r?\n/)
        .map((l) => l.split("=")),
    );
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH || undefined,
});
const problems = [];
const url = offline
  ? new URL("../dist/showcase/index.html", import.meta.url).href
  : "http://127.0.0.1:8080/";
const name = offline ? "offline" : "live";
async function pageFor(user, link) {
  const page = await browser.newPage({
    viewport: { width: 1360, height: 880 },
  });
  page.setDefaultTimeout(60000);
  if (offline) await page.context().setOffline(true);
  page.on("pageerror", (err) => {
    console.error(err);
    problems.push(err.message);
  });
  await page.goto(link);
  if (!offline) {
    await page.fill("#token", keys[user]);
    await page.click("#unlock button");
    await page.locator("#access").waitFor({ state: "hidden" });
  }
  await page.evaluate(() => document.fonts.ready);
  return page;
}

try {
  await mkdir("test-results", { recursive: true });
  const p = await pageFor("demo", url);
  const choose = async (id) => {
    await p.click('[data-game="' + id + '"]');
    await p.locator('[data-game="' + id + '"][aria-pressed=true]').waitFor();
  };
  const start = async () => {
    await p.click("#arena-run");
    await p.waitForFunction(
      () =>
        ["Recorded", "Finished", "Check run"].includes(
          document.querySelector("#arena-state").textContent,
        ),
      null,
      { timeout: offline ? 60000 : 240000 },
    );
    if ((await p.textContent("#arena-state")) === "Check run")
      throw Error(await p.textContent("#arena-output"));
  };
  const snap = async (key) =>
    p.screenshot({
      path: "test-results/" + name + "-" + key + ".png",
      fullPage: true,
    });
  await p.click('nav a[href="#arena"]');
  await p.locator("#arena-editor .cm-content").waitFor();
  for (const key of ["reference", "generator", "fast"])
    await p.click('[data-file="' + key + '"]');
  await start();
  assert.match(await p.textContent("#arena-output"), /Counterexample found/);
  assert.equal(
    (await p.locator(".result-block pre").first().textContent()).trim(),
    "-6",
  );
  await snap("stress");
  await choose("battle");
  if (offline) {
    await start();
    assert.match(await p.textContent("#arena-output"), /Opponent won/);
  } else {
    await p.selectOption("#battle-problem", "pairs");
    assert.equal(await p.textContent("#task-title"), "Zero pairs");
    await p.selectOption("#battle-problem", "climb");
    assert.equal(await p.textContent("#task-title"), "Uphill run");
    await p.selectOption("#battle-problem", "peak");
    await p.click("#arena-run");
    await p.locator("#room-link:visible").waitFor();
    const link = await p.inputValue("#room-link");
    assert.match(
      link,
      /^http:\/\/127\.0\.0\.1:8080\/#arena\/battle\/[0-9a-f-]{36}$/,
    );
    const peer = await pageFor("guest", link);
    await p.getByText("Race in progress").waitFor();
    await peer.getByText("Race in progress").waitFor();
    await p.click("#arena-run");
    await peer.getByText(/Wrong Answer · 3\/5/).waitFor();
    await peer.locator("#arena-editor .cm-content").click();
    await peer.keyboard.press("Control+a");
    await peer.keyboard.insertText(
      "a=list(map(int,input().split()))\nprint(max(sum(a[i:j]) for i in range(len(a)) for j in range(i+1,len(a)+1)))",
    );
    await peer.click("#arena-run");
    await p.getByText("Opponent won").waitFor();
    await peer.getByText("You won").waitFor();
    assert.equal(await p.locator("#arena-run").isDisabled(), true);
    await peer.close();
  }
  await snap("battle");
  await choose("growth");
  await start();
  assert.equal(await p.locator(".point-grid strong").count(), 5);
  await snap("growth");
  await choose("race");
  await start();
  assert.equal(await p.locator(".lab-track").count(), 4);
  const result = await p.textContent("#arena-output");
  assert.equal(result.match(/MiB/g)?.length, 4, result);
  assert.doesNotMatch(result, /Wrong answer|Failed/);
  await snap("race");
  if (!offline) {
    await choose("stress");
    await p.click("#arena-run");
    await p.getByRole("button", { name: "Stop", exact: true }).waitFor();
    await p.click("#arena-run");
    await p.waitForFunction(
      () => document.querySelector("#arena-state").textContent === "Stopped",
    );
    assert.equal(await p.textContent("#arena-state"), "Stopped");
  }
  for (const width of [360, 390, 768, 970, 1100]) {
    await p.setViewportSize({ width, height: 850 });
    for (const id of ["battle", "stress", "growth", "race"]) {
      await choose(id);
      await p.waitForTimeout(70);
      assert.equal(
        await p.evaluate(() => document.documentElement.scrollWidth),
        width,
        id + " width " + width,
      );
    }
    if (width === 360) await snap("compact");
  }
  assert.deepEqual(problems, []);
  console.log(name + " · all four tools and five viewport sizes passed");
} finally {
  await browser.close();
}
