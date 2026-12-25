// Builds the stylesheet with Tailwind, and gives every file a name with a hash of its content, so that browsers
// can keep it forever. Usage: npm ci --ignore-scripts && node build.mjs [output folder]
//
// The output has the files, `.manifest.json` with the file for each name, and `importmap.json` with the file for
// each script. Scripts are not bundled: browsers load them as modules, like in the Rails app.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { globSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const out = resolve(process.argv[2] ?? join(here, "../target/assets"));
mkdirSync(out, { recursive: true });

const manifest = {};
const imports = {};
const files = (pattern, folder) => globSync(pattern, { cwd: join(here, folder) }).sort();

// Written under another name first, so a running app never sees half a file.
const write = (file, content) => {
  mkdirSync(dirname(join(out, file)), { recursive: true });
  writeFileSync(join(out, `${file}.new`), content);
  renameSync(join(out, `${file}.new`), join(out, file));
};

const add = (name, content) => {
  const hash = createHash("sha256").update(content).digest("hex").slice(0, 8);
  manifest[name] = name.replace(/(\.\w+)$/, `-${hash}$1`);
  write(manifest[name], content);
  return `/assets/${manifest[name]}`;
};

for (const folder of ["images", "fonts"]) {
  for (const file of files("**/*.{svg,png,woff2}", folder)) add(file, readFileSync(join(here, folder, file)));
}

const css = execFileSync(join(here, "node_modules/.bin/tailwindcss"), ["--input", "css/application.css", "--minify"], {
  cwd: here,
  encoding: "utf8",
  stdio: ["ignore", "pipe", "pipe"],
});
const withFonts = css.replace(/url\((["']?)\.\/(geist[^"')]*)\1\)/g, (_, _quote, file) => {
  if (!manifest[file]) throw new Error(`the stylesheet needs ${file}, which is not in fonts/`);
  return `url("/assets/${manifest[file]}")`;
});
add("tailwind.css", withFonts);

// The name that scripts import a file by, where it is not the name of the file.
const NAMES = {
  "js/controllers/index": "controllers",
  "vendor/turbo.min": "@hotwired/turbo-rails",
  "vendor/stimulus.min": "@hotwired/stimulus",
  "vendor/stimulus-loading": "@hotwired/stimulus-loading",
  "vendor/@floating-ui--utils--dom": "@floating-ui/utils/dom",
  // These two have no default export, which other scripts expect. The files in js/shims add it.
  "vendor/d3-array": "d3-array-src",
  "vendor/d3-shape": "d3-shape-src",
  "js/shims/d3-array-default": "d3-array",
  "js/shims/d3-shape-default": "d3-shape",
};
const wanted = [];
for (const folder of ["vendor", "js"]) {
  for (const file of files("**/*.js", folder)) {
    const name = file.replace(/\.js$/, "");
    const code = readFileSync(join(here, folder, file), "utf8").replace(/\n\/\/# sourceMappingURL=.*\s*$/, "\n");
    for (const [, , other] of code.matchAll(/\b(from|import)\s*["']([^"'\s]+)["']/g)) wanted.push([file, other]);
    imports[NAMES[`${folder}/${name}`] ?? name.replace("--", "/")] = add(file, code);
  }
}
// Browsers do not run any script when one of them cannot be found.
for (const [file, other] of wanted) {
  if (!imports[other]) throw new Error(`${file} imports "${other}", which is in neither js/ nor vendor/`);
}

write("importmap.json", JSON.stringify({ imports }));
write(".manifest.json", JSON.stringify(manifest));

// Files of earlier builds.
const current = new Set([...Object.values(manifest), "importmap.json", ".manifest.json"]);
for (const file of globSync("**/*.*", { cwd: out })) if (!current.has(file)) rmSync(join(out, file));
console.log(`${Object.keys(manifest).length} files in ${out}, stylesheet ${Math.round(withFonts.length / 1024)} KiB`);
