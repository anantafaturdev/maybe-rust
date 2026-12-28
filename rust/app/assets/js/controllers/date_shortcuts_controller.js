import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="date-shortcuts"
// Buttons for the usual dates, and one that has the field for all others.
export default class extends Controller {
  static targets = ["date", "shortcut", "other", "text"];

  connect() {
    this.show();
  }

  choose({ currentTarget }) {
    this.dateTarget.value = currentTarget.dataset.value;
    this.show();
  }

  // Phones open their calendar on a tap. Other browsers only do that on the small icon in the field.
  open() {
    if (!window.matchMedia("(hover: hover)").matches) return;
    try {
      this.dateTarget.showPicker();
    } catch {
      // The date can still be typed.
    }
  }

  show() {
    const { value } = this.dateTarget;
    let isShortcut = false;
    for (const shortcut of this.shortcutTargets) {
      const isChosen = shortcut.dataset.value === value;
      shortcut.setAttribute("aria-pressed", isChosen);
      isShortcut ||= isChosen;
    }
    const isOther = value !== "" && !isShortcut;
    this.otherTarget.toggleAttribute("data-active", isOther);
    this.textTarget.textContent = isOther ? this.#written(value) : "Pick a date";
  }

  #written(value) {
    const [year, month, day] = value.split("-").map(Number);
    const isThisYear = value.slice(0, 4) === this.dateTarget.max.slice(0, 4);
    return new Date(year, month - 1, day).toLocaleDateString("en-US", {
      month: "short",
      day: "numeric",
      year: isThisYear ? undefined : "numeric",
    });
  }
}
