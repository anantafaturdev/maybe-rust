import { Controller } from "@hotwired/stimulus";

// The configuration of a transaction import: how the direction of an amount is found.
export default class extends Controller {
  static targets = ["strategy", "signed", "custom", "column", "inflow"];
  // The different values of each column of the file.
  static values = { values: Object };

  changeStrategy() {
    const isCustom = this.strategyTarget.value === "custom_column";
    this.signedTarget.classList.toggle("hidden", isCustom);
    this.customTarget.classList.toggle("hidden", !isCustom);
  }

  changeColumn() {
    const values = this.valuesValue[this.columnTarget.value] ?? [];
    this.inflowTarget.replaceChildren(new Option("Select value", ""), ...values.map((value) => new Option(value, value)));
  }
}
