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
