import { JOBS, SMALL_ACCOUNT, expect, test } from "./helpers.mjs";

const as = (key) => ({ headers: { "X-Api-Key": key } });
const API = "/api/v1";

test("create, change and delete a transaction", async ({ request }) => {
  const accounts = (await (await request.get(`${API}/accounts`, as("demo-key-usd"))).json()).accounts;
  const account_id = accounts.find((a) => a.name === SMALL_ACCOUNT).id;
  const created = await request.post(`${API}/transactions`, {
    ...as("demo-key-usd"),
    data: { transaction: { account_id, name: "From the API", date: "2026-12-20", amount: 12.34, nature: "expense", notes: "hi" } },
  });
  expect(created.status()).toBe(201);
  const { id, amount } = await created.json();
  expect(amount).toContain("12.34");

  const url = `${API}/transactions/${id}`;
  const changed = await request.patch(url, { ...as("demo-key-usd"), data: { transaction: { name: "Renamed", amount: 20, nature: "income" } } });
  expect(await changed.json()).toMatchObject({ name: "Renamed", classification: "income", notes: "hi" });
  expect((await request.get(url, as("demo-key-idr"))).status()).toBe(404); // another household
  expect((await request.delete(url, as("demo-key-usd"))).status()).toBe(200);
  expect((await request.get(url, as("demo-key-usd"))).status()).toBe(404);

  const missing = await request.post(`${API}/transactions`, { ...as("demo-key-usd"), data: { transaction: { name: "No account" } } });
  expect(missing.status()).toBe(422);
  expect((await missing.json()).error).toBe("validation_failed");
});

test("a read-only key cannot write", async ({ request }) => {
  expect((await request.get(`${API}/accounts`, as("demo-key-usd-read"))).status()).toBe(200);
  const response = await request.post(`${API}/transactions`, { ...as("demo-key-usd-read"), data: { transaction: { name: "x" } } });
  expect(response.status()).toBe(403);
});

test("rate limit headers count down", async ({ request }) => {
  const left = async () => Number((await request.get(`${API}/accounts`, as("demo-key-idr"))).headers()["x-ratelimit-remaining"]);
  const first = await left();
  expect(await left()).toBe(first - 1);
});

test("chat through the API", async ({ request }) => {
  const created = await request.post(`${API}/chats`, { ...as("demo-key-idr"), data: { title: "API chat", message: "Hello", model: "fake-model" } }); // the model of this install
  expect(created.status()).toBe(201);
  const { id } = await created.json();
  await expect
    .poll(async () => JSON.stringify(await (await request.get(`${API}/chats/${id}`, as("demo-key-idr"))).json()), { timeout: JOBS })
    .toContain("This is question 1.");
  expect((await request.delete(`${API}/chats/${id}`, as("demo-key-idr"))).ok()).toBe(true);
});
