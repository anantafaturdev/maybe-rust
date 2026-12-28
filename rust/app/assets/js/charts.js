// Everything that draws charts. D3 is larger than all other scripts together, so controllers/index.js only loads this
// file on pages that have a chart.
import donut from "controllers/donut_chart_controller";
import sankey from "controllers/sankey_chart_controller";
import timeSeries from "controllers/time_series_chart_controller";

export default { "donut-chart": donut, "sankey-chart": sankey, "time-series-chart": timeSeries };
