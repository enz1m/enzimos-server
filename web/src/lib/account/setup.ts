// Accept the display format and the digits a phone keypad produces.
// Never turn an incomplete or mistyped code into a different guess.
export function setupCode(input: string): string | null {
  const match = input.trim().match(/^(\d{4})[ \u00a0–-]?(\d{4})[ \u00a0–-]?(\d{4})$/);
  return match ? match.slice(1).join("-") : null;
}
