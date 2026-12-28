import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="sheet", on a dialog that stands at the bottom of the screen on phones.
// The keyboard of a phone covers the page without making it smaller, so the dialog leaves space for it.
export default class extends Controller {
  connect() {
    this.covered = 0;
    window.visualViewport?.addEventListener("resize", this.fit);
    window.visualViewport?.addEventListener("scroll", this.fit);
    this.fit();
  }

  disconnect() {
    window.visualViewport?.removeEventListener("resize", this.fit);
    window.visualViewport?.removeEventListener("scroll", this.fit);
  }

  fit = () => {
    const { height, offsetTop, scale } = window.visualViewport ?? {};
    // Somebody who zooms in also sees less of the page.
    if (!height || scale > 1.01) return;
    const covered = Math.max(0, Math.round(window.innerHeight - height - offsetTop));
    if (covered === this.covered) return;
    this.covered = covered;
    this.element.style.paddingBottom = covered ? `${covered}px` : "";
    if (covered && this.element.contains(document.activeElement)) {
      document.activeElement.scrollIntoView({ block: "nearest" });
    }
  };
}
