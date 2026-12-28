import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="transaction-form"
// Suggests the category of the latest transaction with the same description, until somebody chooses one.
export default class extends Controller {
  static targets = ["name", "amount", "category", "categoryHint", "account", "accountHint"];
  static values = { url: String };

  connect() {
    this.isChosen = this.categoryTarget.value !== "";
  }

  disconnect() {
    clearTimeout(this.timeout);
    this.request?.abort();
  }

  write() {
    clearTimeout(this.timeout);
    this.request?.abort();
    if (this.isChosen) return;
    this.timeout = setTimeout(() => this.#suggest(), 250);
  }

  // Somebody chose a category or an account, so nothing explains it anymore.
  choose({ target }) {
    if (target === this.categoryTarget) {
      clearTimeout(this.timeout);
      this.request?.abort();
      this.isChosen = target.value !== "";
      this.categoryHintTarget.classList.add("hidden");
    } else {
      this.accountHintTarget.classList.add("hidden");
    }
  }

  // Starts with a transaction that was added before. The name and the amount come as "=28.000", because
  // Stimulus would read "28.000" as the number 28.
  fill({ params: { name, amount, category, account } }) {
    clearTimeout(this.timeout);
    this.request?.abort();
    this.nameTarget.value = name.slice(1);
    this.amountTarget.value = amount.slice(1);
    // amount_paste_controller.js remembers what the field shows.
    this.amountTarget.dispatchEvent(new Event("blur"));
    this.#choose(this.categoryTarget, category);
    this.isChosen = this.categoryTarget.value !== "";
    this.categoryHintTarget.classList.add("hidden");
    // The page of an account adds to that account only.
    if (this.hasAccountTarget && this.#choose(this.accountTarget, account)) this.accountHintTarget.classList.add("hidden");
  }

  // Nothing if the list does not have it.
  #choose(select, value) {
    if (![...select.options].some((option) => option.value === value)) return false;
    select.value = value;
    return true;
  }

  async #suggest() {
    const name = this.nameTarget.value.trim();
    const request = new AbortController();
    this.request = request;
    let category = null;
    if (name) {
      try {
        const url = `${this.urlValue}&name=${encodeURIComponent(name)}`;
        const response = await fetch(url, { headers: { Accept: "application/json" }, signal: request.signal });
        if (response.ok) category = (await response.json()).category;
      } catch {
        // Without a suggestion, the form works as usual.
      }
    }
    if (request.signal.aborted) return;
    this.categoryTarget.value = category ?? "";
    // Empty if the list does not have it.
    if (this.categoryTarget.selectedIndex < 0) this.categoryTarget.value = "";
    this.categoryHintTarget.classList.toggle("hidden", this.categoryTarget.value === "");
  }
}
