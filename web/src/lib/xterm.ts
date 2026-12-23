import "@xterm/xterm/css/xterm.css";
import { FitAddon } from "@xterm/addon-fit";
import { Terminal, type ITerminalOptions } from "@xterm/xterm";

/**
 * Shows a terminal in `host` and keeps it as large as `host`. Every terminal is opened
 * here: what runs inside isn't trusted, so its output can't make links (OSC 8) or reach
 * the clipboard (OSC 52).
 */
export function openTerminal(host: HTMLElement, options: ITerminalOptions) {
  const term = new Terminal({ ...options, linkHandler: { activate() {} } });
  for (const id of [8, 52]) term.parser.registerOscHandler(id, () => true);
  const fit = new FitAddon();
  term.loadAddon(fit);
  term.open(host);
  const resize = new ResizeObserver(() => fit.fit());
  resize.observe(host);
  return {
    term,
    fit: () => fit.fit(),
    dispose() {
      resize.disconnect();
      term.dispose();
    },
  };
}
