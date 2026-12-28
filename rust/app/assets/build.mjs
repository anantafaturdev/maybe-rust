// Builds the stylesheet with Tailwind and the scripts with esbuild, and gives every file a name with a hash of its content, so that browsers
// can keep it forever. Usage: npm ci --ignore-scripts && node build.mjs [output folder]
//
// The output has the files, `.manifest.json` with the file for each name, and `scripts.json` with the scripts that
// every page loads.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, globSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";

const here = dirname(fileURLToPath(import.meta.url));
const out = resolve(process.argv[2] ?? join(here, "../target/assets"));
mkdirSync(out, { recursive: true });

const manifest = {};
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

// The file for each name that scripts import: from js/, or else from vendor/, where "@a/b" is in the file "@a--b.js".
const NAMES = {
  "controllers": "js/controllers/index",
  "@hotwired/turbo-rails": "vendor/turbo.min",
  "@hotwired/stimulus": "vendor/stimulus.min",
  "@floating-ui/utils/dom": "vendor/@floating-ui--utils--dom",
  // These two have no default export, which other scripts expect. The files in js/shims add it.
  "d3-array-src": "vendor/d3-array",
  "d3-shape-src": "vendor/d3-shape",
  "d3-array": "js/shims/d3-array-default",
  "d3-shape": "js/shims/d3-shape-default",
};
const script = (name) => {
  const places = NAMES[name] ? [NAMES[name]] : [`js/${name}`, `vendor/${name.replace("/", "--")}`];
  const found = places.map((place) => join(here, `${place}.js`)).find((file) => existsSync(file));
  if (!found) throw new Error(`a script imports "${name}", which is in neither js/ nor vendor/`);
  return found;
};

// All controllers by the name that `data-controller` has for them, except for the charts, which js/charts.js has.
const allControllers = () => {
  const names = files("**/*_controller.js", "js/controllers").filter((file) => !file.endsWith("_chart_controller.js"));
  const list = names.map((file) => [file.replace(/\.js$/, ""), file.replace("_controller.js", "").replaceAll("/", "--").replaceAll("_", "-")]);
  const lines = list.map(([path], place) => `import c${place} from "controllers/${path}";`);
  return `${lines.join("\n")}\nexport default { ${list.map(([, name], place) => `"${name}": c${place}`).join(", ")} };`;
};

// Pages load the first file, which has everything but the charts. Those are in a file that it only asks for on a page
// with a chart.
const result = await build({
  entryPoints: { application: join(here, "js/application.js") },
  bundle: true,
  splitting: true,
  minify: true,
  format: "esm",
  target: "es2022",
  legalComments: "eof",
  outdir: out,
  entryNames: "[name]-[hash]",
  chunkNames: "[name]-[hash]",
  metafile: true,
  write: false,
  logLevel: "warning",
  plugins: [{
    name: "names",
    setup({ onResolve, onLoad }) {
      onResolve({ filter: /^[^./]/ }, ({ path }) => (path === "all-controllers" ? { path, namespace: "made" } : { path: script(path) }));
      onLoad({ filter: /.*/, namespace: "made" }, () => ({ contents: allControllers(), resolveDir: here }));
    },
  }],
});
for (const { path, contents } of result.outputFiles) {
  const file = relative(out, path);
  manifest[file] = file;
  write(file, contents);
}
// The first file, and those that it always needs, so that browsers can load them at the same time.
const outputs = Object.entries(result.metafile.outputs).map(([path, output]) => [relative(out, resolve(path)), output]);
const [first, { imports }] = outputs.find(([, output]) => output.entryPoint);
const needed = imports.filter(({ kind }) => kind === "import-statement").map(({ path }) => relative(out, resolve(path)));

write("scripts.json", JSON.stringify([first, ...needed]));
write(".manifest.json", JSON.stringify(manifest));

// Files of earlier builds.
const current = new Set([...Object.values(manifest), "scripts.json", ".manifest.json"]);
for (const file of globSync("**/*.*", { cwd: out })) if (!current.has(file)) rmSync(join(out, file));
console.log(`${Object.keys(manifest).length} files in ${out}, stylesheet ${Math.round(withFonts.length / 1024)} KiB`);
