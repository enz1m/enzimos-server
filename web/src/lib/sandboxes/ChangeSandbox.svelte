<script lang="ts">
  import type { Sandbox } from "../api/generated/Sandbox";
  import type { SandboxLimits } from "../api/generated/SandboxLimits";
  import type { SandboxReach } from "../api/generated/SandboxReach";
  import { untilTime } from "../format";
  import { t } from "../i18n";
  import { Button, Dialog, SelectField } from "../ui";
  import { IDLE_MINUTES, KEEP_DAYS, sizes, upTo } from "./choices";
  import { source } from "./source";
  import { days, explain, inGb, minutes, reachOptions, sizeName, sizeText } from "./texts";

  let { open = $bindable(false), sandbox, limits, onchanged }: { open?: boolean; sandbox: Sandbox; limits: SandboxLimits; onchanged: () => void } = $props();

  let idle = $state("");
  let keep = $state("");
  let reach = $state("");
  let size = $state("");
  let busy = $state(false);
  let error = $state("");

  const key = (s: { cpus: number; memoryMib: number }) => `${s.cpus}/${s.memoryMib}`;

  let shown = false;
  $effect.pre(() => {
    if (open && !shown) {
      idle = String(sandbox.idleMinutes);
      keep = String(sandbox.keepDays);
      reach = sandbox.reach;
      size = key(sandbox);
      error = "";
    }
    shown = open;
  });

  const choices = $derived.by(() => {
    const known = sizes(limits).map((s) => ({ cpus: s.cpus, memoryMib: s.memoryMib }));
    return known.some((s) => key(s) === key(sandbox)) ? known : [{ cpus: sandbox.cpus, memoryMib: sandbox.memoryMib }, ...known];
  });
  const keptSeconds = (days: number) => Math.max(3600, days * 86400);
  const deletedAt = $derived.by(() => {
    if (!sandbox.deletedAt || !keep || Number(keep) === sandbox.keepDays) return sandbox.deletedAt;
    const from = Number(keep) < sandbox.keepDays ? Date.now() / 1000 : sandbox.deletedAt - keptSeconds(sandbox.keepDays);
    return from + keptSeconds(Number(keep));
  });
  const facts = $derived([
    ...(sandbox.load ? [{ label: t("sandbox-memory-used"), value: t("sandbox-of", { used: inGb(sandbox.load.memoryMib), total: inGb(sandbox.memoryMib) }) }] : []),
    { label: t("sandbox-storage-used"), value: t("sandbox-of", { used: inGb(sandbox.storageMib), total: sandbox.diskGib }) },
    ...(sandbox.stopsAt ? [{ label: t("sandbox-stops-label"), value: untilTime(sandbox.stopsAt) }] : []),
    ...(deletedAt ? [{ label: t("sandbox-deleted-label"), value: untilTime(deletedAt) }] : []),
  ]);

  async function save() {
    const chosen = choices.find((s) => key(s) === size) ?? sandbox;
    busy = true;
    error = "";
    try {
      await source.change(sandbox.id, {
        cpus: chosen.cpus,
        memoryMib: chosen.memoryMib,
        reach: reach as SandboxReach,
        idleMinutes: Number(idle),
        keepDays: Number(keep),
      });
      open = false;
      onchanged();
    } catch (e) {
      error = explain(e);
    } finally {
      busy = false;
    }
  }
</script>

<Dialog bind:open icon="settings" title={t("sandbox-change-title", { name: sandbox.name })} dismissible={!busy} {facts}>
  <div class="stack">
    <div class="two">
      <SelectField label={t("sandbox-idle")} bind:value={idle} options={upTo(IDLE_MINUTES, 480, sandbox.idleMinutes).map((n) => ({ value: String(n), label: minutes(n) }))} />
      <SelectField label={t("sandbox-keep")} bind:value={keep} options={upTo(KEEP_DAYS, limits.maxKeepDays, sandbox.keepDays).map((n) => ({ value: String(n), label: days(n) }))} />
    </div>
    <SelectField label={t("sandbox-network")} bind:value={reach} options={reachOptions(limits.homeAllowed, sandbox.reach)} />
    <SelectField label={t("sandbox-size")} bind:value={size} hint={sandbox.startedAt ? t("sandbox-after-restart") : undefined} options={choices.map((s) => ({ value: key(s), label: `${sizeName(s)} · ${sizeText(s)}` }))} />
    {#if error}<p class="error" role="alert">{error}</p>{/if}
  </div>
  {#snippet actions()}
    <Button disabled={busy} onclick={() => (open = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={busy} onclick={save}>{t("settings-save")}</Button>
  {/snippet}
</Dialog>

<style>
  .stack { display: grid; grid-template-columns: minmax(0, 1fr); gap: 14px; }
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px; }
  .error { margin: 0; color: var(--enz-tone-error-fg); }
</style>
