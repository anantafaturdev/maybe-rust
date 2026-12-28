import { application } from "controllers/application";
// Made by build.mjs from the files in this folder.
import controllers from "all-controllers";

const register = (list) => {
  for (const [name, controller] of Object.entries(list)) application.register(name, controller);
};
register(controllers);

// Charts can also appear later, for example with a part of a page that Turbo loads.
const CHART = '[data-controller~="donut-chart"], [data-controller~="sankey-chart"], [data-controller~="time-series-chart"]';
const observer = new MutationObserver(loadCharts);
function watch() {
  observer.observe(document.documentElement, { childList: true, subtree: true });
  loadCharts();
}
function loadCharts() {
  if (!document.querySelector(CHART)) return;
  observer.disconnect();
  import("charts").then(({ default: charts }) => register(charts)).catch((error) => {
    // Such as without a connection. The next page tries again.
    console.error("The charts could not be loaded", error);
    document.addEventListener("turbo:load", watch, { once: true });
  });
}
watch();
