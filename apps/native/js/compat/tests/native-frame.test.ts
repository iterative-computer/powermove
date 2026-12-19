import { expect, test } from "bun:test";
import { JSDOM } from "jsdom";
import { readFileSync } from "node:fs";

const read = (path: string) =>
  readFileSync(new URL(`../../../crates/${path}`, import.meta.url), "utf8");
const base = read("compat-host/src/pm-native.css");

test("the native panel frame takes an extension's box off its roots and leaves its padding and controls alone", () => {
  const frame = base.slice(base.indexOf("/* Native panel frame:"));
  const box = "border:1px solid black;border-radius:8px;padding:7px;";
  const { window } = new JSDOM(
    `<style>html,body,[data-pm-contribution],[data-pm-panel-body]{background:#424242;box-shadow:0 0 2px black;margin:9px;${box}}button{background:#888888;${box}}\n${frame}</style>` +
      "<section data-pm-contribution><div data-pm-panel-body><button>Apply</button></div></section>",
  );
  const styles = [
    ...window.document.querySelectorAll(
      "html, body, [data-pm-contribution], [data-pm-panel-body]",
    ),
  ].map((el) => window.getComputedStyle(el));
  expect(styles).toHaveLength(4);
  for (const style of styles) {
    expect(style.backgroundColor).toBe("rgba(0, 0, 0, 0)");
    expect(style.borderTopWidth).toBe("0px");
    expect(style.borderRadius).toBe("0");
    expect(style.margin).toBe("0px");
    // v1 parity: the body's padding is the extension's own.
    expect(style.padding).toBe("7px");
  }
  const button = window.getComputedStyle(
    window.document.querySelector("button")!,
  );
  expect(button.backgroundColor).toBe("rgb(136, 136, 136)");
  expect(button.borderTopWidth).toBe("1px");
  window.close();
});

test("every token the panel styles use is one the app publishes", () => {
  const names = (css: string, pattern: RegExp) =>
    new Set([...css.matchAll(pattern)].map((match) => match[1]));
  const published = names(
    read("design/tests/pm-native.snapshot.css"),
    /(--pm-[\w-]+)\s*:/g,
  );
  const own = names(base, /@property (--pm-[\w-]+)/g);
  const used = [...names(base, /var\((--pm-[\w-]+)/g)];
  expect(used).toContain("--pm-fill");
  expect(used.filter((t) => !published.has(t) && !own.has(t))).toEqual([]);
});
