// Stand-ins for the outside services, with fixed answers. Used by the reference app and the Rust app.
//
//   https://api.coingecko.com, https://query1.finance.yahoo.com   prices
//   http://fakes:8080/v1/chat/completions                         AI chat (streaming)
//   http://fakes:8080/v1/responses                                AI categories and merchants
//   http://fakes:8080/link/token/create and the like               Plaid, for the Rust app
//   fakes:2525                                                    receives email
//   http://fakes:8080/_test/...                                   lets tests read what arrived
import { readFileSync } from "node:fs";
import http from "node:http";
import https from "node:https";
import net from "node:net";

const PRICES = { "USDIDR=X": 16_000, VGT: 750.25, VTI: 300.5 };
const BTC_IDR = 1_600_000_000;
// A real model needs a moment as well. Without it the answer can be sent before the browser listens for it.
const CHAT_DELAY = 2_000;

const aiRequests = [];
const mails = [];
const failing = new Set(); // "prices" or "ai": switched on by tests

const json = (res, body, status = 200) => {
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(JSON.stringify(body));
};

const readBody = async (req) => {
  let body = "";
  for await (const chunk of req) body += chunk;
  return body;
};

function prices(req, res) {
  if (failing.has("prices")) return json(res, { error: "unavailable" }, 503);

  const url = new URL(req.url, `https://${req.headers.host}`);
  if (url.pathname === "/api/v3/simple/price") return json(res, { bitcoin: { idr: BTC_IDR } });

  const symbol = decodeURIComponent(url.pathname.match(/^\/v8\/finance\/chart\/(.+)$/)?.[1] ?? "");
  if (symbol in PRICES) return json(res, { chart: { result: [{ meta: { regularMarketPrice: PRICES[symbol] } }] } });
  return json(res, { chart: { result: null, error: { code: "Not Found" } } }, 404);
}

// The chat answers with how many messages it was sent, so tests can see that history arrives.
// A question that mentions "accounts" first asks the app for its account list.
function chat(body, res) {
  const messages = body.messages;
  const last = messages.at(-1);
  const wantsAccounts = last.role === "user" && /accounts/i.test(last.content);
  const id = `chat-${aiRequests.length}`;

  let delta;
  let reason = "stop";
  if (wantsAccounts && body.tools?.length) {
    delta = [{ tool_calls: [{ index: 0, id: `call-${id}`, type: "function", function: { name: "get_accounts", arguments: "{}" } }] }];
    reason = "tool_calls";
  } else if (last.role === "tool") {
    const { accounts } = JSON.parse(last.content);
    delta = ["You have ", `${accounts.length} accounts.`].map((content) => ({ content }));
  } else {
    const questions = messages.filter((m) => m.role === "user").length;
    delta = ["This is ", `question ${questions}.`].map((content) => ({ content }));
  }

  if (!body.stream) {
    const message = Object.assign({ role: "assistant" }, ...delta, { content: delta.map((d) => d.content ?? "").join("") || null });
    return json(res, { id, model: body.model, choices: [{ index: 0, message, finish_reason: reason }] });
  }

  res.writeHead(200, { "Content-Type": "text/event-stream" });
  const send = (choice) => res.write(`data: ${JSON.stringify({ id, model: body.model, choices: [{ index: 0, ...choice }] })}\n\n`);
  for (const d of delta) send({ delta: d, finish_reason: null });
  send({ delta: {}, finish_reason: reason });
  res.end("data: [DONE]\n\n");
}

// Categories: the first category whose name appears in the transaction name, otherwise "null".
// Merchants: the first word of the transaction name.
function responses(body, res) {
  const blocks = [...body.input[0].content.matchAll(/```json\s*([\s\S]*?)```/g)].map((m) => JSON.parse(m[1]));
  const transactions = blocks.at(-1);
  const isCategories = body.text.format.name.includes("categorize");
  const word = (t) => (t.description ?? t.name ?? "").trim().split(/\s+/)[0] || "null";

  const result = isCategories
    ? {
        categorizations: transactions.map((t) => ({
          transaction_id: t.id,
          category_name: blocks[0].find((c) => JSON.stringify(t).toLowerCase().includes(c.name.toLowerCase()))?.name ?? "null",
        })),
      }
    : { merchants: transactions.map((t) => ({ transaction_id: t.id, business_name: word(t), business_url: `${word(t).toLowerCase()}.example.com` })) };

  json(res, {
    id: `resp-${aiRequests.length}`,
    model: body.model,
    output: [{ type: "message", role: "assistant", content: [{ type: "output_text", text: JSON.stringify(result) }] }],
    usage: { total_tokens: 1 },
  });
}

// Plaid answers as recorded for the tests of the Rust app.
function plaid(pathname, res) {
  if (pathname === "/item/remove") return json(res, {});
  const name = pathname.slice(1).replaceAll("/", "_");
  return json(res, JSON.parse(readFileSync(`/fakes/plaid/${name}.json`, "utf8")));
}

async function handle(req, res) {
  const { pathname } = new URL(req.url, "http://fakes");

  if (req.method === "GET" && pathname === "/_test/mail") return json(res, mails);
  if (req.method === "GET" && pathname === "/_test/ai") return json(res, aiRequests);
  if (req.method === "POST" && pathname === "/_test/reset") {
    aiRequests.length = 0;
    mails.length = 0;
    failing.clear();
    return json(res, {});
  }
  if (req.method === "POST" && pathname.startsWith("/_test/fail/")) {
    failing.add(pathname.split("/").at(-1));
    return json(res, [...failing]);
  }

  if (req.method === "POST" && /^\/(link|item|institutions|accounts|transactions|investments|liabilities)\//.test(pathname)) return plaid(pathname, res);

  if (req.method === "POST" && pathname.startsWith("/v1/")) {
    const body = JSON.parse(await readBody(req));
    aiRequests.push({ path: pathname, body });
    if (pathname === "/v1/chat/completions") await new Promise((resolve) => setTimeout(resolve, CHAT_DELAY));
    if (failing.has("ai")) return json(res, { error: { message: "The AI service is unavailable" } }, 503);
    if (pathname === "/v1/chat/completions") return chat(body, res);
    if (pathname === "/v1/responses") return responses(body, res);
  }
  json(res, { error: "not found" }, 404);
}

// Just enough SMTP to accept a message.
function smtp(socket) {
  let mail = { to: [], data: "" };
  let inData = false;
  let buffer = "";
  const say = (line) => socket.write(`${line}\r\n`);

  socket.on("error", () => {});
  socket.on("data", (chunk) => {
    buffer += chunk.toString("utf8");
    for (let end = buffer.indexOf("\r\n"); end >= 0; end = buffer.indexOf("\r\n")) {
      const line = buffer.slice(0, end);
      buffer = buffer.slice(end + 2);

      if (inData) {
        if (line === ".") {
          inData = false;
          mails.push(mail);
          mail = { to: [], data: "" };
          say("250 OK");
        } else {
          mail.data += `${line.replace(/^\.\./, ".")}\n`;
        }
        continue;
      }

      const command = line.slice(0, 4).toUpperCase();
      if (command === "MAIL") mail.from = line.match(/<(.*?)>/)?.[1];
      if (command === "RCPT") mail.to.push(line.match(/<(.*?)>/)?.[1]);
      if (command === "DATA") inData = true;
      say(command === "DATA" ? "354 go ahead" : command === "QUIT" ? "221 bye" : "250 fakes");
      if (command === "QUIT") socket.end();
    }
  });
  say("220 fakes");
}

const tls = { cert: readFileSync("/tls/fakes.pem"), key: readFileSync("/tls/fakes.key") };
https.createServer(tls, prices).listen(443);
// The Rust app does not accept this certificate, because it is that of an authority and of a site at the same time.
http.createServer(prices).listen(8081);
http.createServer((req, res) => handle(req, res).catch((e) => json(res, { error: e.message }, 500))).listen(8080);
net.createServer(smtp).listen(2525);
console.log("fakes ready");
