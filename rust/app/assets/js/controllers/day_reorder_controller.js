import { Controller } from "@hotwired/stimulus"

// Drag transactions up/down within the same day; the new order is saved on drop.
// Rows must carry data-entry-id, data-entry-date and data-day-reorder-target="row".
export default class extends Controller {
  static values = { url: String }

  connect() {
    this.dragged = null
    this.onDragStart = this.onDragStart.bind(this)
    this.onDragOver = this.onDragOver.bind(this)
    this.onDrop = this.onDrop.bind(this)
    this.onDragEnd = this.onDragEnd.bind(this)
    this.element.addEventListener("dragstart", this.onDragStart)
    this.element.addEventListener("dragover", this.onDragOver)
    this.element.addEventListener("drop", this.onDrop)
    this.element.addEventListener("dragend", this.onDragEnd)
  }

  disconnect() {
    this.element.removeEventListener("dragstart", this.onDragStart)
    this.element.removeEventListener("dragover", this.onDragOver)
    this.element.removeEventListener("drop", this.onDrop)
    this.element.removeEventListener("dragend", this.onDragEnd)
  }

  rowOf(node) {
    return node && node.closest ? node.closest("[data-entry-id]") : null
  }

  // Move the whole Turbo frame that wraps the row, so the row stays inside its own frame.
  unitOf(row) {
    return row.closest("turbo-frame") || row
  }

  onDragStart(event) {
    const row = this.rowOf(event.target)
    if (!row) return
    this.dragged = row
    this.moved = false
    row.classList.add("opacity-60")
    event.dataTransfer.effectAllowed = "move"
    event.dataTransfer.setData("text/plain", row.dataset.entryId)
  }

  onDragOver(event) {
    if (!this.dragged) return
    const target = this.rowOf(event.target)
    // Only reorder within the same date.
    if (!target || target === this.dragged || target.dataset.entryDate !== this.dragged.dataset.entryDate) return

    event.preventDefault()
    const targetUnit = this.unitOf(target)
    const draggedUnit = this.unitOf(this.dragged)
    const box = targetUnit.getBoundingClientRect()
    const after = event.clientY > box.top + box.height / 2
    const parent = targetUnit.parentNode
    const before = after ? targetUnit.nextSibling : targetUnit
    if (draggedUnit !== before && draggedUnit.nextSibling !== before) {
      parent.insertBefore(draggedUnit, before)
      this.moved = true
    }
  }

  onDrop(event) {
    if (!this.dragged) return
    event.preventDefault()
  }

  // Save after the drag finishes, when the DOM shows the final order.
  onDragEnd() {
    if (!this.dragged) return
    const date = this.dragged.dataset.entryDate
    this.dragged.classList.remove("opacity-60")
    const moved = this.moved
    this.dragged = null
    if (moved) this.save(date)
  }

  async save(date) {
    const ids = Array.from(this.element.querySelectorAll("[data-entry-id]"))
      .filter((row) => row.dataset.entryDate === date)
      .map((row) => row.dataset.entryId)

    const form = new URLSearchParams({ date })
    for (const id of ids) form.append("entry_ids[]", id)
    const response = await fetch(this.urlValue, {
      method: "POST",
      headers: { Accept: "application/json" },
      body: form
    })
    if (!response.ok) console.error("Could not save transaction order", response.status)
  }
}
