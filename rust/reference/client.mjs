// A small signed-in HTTP client: cookies, redirects and form tokens. Works with either app.
export const BASE_URL = process.env.BASE_URL ?? "http://web:3000";

export class Client {
  cookies = new Map();
  token = "";

  // Follows redirects itself, so cookies set along the way are kept.
  async request(path, { method = "GET", form, headers = {} } = {}) {
    let url = new URL(path, BASE_URL);
    let body = form && new URLSearchParams({ authenticity_token: this.token, ...form });
    let verb = method;

    for (let hop = 0; hop < 10; hop++) {
      const response = await fetch(url, {
        method: verb,
        body,
        redirect: "manual",
        headers: { Cookie: [...this.cookies].map(([k, v]) => `${k}=${v}`).join("; "), Accept: "text/html", ...headers },
      });
      for (const cookie of response.headers.getSetCookie()) {
        const [, name, value] = cookie.match(/^([^=]+)=([^;]*)/);
        this.cookies.set(name, value);
      }
      const location = response.headers.get("location");
      if (response.status < 300 || response.status > 399 || !location) {
        const bytes = Buffer.from(await response.arrayBuffer());
        const text = bytes.toString("utf8");
        this.token = text.match(/name="csrf-token" content="([^"]+)"/)?.[1] ?? this.token;
        return { status: response.status, headers: response.headers, url, bytes, text };
      }
      url = new URL(location, url);
      verb = "GET";
      body = undefined;
    }
    throw new Error(`too many redirects: ${path}`);
  }

  async signIn(email, password = "password") {
    await this.request("/sessions/new");
    const page = await this.request("/sessions", { method: "POST", form: { email, password } });
    if (page.status !== 200 || !/href="\/transactions/.test(page.text)) throw new Error(`could not sign in as ${email} (${page.status})`);
    return this;
  }
}

export async function waitFor(what, check, seconds = 900) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; ) {
    const result = await check();
    if (result) return result;
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  throw new Error(`timed out waiting for ${what}`);
}
