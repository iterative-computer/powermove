// Run against the local preview with AERO_DEMO_PORT=47832.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

const origin = "http://127.0.0.1:47832";
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM,
  headless: true,
});
try {
  const page = await browser.newPage({
    viewport: { width: 1440, height: 854 },
  });
  const errors = [];
  page.on("pageerror", (e) => {
    errors.push(String(e));
    console.error(e.message);
  });
  page.on("console", (m) => {
    if (m.type() === "error") {
      errors.push(m.text().slice(0, 200));
      console.error(m.text().slice(0, 200));
    }
  });
  page.setDefaultTimeout(5500);
  const click = (selector) => page.locator(selector).first().click();
  const send = async (selector, text) => {
    await page.fill(selector, text);
    await page.press(selector, "Enter");
  };
  const initial = await (await page.request.get(origin + "/state")).json();
  await page.goto(origin + "/owner");
  await page.locator("[role=tab][aria-selected=true]").waitFor();
  const link = await page
    .getByText("Revision preview", { exact: true })
    .getAttribute("href");
  assert.equal(link, "/launch-film/revisions");
  errors.length = 0;
  await page.goto(origin + link);
  await page.waitForSelector(".revision .open");
  await page.evaluate(() => document.fonts.ready);
  await page.screenshot({ path: "/tmp/review-main.png" });
  await click(".revision .open");
  await page.waitForSelector("#reviewPop[open]");
  assert(await page.locator("#popResolve").isVisible());
  assert(
    await page
      .locator("#clipView")
      .evaluate(
        (el) => Math.abs(el.offsetWidth / el.offsetHeight - 16 / 9) < 0.03,
      ),
  );
  await page.waitForFunction(
    () => document.querySelector("#clipAudio").currentTime > 3.2,
  );
  await page.waitForFunction(
    () => document.querySelector("#clipAudio").currentTime < 3.15,
  );
  await click("#clipPlay");
  await click("#popBase");
  assert.equal(
    await page.locator("#popBase").getAttribute("aria-pressed"),
    "true",
  );
  await click("#popNew");
  await page.screenshot({ path: "/tmp/review-pop.png" });
  await send("#popText", "Keep the downbeat");
  await page.locator("#popReplies").getByText("Keep the downbeat").waitFor();
  await click("#popResolve");
  await page.getByRole("heading", { name: "Shrink release date" }).waitFor();
  await click("#popUndo");
  await click("#popDeny");
  await click("#popClose");
  await page.keyboard.press("c");
  assert(
    await page
      .locator("#draft")
      .evaluate((el) => el === document.activeElement),
  );
  await send("#draft", "Keep this shot <please>");
  await click(".plainNote .jump");
  await send(".plainNote textarea", "Agreed");
  await page.getByText("Agreed", { exact: true }).waitFor();
  await send("#draft", "Make the title blue");
  await send("#draft", "A little bigger");
  await page
    .locator("#messages")
    .getByText("116 px", { exact: false })
    .waitFor();
  await page.screenshot({ path: "/tmp/review-agent.png" });
  await click("#undoStep");
  await click("#post");
  await page.locator(".swatch").first().waitFor();
  await click("#share");
  const [download] = await Promise.all([
    page.waitForEvent("download"),
    click("#save"),
  ]);
  const path = (await download.path()) + ".html";
  await download.saveAs(path);
  const html = await readFile(path, "utf8");
  assert(!html.includes("A little bigger"));
  await page.goto(pathToFileURL(path).href);
  await page.locator(".plainNote").waitFor();
  await page.selectOption("#filter", "denied");
  await click(".revision .open");
  await page.locator("#popReplies").getByText("Keep the downbeat").waitFor();
  await click("#popReopen");
  await page.selectOption("#filter", "open");
  await page.setViewportSize({ width: 390, height: 844 });
  await click(".revision .open");
  await page.waitForSelector("#reviewPop[open]");
  assert(await page.locator("#popResolve").isVisible());
  assert(
    await page
      .locator("#clipView")
      .evaluate(
        (el) => Math.abs(el.offsetWidth / el.offsetHeight - 16 / 9) < 0.03,
      ),
  );
  await page.screenshot({ path: "/tmp/review-mobile.png" });
  assert(
    await page.evaluate(
      () =>
        document.documentElement.scrollWidth <= innerWidth &&
        document.querySelector("#reviewPop").scrollWidth <= innerWidth,
    ),
  );
  await click("#popClose");
  assert.equal(
    (await (await page.request.get(origin + "/state")).json()).revision,
    initial.revision,
  );
  assert.deepEqual(errors, []);
  console.log(
    "Revision review, private drafts, offline copies and mobile checks passed.",
  );
} finally {
  await browser.close();
}
