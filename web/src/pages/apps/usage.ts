import { readable } from "svelte/store";
import { api, type AppSample as Sample } from "../../lib/api/client";
import { binaryBytes } from "../../lib/format";
import { t } from "../../lib/i18n";

// Share one Docker sample across the installed list and the open inspector.
export const usage = readable<Sample[]>([], (set) => {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout>;
  async function poll() {
    try {
      if (!document.hidden) {
        const sample = await api.appUsage();
        if (!stopped) set(sample);
      }
    } catch {
      if (!stopped) set([]);
    }
    if (!stopped) timer = setTimeout(poll, 5000);
  }
  void poll();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
});

export function totals(rows: Sample[], id: string) {
  const values = rows.filter((r) => r.app === id);
  if (!values.length || values.some((r) => r.cpuPercent == null || r.memoryBytes == null)) return "";
  return t("ops-totals", {
    cpu: values.reduce((n, r) => n + Number(r.cpuPercent), 0).toFixed(1),
    ram: binaryBytes(values.reduce((n, r) => n + Number(r.memoryBytes), 0)),
  });
}
