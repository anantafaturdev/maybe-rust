import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="flash"
// A message that is on the page now does not have to be on the next one. Until then every page gets it, because
// some never come to the screen.
export default class extends Controller {
  static values = { token: String };

  connect() {
    if (this.tokenValue && document.cookie.split("; ").includes(`flash=${this.tokenValue}`)) {
      document.cookie = "flash=; Path=/; Max-Age=0; SameSite=Lax";
    }
  }
}
