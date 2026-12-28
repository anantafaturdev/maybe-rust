// Writes an amount like `Amount::shown` does on the server. `currency` comes from `Currency::for_scripts`.
export function shown(amount, currency) {
  const { symbol, format, separator, delimiter, precision, hidesCents } = currency;
  const [whole, cents] = Math.abs(amount).toFixed(precision).split(".");
  const isWhole = cents === undefined || (hidesCents && Number(cents) === 0);
  const number = whole.replace(/\B(?=(\d{3})+$)/g, delimiter) + (isWhole ? "" : separator + cents);
  const isZero = Number(whole) === 0 && Number(cents ?? 0) === 0;
  return (amount < 0 && !isZero ? "-" : "") + format.replace("%n", () => number).replace("%u", () => symbol);
}
