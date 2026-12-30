import type { StorageOverview } from "../api/generated/StorageOverview";
import { readable } from "svelte/store";
import { api } from "../api/client";
import { t } from "../i18n";

export type Home = {
  name: string;
  label: string;
  pool: string;
  poolName?: string;
  area: string;
  active: boolean;
  available: boolean;
  protection?: "safe" | "superSafe" | "fast" | "fastMirror";
  preferred?: boolean;
  free?: number | null;
  withdrawal?: { reason: string };
};

export const poolName = (h: Home) => h.poolName ?? h.label.split(" · ")[0];
const internal = (name: string) => /^smart-[a-f0-9]{24}$/i.test(name);
export const level = (h: Home) => h.protection ?? h.label.split(" · ")[1] ?? "";
export const protection = (h: Home) => h.protection === "fastMirror" ? t("ui-smart-pool-fast-mirror")
  : h.protection ? t("folder-level-" + h.protection) : level(h);

export function homeLabel(homes: Home[], value: string) {
  const name = value.split("/")[0];
  const home = homes.find(h => h.name === name || h.pool === name);
  return (home ? poolName(home) : internal(name) ? t("ui-smart-pool-smart-pool") : name) + value.slice(name.length);
}

export function archivePool(homes: Home[], id: string) {
  const match = /^folder:(smart-[a-f0-9]{24})\/archives$/i.exec(id);
  return match && homeLabel(homes, match[1]);
}

export function equivalent(homes: Home[], value: string, other: string) {
  if (value === other) return true;
  const a = homes.find(h => h.name === value.split("/")[0]);
  const b = homes.find(h => h.name === other.split("/")[0]);
  return !!a && !!b && a.pool === b.pool && level(a) === level(b) && value.slice(a.name.length) === other.slice(b.name.length);
}

export function appPoolOrder(homes: Home[], storage: StorageOverview | null, preferred?: string) {
  function rank(name: string) {
    if (name === preferred) return 2;
    const home = homes.find(h => h.name === name);
    if (home) return Number(level(home).startsWith("fast") || home.label.includes(" · SSD cache · "));
    const members = storage?.disks.filter(d => d.role.kind === "pool" && d.role.pool === name);
    return Number(!!members?.length && members.every(d => !d.disk.rotational));
  }
  return (a: string, b: string) => rank(b) - rank(a);
}

export function homeOptions(homes: Home[], values: string[], keep: string[] = []) {
  const choices = new Map<string, { value: string; home?: Home }>();
  for (const value of values) {
    const name = value.split("/")[0];
    const home = homes.find(h => h.name === name);
    const key = home ? JSON.stringify([home.pool, level(home), value.slice(name.length)]) : value;
    const previous = choices.get(key);
    if (!previous || keep.includes(value) || (home?.preferred && !keep.includes(previous.value))) choices.set(key, { value, home });
  }
  const options = [...choices.values()];
  return options.map(({ value, home }) => {
    const distinct = home && options.some(o => o.home?.pool === home.pool && level(o.home) !== level(home));
    const label = home && value === home.name + "/archives" ? poolName(home) : homeLabel(homes, value);
    return { value, label: distinct ? label + " · " + protection(home) : label };
  });
}

export const backupHomes = readable<Home[]>([], set => {
  let active = true;
  api.appBackup<Home[]>("smart-homes").then(result => {
    if (active && Array.isArray(result)) set(result);
  }).catch(() => {});
  return () => { active = false; };
});
