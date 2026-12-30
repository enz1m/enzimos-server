export function validPassphrase(value: string, unavailable: string): boolean {
  return /^[ -~]{8,128}$/.test(value) && value === value.trim() && ![...value].some((c) => unavailable.includes(c));
}
