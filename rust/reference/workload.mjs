// The work done while memory is measured. Usage: node workload.mjs pages|sync|import|export
import { Client, waitFor } from "./client.mjs";

const ROWS = 10_000; // the import limit
const step = process.argv[2];
const app = await new Client().signIn("user@maybe.local");

const steps = {
  async pages() {
    const dashboard = await app.request("/");
    const accounts = [...new Set(dashboard.text.match(/\/accounts\/[0-9a-f-]{36}(?=["?])/g))];
    const pages = [
      "/", "/?cashflow_period=last_365_days", "/transactions", "/transactions?per_page=50&page=3", "/transactions/new", "/budgets",
      "/budget_compare?months=12", "/accounts", "/accounts/new", "/imports", "/tags", "/categories", "/rules", "/family_merchants",
      "/settings/profile", "/settings/preferences", "/settings/security", "/settings/api_key", "/settings/hosting", "/chats", ...accounts,
    ];
    for (const page of pages) {
      const { status } = await app.request(page);
      if (status !== 200) throw new Error(`${page}: ${status}`);
    }
    return `${pages.length} pages`;
  },

  async sync() {
    await app.request("/accounts/sync_all", { method: "POST", form: {} });
    return "started"; // measure_memory.py waits for the jobs
  },

  async import() {
    const day = (i) => new Date(Date.UTC(2024, 0, 1 + (i % 1000))).toISOString().slice(0, 10);
    const csv = ["date,amount,name,category,account"];
    for (let i = 0; i < ROWS; i++) csv.push(`${day(i)},${(-(i % 900) - 1.25).toFixed(2)},Imported row ${i},Groceries,Chase Premier Checking`);

    const upload = await app.request("/imports", { method: "POST", form: { "import[type]": "TransactionImport" } });
    const path = upload.url.pathname.replace(/\/upload$/, "");
    const send = async (part, method, form) => {
      const page = await app.request(`${path}${part}`, { method: "POST", form: { _method: method, ...form } });
      if (page.status !== 200) throw new Error(`import${part}: ${page.status}`);
    };
    await send("/upload", "patch", { "import[raw_file_str]": csv.join("\n"), "import[col_sep]": "," });
    await send("/configuration", "patch", {
      "import[date_col_label]": "date", "import[date_format]": "%Y-%m-%d", "import[amount_col_label]": "amount",
      "import[number_format]": "1,234.56", "import[amount_type_strategy]": "signed_amount", "import[signage_convention]": "inflows_positive",
      "import[account_col_label]": "account", "import[name_col_label]": "name", "import[category_col_label]": "category",
    });
    await send("/publish", "post", {});
    await waitFor("the import", async () => {
      const page = await app.request(path);
      if (/import failed/i.test(page.text)) throw new Error("the import failed");
      return /import successful/i.test(page.text);
    });
    return `${ROWS} rows`;
  },

  async export() {
    await app.request("/family_exports", { method: "POST", form: {} });
    const link = await waitFor("the export", async () => {
      const page = (await app.request("/family_exports")).text;
      if (/>\s*Failed\s*</.test(page)) throw new Error("the export failed");
      return page.match(/\/family_exports\/[0-9a-f-]+\/download/)?.[0];
    });
    const file = await app.request(link);
    if (file.status !== 200 || file.bytes.subarray(0, 2).toString() !== "PK") throw new Error(`download: ${file.status}`);
    return `${Math.round(file.bytes.length / 1024)} KiB zip`;
  },
};

console.log(await steps[step]());
