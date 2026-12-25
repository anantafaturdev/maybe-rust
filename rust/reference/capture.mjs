// Saves pages, API answers and exports, to compare the Rust app with. Usage: node capture.mjs <output folder>
// LOGINS is a JSON list of { email, key }. key is an API key and may be left out.
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { BASE_URL, Client, waitFor } from "./client.mjs";

const out = process.argv[2];
const PER_PATTERN = 8; // pages saved of each kind, for example 8 transactions
const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g;
// Whole ids of rows are matched first and kept, so only short generated ids become HEX.
const SHORT_HEX = new RegExp(`["#_-]?${UUID.source}|(["#_-])([0-9a-f]{8,32})(?=["_-])`, "g");

// Files, other people's sites, and pages that are not part of the app or change with every visit.
const SKIP = /^\/(assets|rails|sidekiq|design-system|changelog|feedback|mfa\/new|registration|impersonation)|\/download|\.(csv|png|svg|ico)$/;

const save = (name, content) => {
  const file = `${out}/${name}`;
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, content);
};

// Removes what differs on every request: tokens, asset versions, generated ids of page elements, "2 minutes ago".
const clean = (html) =>
  html
    .replace(/(name="csrf-token" content=")[^"]*/g, "$1TOKEN")
    .replace(/(name="authenticity_token" value=")[^"]*/g, "$1TOKEN")
    .replace(/( nonce="|name="csp-nonce" content=")[^"]*/g, "$1NONCE")
    .replace(/(signed-stream-name=")[^"]*/g, "$1STREAM")
    .replace(/(\/assets\/[\w./@-]+?)-[0-9a-f]{8,64}(\.\w+)/g, "$1$2")
    .replace(/(\/rails\/active_storage\/[\w/]+\/)[\w=-]+/g, "$1SIGNED")
    // Every sign-in creates a session with a random id, which is in the sign-out button of every page.
    .replace(new RegExp(`(action="/sessions/)${UUID.source}`, "g"), "$1SESSION")
    .replace(SHORT_HEX, (all, before, id) => (!id || /^\d+$/.test(id) || !/\d/.test(id) ? all : `${before}HEX`))
    .replace(/(less than a minute|about an hour|(about )?\d+ (seconds?|minutes?|hours?))( ago)?/g, "RECENTLY")
    .replace(/[ \t]+$/gm, "")
    .replace(/\n{2,}/g, "\n");

// The form for a new category or tag starts with a random colour from the list. Only that choice is hidden: the checked
// radio button is unchecked, and its colour is replaced where the form repeats it. The list itself stays, and a form that
// repeats another colour than the checked one still shows up as a difference.
const cleanNewForm = (path, html) => {
  const color = /^\/(categories|tags)\/new\b/.test(path) && html.match(/ value="(#[0-9a-f]{6})" checked="checked" name="(category|tag)\[color\]"/)?.[1];
  if (!color) return html;
  return html
    .replace(/( value="#[0-9a-f]{6}") checked="checked"( name="(category|tag)\[color\]")/, "$1$2")
    .replace(/-target="avatar"[^>]*>|style="[^"]*" data-category-target="colorPreview"|data-category-target="colorInput"[^>]*>/g, (part) => part.replaceAll(color, "RANDOM_COLOR"));
};

const fileName = (path) => (path.replace(/^\//, "").replace(/[^\w.=&-]+/g, "_") || "home").slice(0, 180);

async function crawl(app, folder) {
  const queue = ["/", "/chats", "/imports/new", "/budget_compare?months=12", "/family_exports/new", "/transactions?q[search]=24.400"];
  const seen = new Set(queue);
  const patterns = new Map();
  const problems = [];
  let count = 0;

  while (queue.length) {
    const path = queue.shift();
    const page = await app.request(path);
    const type = page.headers.get("content-type") ?? "";
    if (page.status !== 200) problems.push(`${page.status} ${path}`);
    if (!type.startsWith("text/html")) continue;
    save(`${folder}/${fileName(path)}.html`, cleanNewForm(path, clean(page.text)));
    count++;

    const links = [...page.text.matchAll(/(?:href|src)="(\/[^"#]*)["#]/g)].map((m) => m[1].replaceAll("&amp;", "&"));
    for (const link of links) {
      if (seen.has(link) || SKIP.test(link) || link.startsWith("//")) continue;
      seen.add(link);
      const url = new URL(link, BASE_URL);
      const pattern = `${url.pathname.replace(UUID, ":id").replace(/[a-z]{3}-\d{4}/, ":month")}?${[...url.searchParams.keys()].sort()}`;
      const used = patterns.get(pattern) ?? 0;
      if (used >= PER_PATTERN) continue;
      patterns.set(pattern, used + 1);
      queue.push(link);
    }
  }
  save(`${folder}/_problems.txt`, problems.sort().join("\n") + "\n");
  return `${count} pages, ${problems.length} without a normal answer`;
}

async function api(key, folder) {
  const get = async (path, headers = { "X-Api-Key": key }) => {
    const response = await fetch(new URL(`/api/v1${path}`, BASE_URL), { headers });
    return { status: response.status, body: await response.json() };
  };
  const { body } = await get("/transactions?per_page=100");
  const first = body.transactions;
  const some = (pick) => first.map(pick).find(Boolean) ?? "none";
  const account = some((t) => t.account?.id);
  const category = some((t) => t.category?.id);
  const merchant = some((t) => t.merchant?.id);
  const tag = some((t) => t.tags?.[0]?.id);
  const chats = await get("/chats");
  const chat = chats.body.chats?.[0]?.id;

  const paths = [
    "/accounts", "/accounts?per_page=3&page=2", "/transactions", "/transactions?per_page=100&page=2", "/transactions?per_page=101&page=0",
    "/transactions?page=100000", `/transactions?account_id=${account}`, `/transactions?account_ids[]=${account}`, `/transactions?category_id=${category}`,
    `/transactions?merchant_id=${merchant}`, `/transactions?tag_ids[]=${tag}`, "/transactions?start_date=2026-11-01&end_date=2026-11-30",
    "/transactions?min_amount=10.5&max_amount=99", "/transactions?type=income", "/transactions?type=expense", "/transactions?search=a%25",
    "/transactions?search=CAF", "/transactions?start_date=nonsense", `/transactions/${first[0]?.id}`, "/transactions/00000000-0000-0000-0000-000000000000",
    "/chats", ...(chat ? [`/chats/${chat}`] : []),
  ];
  for (const path of paths) save(`${folder}/${fileName(path)}.json`, JSON.stringify(await get(path), null, 2) + "\n");
  save(`${folder}/no_key.json`, JSON.stringify(await get("/accounts", {}), null, 2) + "\n");
  save(`${folder}/wrong_key.json`, JSON.stringify(await get("/accounts", { "X-Api-Key": "wrong" }), null, 2) + "\n");

  // The numbers in here change with every request, so only the shape is saved.
  const shape = (v) => (v && typeof v === "object" && !Array.isArray(v) ? Object.fromEntries(Object.entries(v).map(([k, x]) => [k, shape(x)])) : Array.isArray(v) ? "array" : typeof v);
  save(`${folder}/usage.json`, JSON.stringify(shape(await get("/usage")), null, 2) + "\n");
  return `${paths.length + 3} API answers`;
}

async function exportZip(app, file) {
  await app.request("/family_exports", { method: "POST", form: {} });
  const link = await waitFor("the export", async () => (await app.request("/family_exports")).text.match(/\/family_exports\/[0-9a-f-]+\/download/)?.[0], 300);
  const { status, bytes } = await app.request(link);
  if (status !== 200) throw new Error(`export download: ${status}`);
  save(file, bytes);
  return "export";
}

const logins = JSON.parse(process.env.LOGINS);
for (const [i, { email, key }] of logins.entries()) {
  const folder = `family-${i + 1}`;
  const app = await new Client().signIn(email);
  console.log(folder, await crawl(app, `pages/${folder}`));
  if (key) console.log(folder, await api(key, `api/${folder}`));
  console.log(folder, await exportZip(app, `export/${folder}.zip`));
}
