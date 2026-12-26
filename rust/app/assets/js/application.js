// Configure your import map in config/importmap.rb. Read more: https://github.com/rails/importmap-rails
import "@hotwired/turbo-rails";
import "controllers";

Turbo.StreamActions.redirect = function () {
  Turbo.visit(this.target);
};

// After a drawer saved something, the page behind it is out of date.
Turbo.StreamActions.reload_on_close = function () {
  for (const dialog of document.querySelectorAll("dialog[open]")) {
    dialog.setAttribute("data-DS--dialog-reload-on-close-value", "true");
  }
};
