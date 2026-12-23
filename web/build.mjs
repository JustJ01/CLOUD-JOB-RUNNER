import { build } from "esbuild";
import { readFile, writeFile, mkdir } from "node:fs/promises";
import { join } from "node:path";

const result = await build({
  entryPoints: ["src/app.js"],
  bundle: true,
  loader: { ".svg": "text" },
  minify: true,
  target: "es2021",
  write: false,
  metafile: true,
  format: "iife",
  legalComments: "inline",
});
const text = (path) => readFile(path, "utf8");
const font = async (path) =>
  (await readFile("node_modules/@fontsource" + path)).toString("base64");
const markup = await text("src/index.html");
const css = (await text("src/style.css"))
  .replace(
    "INTER_FONT",
    await font("-variable/inter/files/inter-latin-wght-normal.woff2"),
  )
  .replace(
    "MONO_FONT",
    await font("/jetbrains-mono/files/jetbrains-mono-latin-400-normal.woff2"),
  );

// Keep redistribution notices with the standalone, fully offline file.
const packages = new Set([
  "@fontsource-variable/inter",
  "@fontsource/jetbrains-mono",
]);
for (const input of Object.keys(result.metafile.inputs)) {
  const match = input.match(/^node_modules\/((?:@[^/]+\/)?[^/]+)/);
  if (match) packages.add(match[1]);
}
const licenses = [];
for (const name of packages) {
  const dir = join("node_modules", name);
  const license = await text(join(dir, "LICENSE")).catch(() =>
    text(join(dir, "LICENSE.md")),
  );
  licenses.push(name + "\n" + license);
}
const doc = markup
  .replace("/* STYLES */", () => css)
  .replace("/* BUNDLE */", () =>
    result.outputFiles[0].text.replace(/<\/script/gi, "<\\/script"),
  )
  .replace(
    "<!-- LICENSES -->",
    () => "<!--\n" + licenses.join("\n\n").replaceAll("--", "- -") + "\n-->",
  );
await mkdir("dist", { recursive: true });
await writeFile("dist/index.html", doc);
// Keep the static showcase in playback mode even when served from a web host.
await mkdir("dist/showcase", { recursive: true });
await writeFile(
  "dist/showcase/index.html",
  doc.replace('<html lang="en">', '<html lang="en" data-replay>'),
);
console.log(
  "Built dist/index.html (" +
    Math.ceil(Buffer.byteLength(doc) / 1024) +
    " KiB)",
);
