import { Controller } from "@hotwired/stimulus";

function toLocalDateString(date) {
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

export default class extends Controller {
  static targets = ["date"];

  handleChange(event) {
    const target = event.target;
    if (!target.value) return;
    this.dateTarget.value = target.value;
  }

  handleClick(event) {
    const btn = event.target;
    const { value } = btn.dataset;
    if (!value) return;
    const today = new Date();
    const mapping = {
      today: toLocalDateString(today),
      "1_day_ago": toLocalDateString(new Date(today.getTime() - 86400000)),
      "2_days_ago": toLocalDateString(new Date(today.getTime() - 2 * 86400000)),
    };
    const iso = mapping[value.toLowerCase()];
    if (iso) {
      this.dateTarget.value = iso;
    }
  }
}
