const LEAST = 8;

const allowed = (value: string, unavailable: string) => /^[ -~]{0,128}$/.test(value) && ![...value].some((c) => unavailable.includes(c));

export function validPassphrase(value: string, unavailable: string): boolean {
  return allowed(value, unavailable) && value.length >= LEAST && value === value.trim();
}

/** How many more characters a passphrase needs that is only too short, and 0 for an empty or wrong one. */
export function missingCharacters(value: string, unavailable: string): number {
  return value && allowed(value, unavailable) && value === value.trimStart() ? Math.max(0, LEAST - value.length) : 0;
}
