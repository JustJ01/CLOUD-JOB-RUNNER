import { readFileSync } from "node:fs";
import { chromium } from "playwright-core";
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";

const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM_PATH || undefined,
});
const errors = [];
await mkdir("test-results", { recursive: true });
try {
  for (const offline of process.argv.includes("--offline")
    ? [true]
    : [true, false]) {
    const page = await browser.newPage({
      viewport: { width: 1440, height: 960 },
    });
    page.on("pageerror", (e) => {
      console.error(e);
      errors.push(e.message);
    });
    page.setDefaultTimeout(15000);
    if (offline) await page.context().setOffline(true);
    const base = offline
      ? new URL("../dist/showcase/index.html", import.meta.url).href
      : "http://127.0.0.1:8080/";
    const key = offline
      ? ""
      : process.env.CJR_API_KEY ||
        readFileSync(new URL("../../.local/api-keys", import.meta.url), "utf8")
          .split(/\r?\n/)[0]
          .split("=")[1];
    await page.goto(base);
    if (!offline) {
      await page.locator("#token").fill(key);
      await page.locator("#unlock button").click();
    }
    const name = offline ? "recorded" : "live";
    await page.locator("#run:enabled").waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.locator("#run").click();
    await page.locator("#status .COMPLETED").waitFor();
    await page.locator("#run:enabled").waitFor();
    assert.match(await page.locator("#output").textContent(), /0, 1, 1, 2, 3/);
    await page.screenshot({
      path: "test-results/" + name + ".png",
      fullPage: true,
    });
    await page.locator("#latest tr[data-job]").first().click();
    await page.locator("#json").waitFor();
    await page.keyboard.press("Escape");
    await page.locator('nav a[href="#history"]').click();
    await page.locator("#all tbody tr").first().waitFor();
    await page.selectOption("#filter-language", "python");
    assert.ok((await page.locator("#all tbody tr").count()) > 0);
    await page.fill("#search", "invalid-id");
    await page.locator("#all .empty").waitFor();
    await page.locator('nav a[href="#system"]').click();
    await page.locator('[data-node="2"]').click();
    await page.screenshot({
      path: "test-results/" + name + "-system.png",
      fullPage: true,
    });
    assert.match(await page.locator("#explainer").textContent(), /Redis|HIGH/);
    await page.locator('nav a[href="#playground"]').click();
    await page.locator("#theme").click();
    await page.waitForTimeout(220);
    await page.screenshot({
      path: "test-results/" + name + "-night.png",
      fullPage: true,
    });
    await page.locator("#theme").click();
    await page.setViewportSize({ width: 390, height: 844 });
    await page.waitForTimeout(300);
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth),
      390,
    );
    await page.screenshot({
      path: "test-results/" + name + "-mobile.png",
      fullPage: true,
    });
    await page.locator("#examples").click();
    await page.locator('[data-sample="4"]').click();
    await page.locator("#run").click();
    await page.locator("#run:enabled").waitFor();
    assert.match(
      await page.locator("#output").textContent(),
      /ZeroDivisionError/,
    );
    await page.locator(".seal-error:visible").waitFor();
    assert.equal(await page.locator(".seal-ok").isVisible(), false);
    {
      await page.setViewportSize({ width: 1280, height: 820 });
      await page.locator("#examples").click();
      await page.locator("#race").click();
      await page.locator("#begin-race").click();
      await page.waitForFunction(
        () => document.querySelectorAll(".race-line .COMPLETED").length === 4,
      );
      assert.match(
        await page.locator(".body").textContent(),
        /High → Medium → Low/,
      );
      await page.screenshot({ path: "test-results/" + name + "-race.png" });
    }

    await page.keyboard.press("Escape");
    if (!offline) {
      // Exercise the editor and keyboard shortcut with an HTML-looking string.
      await page.locator(".cm-content").click();
      await page.keyboard.press("Control+a");
      await page.keyboard.insertText('print("<b>text only</b>")');
      await page.selectOption("#priority", "LOW");
      await page.selectOption("#memory", "128");
      await page.keyboard.press("Control+Enter");
      await page.waitForFunction(() =>
        document
          .querySelector("#output")
          .textContent.includes("<b>text only</b>"),
      );
      assert.equal(await page.locator("#output b").count(), 0);
      await page.locator("#run:enabled").waitFor();
      await page.locator(".cm-content").click();
      await page.keyboard.press("Control+a");
      await page.keyboard.insertText("print(2*int(input()))");
      await page.locator("#inputs").click();
      await page.check("#judge-on");
      await page.fill('#cases textarea[aria-label="Standard input"]', "21");
      await page.fill('#cases textarea[aria-label="Expected output"]', "42");
      await page.click("#apply-inputs");
      await page.click("#run");
      await page.waitForFunction(() =>
        document.querySelector("#output").textContent.includes("Accepted"),
      );
      await page.locator("#run:enabled").waitFor();
      await page.screenshot({ path: "test-results/judge.png" });
      for (const [language, match] of [
        ["java", "palindrome: true"],
        ["cpp", "1 2 4 7 9"],
        ["rust", "220"],
      ]) {
        await page.selectOption("#language", language);
        await page.locator("#run").click();
        await page.locator("#run:enabled").waitFor();
        assert.ok(
          (await page.locator("#output").textContent()).includes(match),
          language,
        );
      }
      // Hold the worker briefly so the second job can be cancelled via the UI.
      const submit = async (code) =>
        (
          await page.request.post(base + "jobs", {
            headers: { "X-API-Key": key },
            data: { language: "python", code },
          })
        ).json();
      const blocker = await submit("import time; time.sleep(3)");
      await page.waitForFunction(
        async (id) =>
          (
            await (
              await fetch("/jobs/" + id, {
                headers: { "X-API-Key": sessionStorage.getItem("cjr:key") },
              })
            ).json()
          ).status === "RUNNING",
        blocker.job_id,
      );
      const queued = await submit('print("should not execute")');
      await page.reload();
      await page
        .locator('[data-job="' + queued.job_id + '"] button')
        .first()
        .click();
      await page.locator("#cancel").click();
      await page.locator("dialog .CANCELLED").waitFor();
      await page.keyboard.press("Escape");
    }
    await page.locator("#examples").click();
    await page.locator('[data-sample="6"]').click();
    await page.click("#run");
    await page.locator("#run:enabled").waitFor();
    await page.locator(".case-link").click();
    await page.locator(".judge-report .difference").waitFor();
    assert.match(await page.textContent(".difference"), /line 1, column 1/);
    assert.equal(await page.locator(".judge-report details").count(), 3);
    assert.equal(
      await page.textContent(".judge-report details:last-child strong"),
      "Skipped",
    );
    assert.deepEqual(
      await page.locator(".judge-report details[open] pre").allTextContents(),
      ["-5", "-10", "10\n"],
    );
    await page.screenshot({ path: "test-results/" + name + "-comparison.png" });
    const judgeId = await page.locator("#dialog .mono").first().textContent();
    await page.keyboard.press("Escape");
    await page.locator('nav a[href="#history"]').click();
    await page.reload();
    await page.locator("#all tbody tr").first().waitFor();
    if (!offline) {
      // In a populated lab, prove search can reach a job beyond the original 100-row window.
      const [older] = await (
        await page.request.get(base + "jobs?offset=100&limit=1", {
          headers: { "X-API-Key": key },
        })
      ).json();
      if (older) {
        await page.fill("#search", older.job_id);
        await page
          .locator('#all tr[data-job="' + older.job_id + '"]')
          .waitFor();
        await page.fill("#search", "");
        console.log("History search beyond first 100 passed");
      }
    }
    await page.selectOption("#filter-verdict", "Wrong Answer");
    await page.fill("#search", judgeId);
    await page.waitForFunction(
      (id) =>
        document.querySelectorAll("#all tbody tr").length === 1 &&
        document.querySelector("#all tbody tr")?.dataset.job === id,
      judgeId,
    );
    const [download] = await Promise.all([
      page.waitForEvent("download"),
      page.click("#export"),
    ]);
    const csv = readFileSync(await download.path(), "utf8");
    assert.match(csv, /Wrong Answer/);
    assert.equal(csv.split("\r\n").length, 2);
    await page.locator("#all tbody button").first().click();
    await page.click("#load-source");
    await page.locator("#playground:visible").waitFor();
    assert.match(await page.locator(".cm-content").textContent(), /abs/);
    if (!offline) {
      await page.click("#inputs");
      assert.equal(await page.locator("#cases .case").count(), 3);
      assert.equal(
        await page
          .locator("#cases .case:nth-child(2) textarea")
          .last()
          .inputValue(),
        "-10",
      );
      await page.click("#apply-inputs");
      await page.locator(".cm-content").click();
      await page.keyboard.press("Control+a");
      await page.keyboard.insertText("print(2 * int(input()))");
      await page.click("#run");
      await page.locator("#run:enabled").waitFor();
      await page.locator(".case-link").click();
      await page.getByText("Test cases · 3 of 3 passed").waitFor();
      await page.keyboard.press("Escape");
    }
    await page.locator('nav a[href="#workers"]').click();
    if (!offline) {
      await page.click("#send-load");
      await page.getByText("4 of 4 submitted").waitFor();
      await page.locator(".interval.active").first().waitFor();
      await page.click("#pause-live");
      await page.locator(".interval.active").first().click();
      await page.locator("dialog[open] .summary").waitFor();
      await page.keyboard.press("Escape");
      await page.click("#saved-mode");
    } else {
      assert.equal(await page.locator("#send-load").isVisible(), false);
    }
    for (const workers of [1, 2, 4]) {
      await page.click('[data-scale="' + workers + '"]');
      assert.equal(await page.locator(".worker-name").count(), workers);
      await page.locator(".interval.done").first().click();
      assert.match(await page.textContent("#focus-job"), /Queued/);
    }
    await page.screenshot({
      path: "test-results/" + name + "-workers.png",
      fullPage: true,
    });
    await page.click("#replay-load");
    await page.waitForFunction(
      () => Number(document.querySelector("#cursor").value) > 30000,
    );
    await page.click("#replay-load");
    await page.locator("#cursor").press("End");
    assert.match(
      await page.textContent("#track-summary"),
      /300 of 300 completed/,
    );
    await page.locator("#cursor").press("Home");
    assert.match(
      await page.textContent("#track-summary"),
      /^0 of 300 completed/,
    );
    await page.locator("#cursor").press("End");
    await page.click("#crash-play");
    await page
      .getByText(/s · Completed/)
      .first()
      .waitFor({ timeout: 22000 });
    await page.setViewportSize({ width: 360, height: 780 });
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth),
      360,
    );
    await page.screenshot({
      path: "test-results/" + name + "-mobile-workers.png",
      fullPage: true,
    });
    console.log(name, "passed");
    await page.close();
  }
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
