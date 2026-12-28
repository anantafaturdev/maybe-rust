import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="live-search"
// Shows the results while somebody types. Only the parts with results are replaced: a new page would take the field
// away, and with it the keyboard of a phone.
export default class extends Controller {
  static targets = ["form", "part", "list"];

  disconnect() {
    clearTimeout(this.timeout);
    this.request?.abort();
  }

  // Also in the middle of a word: for the keyboards of Android, every word is a composition.
  write() {
    clearTimeout(this.timeout);
    this.timeout = setTimeout(() => this.#search(), 300);
  }

  // Without this, Enter would press the button of the filter menu.
  finish(event) {
    event.preventDefault();
    clearTimeout(this.timeout);
    this.#search();
    event.target.blur();
  }

  async #search() {
    this.request?.abort();
    const request = new AbortController();
    this.request = request;
    const url = this.#url();
    for (const list of this.listTargets) list.setAttribute("aria-busy", "true");
    try {
      const response = await fetch(url, { headers: { Accept: "text/html" }, signal: request.signal });
      const html = await response.text();
      if (request.signal.aborted) return;
      const page = new DOMParser().parseFromString(html, "text/html");
      const parts = this.partTargets.map((part) => [part, page.getElementById(part.id)]);
      // Something else came back, such as the page to sign in.
      if (!response.ok || parts.some(([, next]) => !next)) return this.#visit(url);
      for (const [part, next] of parts) part.replaceWith(next);
      this.#remember(url);
      this.dispatch("shown");
    } catch (error) {
      if (!request.signal.aborted) this.#visit(url);
    }
  }

  // Without the fields that are empty, except for the search: without any field, the page would show the filters that
  // it remembers.
  #url() {
    const url = new URL(this.formTarget.action);
    for (const [name, value] of new FormData(this.formTarget)) {
      if (value !== "" || name === "q[search]") url.searchParams.append(name, value);
    }
    return url;
  }

  #visit(url) {
    window.Turbo.visit(url, { action: "replace" });
  }

  // So that reloading the page and coming back to it show the same results.
  #remember(url) {
    const { history, view } = window.Turbo.session;
    history.replace(url, history.restorationIdentifier);
    history.location = url;
    view.lastRenderedLocation = url;
  }
}
