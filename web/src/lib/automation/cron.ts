const RANGES: ReadonlyArray<readonly [number, number]> = [
  [0, 59],
  [0, 23],
  [1, 31],
  [1, 12],
  [0, 7],
];

function parseNumber(text: string, low: number, high: number): number | null {
  if (!text || !/^[0-9]+$/.test(text)) return null;
  const value = Number(text);
  return Number.isSafeInteger(value) && value >= low && value <= high ? value : null;
}

function validField(text: string, low: number, high: number): boolean {
  for (const part of text.split(",")) {
    const slash = part.indexOf("/");
    let range = part;
    if (slash !== -1) {
      range = part.slice(0, slash);
      const stepPart = part.slice(slash + 1);
      if (range !== "*" && !range.includes("-")) return false;
      if (parseNumber(stepPart, 1, high - low + 1) === null) return false;
    }
    if (range === "*") continue;
    const dash = range.indexOf("-");
    if (dash !== -1) {
      const start = parseNumber(range.slice(0, dash), low, high);
      const end = parseNumber(range.slice(dash + 1), low, high);
      if (start === null || end === null || start > end) return false;
    } else if (parseNumber(range, low, high) === null) {
      return false;
    }
  }
  return true;
}

export function validateCron(expr: string): string {
  if (expr.length > 128 || /[\r\n]/.test(expr)) {
    return "Enter a 5-field cron schedule such as 0 2 * * *.";
  }
  const trimmed = expr.trim();
  if (!trimmed) return "";
  const fields = trimmed.split(/[ \t\f]+/);
  if (fields.length !== 5) {
    return "Cron schedule must have 5 fields: minute, hour, day, month, weekday (for example 0 2 * * *).";
  }
  for (let i = 0; i < 5; i++) {
    const [low, high] = RANGES[i];
    if (!validField(fields[i], low, high)) {
      return "Invalid cron schedule. Use numbers, *, ranges (1-5), steps (*/5), or lists (1,15).";
    }
  }
  return "";
}
