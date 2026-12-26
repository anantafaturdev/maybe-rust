import { Controller } from "@hotwired/stimulus";

const SCRIPT = "https://cdn.plaid.com/link/v2/stable/link-initialize.js";

// Opens the window of Plaid. Its script is only loaded here, so that no other page asks Plaid for anything.
export default class extends Controller {
  static values = {
    linkToken: String,
    region: { type: String, default: "us" },
    isUpdate: { type: Boolean, default: false },
    itemId: String,
  };

  async connect() {
    await this.load();
    Plaid.create({
      token: this.linkTokenValue,
      onSuccess: this.succeed,
      onExit: this.exit,
    }).open();
  }

  load() {
    if (window.Plaid) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const script = document.createElement("script");
      script.src = SCRIPT;
      script.onload = resolve;
      script.onerror = reject;
      document.head.appendChild(script);
    });
  }

  succeed = (publicToken, metadata) => {
    if (this.isUpdateValue) {
      this.send(`/plaid_items/${this.itemIdValue}/sync`, {});
      return;
    }
    this.send("/plaid_items", {
      "plaid_item[public_token]": publicToken,
      "plaid_item[region]": this.regionValue,
      "plaid_item[name]": metadata.institution?.name ?? "",
    });
  };

  exit = (error, metadata) => {
    if (error && metadata.status === "requires_credentials") {
      window.location.href = "/accounts";
    }
  };

  // The redirect is not followed here, so that its message is shown on the page that loads next.
  send(path, fields) {
    fetch(path, {
      method: "POST",
      body: new URLSearchParams(fields),
      redirect: "manual",
    }).then(() => {
      window.location.href = "/accounts";
    });
  }
}
