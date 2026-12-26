import { Controller } from "@hotwired/stimulus";

// Normalizes IDR amounts typed or pasted in Indonesian format
// ("Rp32.200", "Rp 1.250.000,50"): "." = thousands, "," = decimal -> "32200".
export default class extends Controller {
  connect() {
    this.onPaste = this.onPaste.bind(this);
    this.onBlur = this.onBlur.bind(this);
    this.onSubmit = this.onSubmit.bind(this);

    this.input = this.element.querySelector('input[name$="[amount]"]');
    if (this.input) {
      // number inputs parse "32.200" as 32.2 before we can see it; use text.
      this.input.type = "text";
      this.input.inputMode = "decimal";
      this.input.removeAttribute("step");
      this.input.addEventListener("paste", this.onPaste);
      this.input.addEventListener("blur", this.onBlur);
      this.input.form?.addEventListener("submit", this.onSubmit, true);
    }
  }

  disconnect() {
    if (!this.input) return;
    this.input.removeEventListener("paste", this.onPaste);
    this.input.removeEventListener("blur", this.onBlur);
    this.input.form?.removeEventListener("submit", this.onSubmit, true);
  }

  // Runs on paste, on blur and on submit, so its own result must come out unchanged:
  // "Rp 1.250.000,50" -> "1250000.50" -> "1250000.50".
  normalize(text) {
    if (!/\d/.test(text)) return null;
    const negative = /^\s*-/.test(text);
    // Drop "Rp", spaces and stray separators ("Rp. 32.200", "32.200,-").
    const cleaned = text.replace(/[^\d.,]/g, "").replace(/^[.,]+|[.,]+$/g, "");
    // Exactly three digits after the last separator are thousands ("32.200"), otherwise decimals ("10,5").
    const decimal = cleaned.match(/[.,](\d{1,2}|\d{4,})$/);
    const whole = decimal ? cleaned.slice(0, decimal.index) : cleaned;
    return (negative ? "-" : "") + whole.replace(/[.,]/g, "") + (decimal ? `.${decimal[1]}` : "");
  }

  apply(value) {
    if (value === null || value === this.input.value) return;
    this.input.value = value;
    this.input.dispatchEvent(new Event("input", { bubbles: true }));
    this.input.dispatchEvent(new Event("change", { bubbles: true }));
  }

  onPaste(event) {
    const value = this.normalize((event.clipboardData || window.clipboardData).getData("text"));
    if (value === null) return;
    event.preventDefault();
    this.apply(value);
  }

  onBlur() {
    this.apply(this.normalize(this.input.value));
  }

  onSubmit() {
    this.apply(this.normalize(this.input.value));
  }
}
