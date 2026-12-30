export function validPassphrase(value: string, unavailable: string): boolean {
  return /^[ -~]{1,128}$/.test(value) && value === value.trim() && ![...value].some((c) => unavailable.includes(c));
}
