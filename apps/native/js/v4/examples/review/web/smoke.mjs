import { chromium } from "playwright-core";
import assert from "node:assert/strict";
const origin = "http://127.0.0.1:47832";
assert.equal(
  (await (await fetch(origin + "/state")).json()).revision,
  0,
  "Use a fresh test profile",
);
const browser = await chromium.launch({
  executablePath: process.env.CHROMIUM,
  headless: true,
});
try {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 790 },
  });
  const errors = [];
  page.setDefaultTimeout(4000);
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => {
    if (m.type() === "error") console.log(m.text().slice(0, 160));
  });
  const click = async (a) => {
    await page
      .locator('[data-act="' + a + '"]')
      .first()
      .click();
    await page.waitForTimeout(125);
  };
  const snap = async (n) =>
    page.screenshot({ path: "/tmp/pm-aero-" + n + ".png" });
  const fill = async (id, v) => page.locator("#" + id).fill(v);
  try {
    await page.goto(origin + "/launch-film");
    await page.waitForSelector("#draft");
    await snap("web");
    await click("toggle-comments");
    assert.equal(await page.locator("aside").isVisible(), false);
    await click("toggle-comments");
    await page.waitForSelector("#draft");
    await click("tag:snare");
    assert.match(await page.locator(".prompt-ref").innerText(), /orb land/);
    await page.locator(".prompt-ref").click();
    assert.equal(await page.locator(".prompt-ref").count(), 0);
    await click("capture");
    await page.waitForSelector("#capture canvas");
    const drag = async (x, y, x2, y2) => {
      await page.mouse.move(x, y);
      await page.mouse.down();
      await page.mouse.move(x2, y2, { steps: 6 });
      await page.mouse.up();
    };
    await drag(142, 228, 650, 450);
    await drag(215, 241, 331, 370);
    await page.getByText("Clear", { exact: true }).click();
    await drag(291, 316, 360, 349);
    await snap("mark");
    await page.getByText("Attach", { exact: true }).click();
    await fill("draft", "Please check this frame.");
    await click("post");
    await page.waitForSelector("article img");
    const res = await page
      .locator("article img")
      .first()
      .evaluate((el) => [el.naturalWidth, el.naturalHeight]);
    assert.deepEqual(res, [508, 222]);
    await click("capture");
    await page.waitForSelector("#capture canvas");
    await page.mouse.click(200, 200);
    await page.keyboard.press("Escape");
    assert.equal(await page.locator("#capture").count(), 0);
    assert.equal(
      await page.locator("#draft").getAttribute("placeholder"),
      "Leave a comment",
    );
    await fill("draft", "Keep the beat");
    const [chooser] = await Promise.all([
      page.waitForEvent("filechooser"),
      click("plus"),
    ]);
    await chooser.setFiles(
      ["beat.txt", "remove.txt"].map((name) => ({
        name,
        mimeType: "text/plain",
        buffer: Buffer.from(name),
      })),
    );
    await click("remove-file:1");
    assert.equal(await page.locator("#draft").inputValue(), "Keep the beat");
    await click("post");
    const link = page.locator("article a.attachment").first();
    assert.equal(await link.innerText(), "beat.txt");
    const download = await page.request.get(
      origin + (await link.getAttribute("href")),
    );
    assert.equal(await download.text(), "beat.txt");
    assert.match(download.headers()["content-disposition"], /^attachment/);
    await fill("draft", "@Ti");
    await click("tag:Title");
    await fill("draft", "move this higher");
    await click("assist");
    await page.waitForSelector("#branch-comment");
    assert.equal(await page.locator("#message").count(), 0);
    await fill("branch-comment", "Raised title");
    await click("branch-comment");
    assert.equal(
      (await (await fetch(origin + "/state")).json()).notes.some(
        (n) => n.text === "Raised title",
      ),
      false,
    );
    await click("suggest");
    await page.goto(origin + "/owner#history");
    await page.waitForSelector('[data-act^="compare:"]');
    const key = await page
      .locator('[data-act^="compare:"]')
      .first()
      .getAttribute("data-act");
    await click(key);
    await page.getByText("Raised title", { exact: true }).first().waitFor();
    await fill("feedback", "Lower a little");
    await click("request");
    await click("edit:" + key.split(":")[1]);
    await fill("cut-title", "A NEW CUT");

    await click("suggest");
    await page.goto(origin + "/owner#devices");
    await page.waitForSelector("#device");
    await snap("devices");
    await click("compare:ipad");
    await snap("compare");
    assert.equal(await page.locator("[data-act=merge]").isDisabled(), true);
    await click("other:size");
    await click("merge");
    await page.waitForSelector(
      '[data-act="expand:v' +
        (await (await fetch(origin + "/state")).json()).revision +
        '"]',
    );
    await click("share");
    await click("customize");
    await fill("ask", "add a vote and download");
    await click("custom-agent");
    await click("publish");
    await click("extensions");
    await click("bundle");
    await click("both");
    await page.goto(origin + "/x/beat-markers");
    await page.waitForSelector(".beat-panel");
    await snap("beat");
    assert.equal(await page.locator(".film").count(), 0);
    await click("markers");
    await page.waitForSelector("#beats small");
    await page.goto(origin + "/x/liquid-chrome");
    await page.waitForSelector(".chrome b");
    await snap("chrome");
    await fill("effectText", "Motion");
    assert.equal(await page.locator(".chrome b").innerText(), "Motion");
    await page.setViewportSize({ width: 390, height: 844 });
    for (const path of ["liquid-chrome", "beat-markers"]) {
      await page.goto(origin + "/x/" + path);
      await page.waitForSelector(".ext-body");
      assert(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      );
      await snap(path + "-mobile");
    }
    await page.goto(origin + "/launch-film");
    await page.waitForSelector("#draft");
    await snap("mobile");
    assert(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    );
    assert.deepEqual(errors, []);
    console.log("Desktop and mobile web checks passed.");
  } catch (e) {
    console.log(
      errors,
      await page
        .locator("body")
        .innerText()
        .then((s) => s.slice(-490)),
    );
    await snap("error");
    throw e;
  }
} finally {
  await browser.close();
}
