import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="transfer-form"
// The two accounts of a new transfer: they are never the same.
export default class extends Controller {
  static targets = ["amount", "from", "to", "hint"];

  connect() {
    this.#show();
  }

  choose({ target }) {
    if (target === this.fromTarget) this.#hideHint();
    if (this.fromTarget.value === this.toTarget.value) this.toTarget.value = "";
    this.#show();
  }

  swap() {
    this.#set(this.toTarget.value, this.fromTarget.value);
  }

  // Starts with two accounts that are often used. The amount is usually another one, so it stays as it is.
  fill({ params: { from, to } }) {
    this.#set(from, to);
    if (!this.amountTarget.value) this.amountTarget.focus();
  }

  #set(from, to) {
    this.fromTarget.value = from;
    this.toTarget.value = to;
    this.#hideHint();
    this.#show();
  }

  #hideHint() {
    for (const hint of this.hintTargets) hint.classList.add("hidden");
  }

  #show() {
    for (const option of this.toTarget.options) {
      option.disabled = option.value !== "" && option.value === this.fromTarget.value;
    }
  }
}
