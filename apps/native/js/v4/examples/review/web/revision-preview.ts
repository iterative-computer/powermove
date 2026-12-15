// Assemble a portable review in memory. Saved copies need no server or login.
// Keep this demo separate from the Mac-linked /state and /image endpoints.
import { join } from "node:path";
import { createHash } from "node:crypto";
import { icons } from "./revisions/icons";

const app = join(import.meta.dir, "revisions");
export const wordmark = join(
  import.meta.dir,
  "../../../../../../../assets/brand/powermove-wordmark-dark.svg",
);
// Colors, the main button and the slider, shared with the extension's pages.
export const theme = join(import.meta.dir, "theme.css");
// The website's own copy of Geist (SIL Open Font License 1.1).
export const geist = join(
  import.meta.dir,
  "../../../../../../www/static/fonts/geist-latin-variable.woff2",
);
const agentLogo = join(
  import.meta.dir,
  "../../../../../crates/shell/assets/brand/app-icon-dark.svg",
);
const inter = join(import.meta.dir, "node_modules/@fontsource-variable/inter");
const base64 = async (path: string) =>
  Buffer.from(await Bun.file(path).arrayBuffer()).toString("base64");

async function assemble() {
  const bundle = await Bun.build({
    entrypoints: [join(app, "client.js")],
    target: "browser",
    format: "iife",
  });
  if (!bundle.success) throw new Error(bundle.logs.join("\n"));
  const js = (await bundle.outputs[0].text()).replaceAll(
    /<\/script/gi,
    "<\\/script",
  );
  const license = await Bun.file(join(inter, "LICENSE")).text();
  const css = (
    (await Bun.file(theme).text()) +
    (await Bun.file(join(app, "style.css")).text())
  )
    .replace(
      "@@FONT@@",
      await base64(join(inter, "files/inter-latin-wght-normal.woff2")),
    )
    .replace("@@GEIST@@", await base64(geist));
  const values: Record<string, string> = {
    ...icons,
    BRAND: await base64(wordmark),
    ICON: await base64(agentLogo),
    VIDEO: await base64(join(app, "launch-film.mp4")),
    STYLE:
      "/* Geist: Copyright 2024 The Geist Project Authors (https://github.com/vercel/geist-font), under the same license as Inter.\n" +
      license.replaceAll("*/", "* /") +
      " */\n" +
      css,
    LOGIC: js,
  };
  const html = (await Bun.file(join(app, "index.html")).text())
    .replace("<!--PREVIEW_SCRIPT-->", "<script>@@LOGIC@@</script>")
    .replace("<!--PREVIEW_STYLE-->", "<style>@@STYLE@@</style>")
    .replace(/@@(\w+)@@/g, (_, key: string) => {
      if (!Object.hasOwn(values, key))
        throw new Error("Unknown preview token: " + key);
      return values[key];
    });
  const hash = createHash("sha256").update(js).digest("base64");
  return { html, hash };
}
let cached: ReturnType<typeof assemble> | undefined;
export async function revisionPreview() {
  const { html, hash } = await (cached ??= assemble());
  return new Response(html, {
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "X-Content-Type-Options": "nosniff",
      "Cache-Control": "no-store",
      "Content-Security-Policy":
        "default-src 'none'; script-src 'sha256-" +
        hash +
        "'; style-src 'unsafe-inline'; media-src data:; img-src data:; font-src data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
    },
  });
}
