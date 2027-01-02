import { Controller } from "@hotwired/stimulus";

// Normalizes IDR amounts typed or pasted in Indonesian format
// ("Rp32.200", "Rp 1.250.000,50"): "." = thousands, "," = decimal -> "32200".
// With `groups`, the field shows "1.250.000,50" while somebody writes. The form still sends "1250000.50".
export default class extends Controller {
  static values = { groups: Boolean };

  connect() {
    this.onPaste = this.onPaste.bind(this);
    this.onBlur = this.onBlur.bind(this);
    this.onInput = this.onInput.bind(this);
    this.onFormData = this.onFormData.bind(this);

    this.input = this.element.querySelector('input[name$="[amount]"]');
    if (this.input) {
      // number inputs parse "32.200" as 32.2 before we can see it; use text.
      this.input.type = "text";
      this.input.inputMode = "decimal";
      this.input.removeAttribute("step");
      this.input.addEventListener("paste", this.onPaste);
      this.input.addEventListener("blur", this.onBlur);
      this.input.addEventListener("input", this.onInput);
      // Some browsers only say so at the end, such as for an accent that waits for its letter.
      this.input.addEventListener("compositionend", this.onInput);
      this.form = this.input.form;
      this.form?.addEventListener("formdata", this.onFormData);
      if (this.groupsValue) this.onBlur();
    }
  }

  disconnect() {
    if (!this.input) return;
    this.input.removeEventListener("paste", this.onPaste);
    this.input.removeEventListener("blur", this.onBlur);
    this.input.removeEventListener("input", this.onInput);
    this.input.removeEventListener("compositionend", this.onInput);
    this.form?.removeEventListener("formdata", this.onFormData);
  }

  // Runs on paste, on blur and on what is sent, so its own result must come out unchanged:
  // "Rp 1.250.000,50" -> "1250000.50" -> "1250000.50".
  normalize(text) {
    if (!/\d/.test(text)) return null;
    // Drop "Rp", spaces and stray separators ("Rp. 32.200", "32.200,-").
    const cleaned = text.replace(/[^\d.,]/g, "").replace(/^[.,]+|[.,]+$/g, "");
    // Exactly three digits after the last separator are thousands ("32.200"), otherwise decimals ("10,5"). Nothing
    // but a zero in front means decimals too ("0.500"), as on the server.
    const decimal = cleaned.match(/^0+[.,](\d+)$/) ?? cleaned.match(/[.,](\d{1,2}|\d{4,})$/);
    const whole = decimal ? cleaned.slice(0, -decimal[1].length - 1) : cleaned;
    return whole.replace(/[.,]/g, "") + (decimal ? `.${decimal[1]}` : "");
  }

  // "1250000.50" -> "1.250.000,50"
  written(normalized) {
    if (normalized === null || !this.groupsValue) return normalized;
    const [whole, decimals] = normalized.split(".");
    return this.grouped(whole) + (decimals === undefined ? "" : `,${decimals}`);
  }

  grouped(digits) {
    return digits.replace(/\B(?=(\d{3})+$)/g, ".");
  }

  apply(value) {
    this.shown = value ?? this.input.value;
    if (value === null || value === this.input.value) return;
    this.input.value = value;
    this.input.dispatchEvent(new Event("change", { bubbles: true }));
  }

  // Puts points between the thousands while somebody types digits. Whoever types a point or a comma knows how to
  // write the amount, so then nothing changes until the field is left: "10.5" must not become "105".
  onInput() {
    this.#dropOthers();
    if (!this.groupsValue) return;
    const text = this.input.value;
    const points = (value) => value.split(".").length;
    const isByHand = !/^[\d.]*$/.test(text) || points(text) > points(this.shown ?? "");
    if (isByHand) return;
    const caret = this.input.selectionStart ?? text.length;
    const after = text.slice(caret).replaceAll(".", "").length;
    const value = this.grouped(text.replaceAll(".", ""));
    this.shown = value;
    if (value === text) return;
    this.input.value = value;
    // The caret stays in front of the same digits.
    let position = value.length;
    for (let digits = 0; digits < after; position--) if (value[position - 1] !== ".") digits++;
    this.input.setSelectionRange(position, position);
  }

  // Takes out all that no amount has, such as letters. The caret stays where it was.
  #dropOthers() {
    const text = this.input.value;
    const clean = (value) => value.replace(/[^\d.,]/g, "");
    if (clean(text) === text) return;
    const position = clean(text.slice(0, this.input.selectionStart ?? text.length)).length;
    this.input.value = clean(text);
    this.input.setSelectionRange(position, position);
  }

  onPaste(event) {
    const value = this.normalize((event.clipboardData || window.clipboardData).getData("text"));
    if (value === null) return;
    event.preventDefault();
    this.apply(this.written(value));
  }

  onBlur() {
    this.apply(this.written(this.normalize(this.input.value)));
  }

  // Only what is sent changes. The field keeps its points while the form waits for the answer.
  onFormData({ formData }) {
    const value = this.normalize(this.input.value);
    if (value !== null && formData.has(this.input.name)) formData.set(this.input.name, value);
  }
}
