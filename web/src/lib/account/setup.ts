// Accept the display format and the digits a phone keypad produces.
// Never turn an incomplete or mistyped code into a different guess.
export function setupCode(input: string): string | null {
  const match = input.trim().match(/^(\d{4})[ \u00a0–-]?(\d{4})[ \u00a0–-]?(\d{4})$/);
  return match ? match.slice(1).join("-") : null;
}

export function watchConsoleSetup(health: () => Promise<{ setupRequired: boolean; starting: boolean }>, finish: () => void) {
  let active = true;
  async function check() {
    try {
      const status = await health();
      if (active && status.setupRequired === false && !status.starting) {
        finish();
        return;
      }
    } catch {
      // A transient connection failure says nothing about setup completion.
    }
    if (active) timer = setTimeout(check, 5000);
  }
  let timer = setTimeout(check, 5000);
  return () => {
    active = false;
    clearTimeout(timer);
  };
}

/** Where another device opens the dashboard: the local name and up to two
 * addresses, IPv4 when there is any. */
export function dashboardUrls(server: string, addresses: string[]): string[] {
  if (!addresses.length) return [];
  const v4 = addresses.filter((a) => !a.includes(":"));
  const shown = (v4.length ? v4 : addresses.map((a) => `[${a}]`)).slice(0, 2);
  return [...(server ? [`${server}.local`] : []), ...shown].map((host) => `https://${host}`);
}
