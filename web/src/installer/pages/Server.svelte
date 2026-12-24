<script lang="ts">
  import Button from "../../lib/ui/Button.svelte";
  import TextField from "../../lib/ui/TextField.svelte";
  import Choices from "../Choices.svelte";
  import Frame from "../Frame.svelte";
  import { installer, type Draft } from "../installer.svelte";
  import type { Text } from "../texts";

  let { draft }: { draft: Draft } = $props();
  const { t, text } = installer;
  const fixed = $derived(draft.network.mode === "fixed" ? draft.network : null);
  // svelte-ignore state_referenced_locally
  let mode = $state<string>(draft.network.mode);
  // svelte-ignore state_referenced_locally
  let address = $state(fixed?.address ?? "");
  // svelte-ignore state_referenced_locally
  let gateway = $state(fixed?.gateway ?? "");
  // svelte-ignore state_referenced_locally
  let dns = $state(fixed?.dns.join(" ") ?? "");
  let problem = $state<Text | null>(null);
  const modes = [
    { value: "automatic", title: "network-auto", about: "network-auto-about" },
    { value: "fixed", title: "network-fixed", about: "" },
  ];

  const about = (...keys: string[]) => (problem && keys.includes(problem.key) ? text(problem) : undefined);
  const name = $derived(draft.hostname.trim().toLowerCase());

  // People know their address, not the length of its network.
  function complete() {
    address = address.trim();
    if (/^\d+(\.\d+){3}$/.test(address)) address += `/${installer.state?.networkLength ?? 24}`;
  }

  async function next(event: SubmitEvent) {
    event.preventDefault();
    complete();
    draft.hostname = name;
    draft.network = mode === "fixed" ? { mode: "fixed", address, gateway: gateway.trim(), dns: dns.split(/[\s,]+/).filter(Boolean) } : { mode: "automatic" };
    problem = (await installer.tell("draft", draft)) ?? (await installer.tell("check"));
    if (!problem) await installer.go("review");
  }
  // One message covers a wrong address, router or name server.
  const wrong = $derived(about("problem-address"));
  const value = $derived(problem?.args.find(([name]) => name === "value")?.[1]);
</script>

<Frame title={t("server-title")} step={3}>
  <form id="server" onsubmit={next}>
    <TextField label={t("server-name")} bind:value={draft.hostname} maxlength={63} autocomplete="off" hint={t("server-name-hint", { name })} error={about("problem-name")} />
    <section>
      <h2>{t("network")}</h2>
      <Choices options={modes} bind:value={mode} label={t("network")}>
        {#snippet item(option)}
          <span class="mode"><span>{t(option.title)}</span>{#if option.about}<span class="about">{t(option.about)}</span>{/if}</span>
        {/snippet}
      </Choices>
    </section>
    {#if mode === "fixed"}
      <div class="fields">
        <div onfocusout={complete}>
        <TextField label={t("network-address")} bind:value={address} autocomplete="off" hint={t("network-address-hint")} error={about("problem-prefix") ?? (value === address.trim().split("/")[0] ? wrong : undefined)} />
        </div>
        <TextField label={t("network-gateway")} bind:value={gateway} autocomplete="off" hint={t("network-gateway-hint")} error={about("problem-gateway") ?? (value === gateway.trim() ? wrong : undefined)} />
        <TextField label={t("network-dns")} bind:value={dns} autocomplete="off" hint={t("network-dns-hint")} error={value !== gateway.trim() && value !== address.trim().split("/")[0] ? wrong : undefined} />
      </div>
    {/if}
  </form>
  {#snippet buttons()}
    <Button size="lg" onclick={() => installer.go("disk")}>{t("back")}</Button>
    <Button variant="primary" size="lg" onclick={() => (document.getElementById("server") as HTMLFormElement).requestSubmit()}>{t("next")}</Button>
  {/snippet}
</Frame>

<style>
  form, .fields { display: flex; flex-direction: column; gap: var(--enz-space-8); }
  section { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  h2 { margin: 0; font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-medium); color: var(--enz-text-muted); }
  .mode { display: flex; flex-direction: column; gap: var(--enz-space-1); }
  .about { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
</style>
