import { Controller } from "@hotwired/stimulus";
import { shown } from "services/money";

// Connects to data-controller="bulk-select"
export default class extends Controller {
  static targets = [
    "row",
    "group",
    "selectionBar",
    "selectionBarText",
    "bulkEditDrawerHeader",
    "page",
    // Only on phones.
    "count",
    "all",
    "actions",
    "sum",
  ];
  static values = {
    singularLabel: String,
    pluralLabel: String,
    selectedIds: { type: Array, default: [] },
    // Whether a phone shows the checkboxes. Larger screens always do.
    selecting: Boolean,
    // How amounts are written.
    currency: Object,
  };

  connect() {
    document.addEventListener("turbo:load", this._updateView);

    this._updateView();
  }

  disconnect() {
    document.removeEventListener("turbo:load", this._updateView);
  }

  bulkEditDrawerHeaderTargetConnected(element) {
    const headingTextEl = element.querySelector("h2");
    headingTextEl.innerText = `Edit ${
      this.selectedIdsValue.length
    } ${this._pluralizedResourceName()}`;
  }

  start() {
    this.selectingValue = true;
  }

  stop() {
    this.selectingValue = false;
    this.deselectAll();
  }

  selectingValueChanged() {
    this.element.toggleAttribute("data-selecting", this.selectingValue);
  }

  // While a phone shows the checkboxes, a tap anywhere on a row is enough, and opens nothing.
  pick(event) {
    if (!this.selectingValue || !this._isPhone()) return;
    const checkbox = event.target.closest("[data-entry-id]")?.querySelector("input[type='checkbox']");
    if (!checkbox || event.target === checkbox) return;
    event.preventDefault();
    event.stopPropagation();
    if (checkbox.disabled) return;
    checkbox.checked = !checkbox.checked;
    this.toggleRowSelection({ target: checkbox });
  }

  toggleAll() {
    if (this._isAllSelected()) {
      this.deselectAll();
    } else {
      this._selectAll();
    }
  }

  // The rows changed, so those that are gone cannot be selected anymore.
  refresh() {
    const ids = new Set(this.rowTargets.map((row) => row.dataset.id));
    this.selectedIdsValue = this.selectedIdsValue.filter((id) => ids.has(id));
    this._updateView();
  }

  submitBulkRequest(e) {
    const form = e.target.closest("form");
    const scope = e.params.scope;
    this._addHiddenFormInputsForSelectedIds(
      form,
      `${scope}[entry_ids][]`,
      this.selectedIdsValue,
    );
    form.requestSubmit();
  }

  togglePageSelection(e) {
    if (e.target.checked) {
      this._selectAll();
    } else {
      this.deselectAll();
    }
  }

  toggleGroupSelection(e) {
    const group = this.groupTargets.find((group) => group.contains(e.target));

    this._rowsForGroup(group).forEach((row) => {
      if (e.target.checked) {
        this._addToSelection(row.dataset.id);
      } else {
        this._removeFromSelection(row.dataset.id);
      }
    });
  }

  toggleRowSelection(e) {
    if (e.target.checked) {
      this._addToSelection(e.target.dataset.id);
    } else {
      this._removeFromSelection(e.target.dataset.id);
    }
  }

  deselectAll() {
    this.selectedIdsValue = [];
    this._updateView();
  }

  selectedIdsValueChanged() {
    this._updateView();
  }

  _addHiddenFormInputsForSelectedIds(form, paramName, transactionIds) {
    this._resetFormInputs(form, paramName);

    transactionIds.forEach((id) => {
      const input = document.createElement("input");
      input.type = "hidden";
      input.name = paramName;
      input.value = id;
      form.appendChild(input);
    });
  }

  _resetFormInputs(form, paramName) {
    const existingInputs = form.querySelectorAll(`input[name='${paramName}']`);
    existingInputs.forEach((input) => input.remove());
  }

  _rowsForGroup(group) {
    return this.rowTargets.filter(
      (row) => group.contains(row) && !row.disabled,
    );
  }

  _addToSelection(idToAdd) {
    this.selectedIdsValue = Array.from(
      new Set([...this.selectedIdsValue, idToAdd]),
    );
  }

  _removeFromSelection(idToRemove) {
    this.selectedIdsValue = this.selectedIdsValue.filter(
      (id) => id !== idToRemove,
    );
  }

  _selectAll() {
    this.selectedIdsValue = this.rowTargets
      .filter((t) => !t.disabled)
      .map((t) => t.dataset.id);
  }

  _updateView = () => {
    this._updateSelectionBar();
    this._updateGroups();
    this._updateRows();
    this._updatePhone();
  };

  _isPhone() {
    return !window.matchMedia("(min-width: 64rem)").matches;
  }

  _isAllSelected() {
    const rows = this.rowTargets.filter((row) => !row.disabled);
    return rows.length > 0 && rows.every((row) => this.selectedIdsValue.includes(row.dataset.id));
  }

  _updatePhone() {
    const isAll = this._isAllSelected();
    for (const checkbox of this.pageTargets) checkbox.checked = isAll;
    if (!this.hasActionsTarget) return;
    const count = this.selectedIdsValue.length;
    this.countTarget.textContent = `${count} selected`;
    this.allTarget.textContent = isAll ? "Select none" : "Select all";
    this.actionsTarget.toggleAttribute("inert", count === 0);
    this.sumTarget.textContent = this._sum();
  }

  // Empty for amounts in other currencies, which cannot be added up here.
  _sum() {
    const rows = this.rowTargets.filter((row) => this.selectedIdsValue.includes(row.dataset.id));
    if (rows.length === 0 || rows.some((row) => row.dataset.currency !== this.currencyValue.code)) return "";
    return shown(rows.reduce((sum, row) => sum + Number(row.dataset.amount), 0), this.currencyValue);
  }

  _updateSelectionBar() {
    const count = this.selectedIdsValue.length;
    this.selectionBarTextTarget.innerText = `${count} ${this._pluralizedResourceName()} selected`;
    this.selectionBarTarget.classList.toggle("hidden", count === 0);
    this.selectionBarTarget.querySelector("input[type='checkbox']").checked =
      count > 0;
  }

  _pluralizedResourceName() {
    if (this.selectedIdsValue.length === 1) {
      return this.singularLabelValue;
    }

    return this.pluralLabelValue;
  }

  _updateGroups() {
    this.groupTargets.forEach((group) => {
      const rows = this.rowTargets.filter(
        (row) => group.contains(row) && !row.disabled,
      );
      const groupSelected =
        rows.length > 0 &&
        rows.every((row) => this.selectedIdsValue.includes(row.dataset.id));
      group.querySelector("input[type='checkbox']").checked = groupSelected;
    });
  }

  _updateRows() {
    this.rowTargets.forEach((row) => {
      row.checked = this.selectedIdsValue.includes(row.dataset.id);
    });
  }
}
