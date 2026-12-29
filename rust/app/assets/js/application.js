// The first script of every page. See build.mjs.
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

// A drawer saves every change at once, so the message with "Undo" comes when it closes. The category menu has no
// drawer, so there it comes right away. The message of a later change replaces the one before.
Turbo.StreamActions.undo_on_close = function () {
  const message = this.templateContent;
  const dialog = document.querySelector("#drawer dialog[open], #modal dialog[open]");
  if (!dialog) {
    showUndo(message);
    return;
  }
  if (dialog.undo === undefined) {
    dialog.addEventListener(
      "close",
      () => {
        // The page can be about to load again, which would take the message away.
        const reloads =
          dialog.getAttribute("data-DS--dialog-reload-on-close-value") === "true" || dialog.closest("[data-dialog-page]");
        if (reloads) document.addEventListener("turbo:load", () => showUndo(dialog.undo), { once: true });
        else showUndo(dialog.undo);
      },
      { once: true },
    );
  }
  dialog.undo = message;
};

function showUndo(message) {
  const tray = document.getElementById("notification-tray");
  for (const old of tray.querySelectorAll('form[action^="/deleted/"]')) old.parentElement.remove();
  tray.prepend(message);
}

// Signed-in pages listen for changes that happen in the background, such as a sync or the Gmail import.
let live;
let liveRetry;
function listen() {
  const path = document.querySelector('meta[name="live-updates"]')?.content;
  if (!path) {
    live?.close();
    live = undefined;
    return;
  }
  if (live && live.readyState <= WebSocket.OPEN) return;
  const socket = new WebSocket(`${location.protocol === "https:" ? "wss" : "ws"}://${location.host}${path}`);
  live = socket;
  Turbo.session.connectStreamSource(socket);
  socket.addEventListener("close", () => {
    Turbo.session.disconnectStreamSource(socket);
    clearTimeout(liveRetry);
    if (live === socket) liveRetry = setTimeout(listen, 5000);
  });
}
document.addEventListener("turbo:load", listen);
