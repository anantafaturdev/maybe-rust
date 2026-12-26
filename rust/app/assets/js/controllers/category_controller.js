import { Controller } from "@hotwired/stimulus";

// The preview, color and icon in the form of a category. The Rails app used a color picker library; this uses the
// one of the browser.
export default class extends Controller {
  static targets = ["avatar", "selection", "details", "custom", "customRadio", "warning"];

  connect() {
    document.addEventListener("mousedown", this.handleOutsideClick);
  }

  disconnect() {
    document.removeEventListener("mousedown", this.handleOutsideClick);
  }

  handleColorChange(event) {
    this.#paint(event.currentTarget.value);
    this.#check(event.currentTarget.value);
  }

  handleCustomColor() {
    const color = this.customTarget.value;
    this.customRadioTarget.value = color;
    this.customRadioTarget.checked = true;
    this.#paint(color);
    this.#check(color);
  }

  // Darkens the color until the text in it can be read.
  autoAdjust() {
    let rgb = this.#rgb(this.customTarget.value);
    while (this.#contrast(rgb) < 4.5 && rgb.some((part) => part > 0)) {
      rgb = rgb.map((part) => Math.max(0, part - 10));
    }
    this.customTarget.value = `#${rgb.map((part) => part.toString(16).padStart(2, "0")).join("")}`;
    this.handleCustomColor();
  }

  handleIconChange(event) {
    const icon = event.currentTarget.closest("label").querySelector("svg").cloneNode(true);
    icon.classList.remove("w-4", "h-4");
    icon.classList.add("w-8", "h-8");
    this.avatarTarget.replaceChildren(icon);
  }

  // A subcategory has the color of its parent.
  handleParentChange(event) {
    this.selectionTarget.hidden = event.currentTarget.value !== "";
  }

  handleOutsideClick = (event) => {
    if (this.detailsTarget.open && !this.detailsTarget.contains(event.target)) {
      this.detailsTarget.open = false;
    }
  };

  #paint(color) {
    this.avatarTarget.style.backgroundColor = `color-mix(in oklab, ${color} 10%, transparent)`;
    this.avatarTarget.style.color = color;
  }

  #check(color) {
    this.warningTarget.hidden = this.#contrast(this.#rgb(color)) >= 4.5;
  }

  #rgb(color) {
    return [1, 3, 5].map((at) => Number.parseInt(color.slice(at, at + 2), 16));
  }

  // Against the light background that the color has at 10% behind it.
  #contrast(rgb) {
    const luminance = (parts) => {
      const [r, g, b] = parts.map((part) => {
        const scaled = part / 255;
        return scaled <= 0.04045 ? scaled / 12.92 : ((scaled + 0.055) / 1.055) ** 2.4;
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const background = rgb.map((part) => Math.round(part * 0.1 + 255 * 0.9));
    const [light, dark] = [luminance(background), luminance(rgb)].sort((a, b) => b - a);
    return (light + 0.05) / (dark + 0.05);
  }
}
