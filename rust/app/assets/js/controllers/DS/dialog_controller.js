import { Controller } from "@hotwired/stimulus";

// Connects to data-controller="dialog"
export default class extends Controller {
  static targets = ["content"]

  static values = {
    autoOpen: { type: Boolean, default: false },
    reloadOnClose: { type: Boolean, default: false },
  };

  connect() {
    if (this.element.open) return;
    if (this.autoOpenValue) {
      this.element.showModal();
      // That focused the field with "autofocus". Turbo would do it again a moment later, when somebody can already be
      // writing in another field.
      for (const field of this.element.querySelectorAll("[autofocus]")) field.removeAttribute("autofocus");
    }
  }
  
  // If the user clicks anywhere outside of the visible content, close the dialog
  clickOutside(e) {
    if (!this.contentTarget.contains(e.target)) {
      this.close();
    }
  }

  close() {
    this.element.close();
    // A dialog that was opened by its address, such as from the icon of the app on a phone, has no page behind it.
    if (this.element.closest("[data-dialog-page]")) {
      Turbo.visit("/");
      return;
    }

    if (this.reloadOnCloseValue) {
      Turbo.visit(window.location.href);
    }
  }
}
