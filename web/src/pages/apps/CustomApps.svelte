<script lang="ts">
  import { onMount, tick } from "svelte";
  import { t } from "../../lib/i18n";
  import { customReason, customReasonText, describe } from "../../lib/errors";
  import { homeLabel, type Home } from "../../lib/storage/WorkloadHomes.svelte";
  import { Button, Icon, IconButton, Question, Segmented, SelectField, Switch, TextArea, TextField } from "../../lib/ui";
  import { full, ImportError, parse, service, type Mount, type Port, type Remark, type Service, type Stack } from "./import";
  import { keptDetails, keptName, send, type Inventory, type Kept, type Review, type Task } from "./custom";
  import CustomReview from "./CustomReview.svelte";

  let { homes = [], inventory, task, onclose }: {
    homes?: Home[];
    inventory: Inventory;
    task: Task;
    /** `id` is the app that was saved, if one was. */
    onclose: (id?: string) => void;
  } = $props();

  const EXAMPLE = "docker run -d -p 8080:8080 busybox:1.37 httpd -f -p 8080 -h /tmp";
  const DEFAULT_REGISTRIES = ["ghcr.io", "docker.io", "lscr.io"];
  /** Ports the server uses itself. */
  const RESERVED = [5353, 8443, 8471];

  const existing = $derived(task.kind === "add" ? undefined : task.app);
  let draft = $state<Stack>({ version: 1, name: "", pool: "", dataGib: 10, registries: [], services: { app: service("") } });
  let secrets = $state<Record<string, Record<string, string>>>({});
  let how = $state<"paste" | "hand">("paste");
  /** The pasted text was read and the form shows what it says. */
  let converted = $state(false);
  let raw = $state("");
  let notes = $state<string[]>([]);
  let unread = $state<string[]>([]);
  let more = $state<Record<string, boolean>>({});
  let newSetting = $state<Record<string, string | undefined>>({});
  let askRegistry = $state(false);

  /** What to correct, by field, and what is about no single field. */
  let problems = $state<Record<string, string>>({});
  let error = $state("");
  let missingFolders = $state<{ service: string; folders: string[] }>();
  let busy = $state(false);

  /** Data of removed apps, and the one this app is to start with. */
  let keptRows = $state.raw<Kept[]>([]);
  let keptId = $state("");
  const keptHere = $derived.by(() => {
    const same = (k: Kept) => !!k.name && k.name.toLowerCase() === draft.name.trim().toLowerCase();
    return keptRows.filter((k) => k.pool === draft.pool).sort((a, b) => Number(same(b)) - Number(same(a)) || (b.removed ?? 0) - (a.removed ?? 0));
  });
  const kept = $derived(keptHere.find((k) => k.id === keptId));

  let review = $state.raw<Review>();
  let request: { read_only_system?: Record<string, boolean>; [key: string]: unknown } = {};
  let retained = $state<string[]>([]);

  const services = $derived(Object.entries(draft.services));
  const several = $derived(services.length > 1);
  const needsFull = $derived(services.some(([, s]) => full(s)));
  const registries = $derived([
    ...new Set(services.map(([, s]) => (s.image.includes("/") ? s.image.split("/")[0] : "")).filter((r) => r.includes(".") && !DEFAULT_REGISTRIES.includes(r))),
  ]);
  const showForm = $derived(how === "hand" || converted);

  async function loadKept() {
    try {
      keptRows = (await send<{ kept: Kept[] }>("kept")).kept;
    } catch {
      keptRows = [];
    }
  }

  /** Points the app's folders at the ones that had the same place before. */
  function useKept(id: string) {
    keptId = id;
    if (!kept) return;
    draft.dataGib = Math.max(draft.dataGib, kept.dataGib);
    for (const m of services.flatMap(([, s]) => s.mounts)) {
      const before = m.kind === "data" && kept.folders.find((f) => f.target === m.target);
      if (before) m.source = before.name;
    }
  }

  onMount(() => {
    if (task.kind === "add" && inventory.kept) void loadKept();
    if (task.kind === "review") {
      void run(() => inspect());
      return;
    }
    if (task.kind === "add" && task.recovered) {
      draft = task.recovered.stack;
      secrets = task.recovered.secrets;
      how = "hand";
      return;
    }
    const saved = existing?.plan.stack;
    draft.name = saved?.name ?? "";
    draft.pool = saved?.pool ?? inventory.pools[0] ?? "";
    draft.dataGib = saved?.dataGib ?? 10;
    // The server doesn't tell the values of settings, so an app with some needs its text again.
    if (task.kind === "replace" && task.root && saved && !Object.values(saved.services).some((s) => Object.keys(s.environment).length)) {
      const copy: Stack = JSON.parse(JSON.stringify(saved, (_, value) => value ?? undefined));
      for (const s of Object.values(copy.services)) s.environment = {};
      draft = copy;
      how = "hand";
      void showRoot();
    }
  });

  /** Brings the setting into view that the app's page pointed to. It stays off until it is switched on here. */
  async function showRoot() {
    if (task.kind !== "replace" || !task.root) return;
    const at = services.findIndex(([key]) => key === (task as { root?: string }).root);
    more[services[Math.max(at, 0)][0]] = true;
    await tick();
    const setting = document.querySelectorAll<HTMLElement>("[data-root] button")[Math.max(at, 0)];
    setting?.scrollIntoView({ block: "center" });
    setting?.focus();
  }

  async function run(work: () => Promise<void>) {
    if (busy) return;
    busy = true;
    error = "";
    try {
      await work();
    } catch (e) {
      explain(e);
    } finally {
      busy = false;
    }
  }

  /** Puts a refusal at the field it is about. */
  function explain(e: unknown) {
    const reason = customReason(e);
    if (reason?.code === "data-exists") {
      retained = (reason.detail ?? "").split(", ");
      return;
    }
    if (!reason || task.kind === "review") {
      error = describe(e);
      return;
    }
    const key = reason.service && draft.services[reason.service] ? reason.service : services[0][0];
    const text = customReasonText(reason);
    const portAt = (match: (p: Port) => boolean) => services.flatMap(([k, s]) => s.ports.map((p, i) => ({ id: `port:${k}:${i}`, p }))).find(({ p }) => match(p))?.id;
    let field: string | undefined;
    if (["image-name", "not-found", "platform", "download", "too-big"].includes(reason.code)) field = "image:" + key;
    else if (reason.code === "port-taken") field = portAt((p) => String(p.published) === reason.detail);
    else if (reason.code === "address-taken") field = "address";
    else if (reason.code === "kept-larger") field = "limit";
    const folders = reason.code === "folders-missing" ? (reason.detail ?? "").split(", ").filter(Boolean) : [];
    if (folders.length) {
      missingFolders = { service: key, folders };
      error = t("custom-form-check");
    } else if (field) problems = { ...problems, [field]: text };
    else error = [several ? reason.service : "", text].filter(Boolean).join(": ");
    if (reason.code === "kept-gone") void loadKept();
    if (["limits", "address-taken", "device"].includes(reason.code)) more[key] = true;
  }

  /** Names the part only where the text has several. */
  function remark({ code, service, field, args }: Remark, _: number, all: Remark[]) {
    const where = [new Set(all.map((r) => r.service)).size > 1 || several ? service : "", field].filter(Boolean).join(" · ");
    return (where ? where + ": " : "") + t("ui-custom-import-" + code, args);
  }

  /** A name to start with, from the text itself: calibre-web is Calibre-Web. */
  function suggestedName(stack: Stack) {
    const [[key, { image }]] = Object.entries(stack.services);
    const name = ["app", "web", "server"].includes(key) ? image.split("/").pop()!.split(/[:@]/)[0] : key;
    return name.replace(/(^|[-_])([a-z])/g, (_, dash, letter) => (dash === "_" ? " " : dash) + letter.toUpperCase());
  }

  function convert() {
    unread = [];
    try {
      const read = parse(raw, draft.name, draft.pool, draft.dataGib, existing?.plan.stack);
      draft = read.stack;
      draft.name ||= suggestedName(read.stack);
      notes = [...(read.restarts ? [t("ui-custom-apps-restarts-by-itself")] : []), ...read.notes.map(remark)];
      secrets = Object.fromEntries(Object.keys(draft.services).map((key) => [key, {}]));
      problems = {};
      error = "";
      converted = true;
      useKept(keptId);
      void showRoot();
    } catch (e) {
      if (!(e instanceof ImportError)) throw e;
      unread = e.remarks.map(remark);
    }
  }

  function check() {
    const found: Record<string, string> = {};
    const empty = t("custom-form-required");
    if (!draft.name.trim()) found.name = empty;
    const used = new Set<string>();
    for (const [key, s] of services) {
      if (!s.image.trim()) found["image:" + key] = empty;
      s.ports.forEach((p, i) => {
        const port = p.published + "/" + p.protocol;
        if (!(p.published >= 1024 && p.published <= 65535) || RESERVED.includes(p.published)) found[`port:${key}:${i}`] = t("custom-refusal-port");
        else if (used.has(port)) found[`port:${key}:${i}`] = t("custom-form-port-twice");
        if (!(p.target >= 1 && p.target <= 65535)) found[`target-port:${key}:${i}`] = empty;
        used.add(port);
      });
      s.mounts.forEach((m, i) => {
        if (!m.source) found[`source:${key}:${i}`] = empty;
        else if (m.kind === "data" && !/^[a-z0-9][a-z0-9_-]{0,47}$/.test(m.source)) found[`source:${key}:${i}`] = t("ui-custom-import-service-name");
        if (!/^\/[^:]*$/.test(m.target) || m.target === "/") found[`target:${key}:${i}`] = t("custom-form-path");
      });
      const kept = existing?.plan.stack.services[key]?.secrets ?? [];
      for (const name of s.secrets) if (!secrets[key]?.[name] && !kept.includes(name)) found[`secret:${key}:${name}`] = empty;
    }
    problems = found;
    return !Object.keys(found).length;
  }

  function submit() {
    missingFolders = undefined;
    error = "";
    if (!check()) return;
    void run(() => inspect());
  }

  async function inspect(confirm_reuse: string[] = []) {
    const base = existing ? { id: existing.id, revision: existing.revision } : {};
    // An empty field keeps the saved password.
    const entered = Object.fromEntries(Object.entries(secrets).map(([key, values]) => [key, Object.fromEntries(Object.entries(values).filter(([, value]) => value))]));
    const body = task.kind === "review"
      ? { ...base, previous_definition: !!task.prior, confirm_reuse, ...(task.writable ? { read_only_system: Object.fromEntries(task.writable.map((key) => [key, false])) } : {}) }
      : { ...base, previous_definition: false, stack: { ...draft, registries: askRegistry ? registries : [] }, secrets: entered, confirm_reuse, ...(kept ? { kept: kept.id } : {}) };
    review = await send<Review>("review", body);
    request = body;
    retained = [];
  }

  async function setReadOnly(key: string, on: boolean) {
    if (!review) return;
    const next = { ...request, confirm_reuse: review.plan.confirmed_reuse ?? [], read_only_system: { ...request.read_only_system, [key]: on } };
    review = await send<Review>("review", next);
    request = next;
    if (task.kind !== "review") draft.services[key].readOnlySystem = on;
  }

  function leaveReview() {
    review = undefined;
    if (task.kind === "review") onclose();
  }

  const set = (s: Service, field: "command" | "entrypoint", text: string) => {
    const lines = text.split("\n").filter(Boolean);
    s[field] = lines.length ? lines : undefined;
  };
  const freeName = (key: string, target = "") => {
    const taken = services.flatMap(([, s]) => s.mounts.map((m) => m.source));
    const wanted = target.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 40) || key + "-data";
    let name = wanted;
    for (let n = 2; taken.includes(name); n++) name = wanted + "-" + n;
    return name;
  };
  function addFolders(key: string, targets: string[]) {
    for (const target of targets) draft.services[key].mounts.push({ kind: "data", source: freeName(key, target), target, readOnly: false });
    missingFolders = undefined;
    error = "";
  }
  function addSetting(key: string, s: Service) {
    const name = newSetting[key] ?? "";
    if (!/^[A-Za-z_][A-Za-z_0-9]*$/.test(name) || name in s.environment || s.secrets.includes(name)) {
      problems = { ...problems, ["setting:" + key]: t("ui-custom-apps-use-a-unique-variable-name") };
      return;
    }
    delete problems["setting:" + key];
    newSetting[key] = undefined;
    if (/password|token|key|secret|credential/i.test(name)) keepSecret(key, s, name);
    else s.environment[name] = "";
  }
  function keepSecret(key: string, s: Service, name: string) {
    delete s.environment[name];
    s.secrets.push(name);
    (secrets[key] ??= {})[name] = "";
  }
</script>

{#snippet numberField(label: string, get: () => number, set: (value: number) => void, field = "", hint = "")}
  <TextField {label} type="number" bind:value={() => String(get() || ""), (value) => set(Number(value))} error={problems[field]} hint={hint || undefined} />
{/snippet}

{#snippet option(label: string, hint: string, get: () => boolean, set: (on: boolean) => void)}
  <div class="option">
    <span><strong>{label}</strong>{#if hint}<span class="hint">{hint}</span>{/if}</span>
    <Switch {label} bind:checked={get, set} />
  </div>
{/snippet}

{#snippet folder(key: string, s: Service, m: Mount, i: number)}
  <div class="line folder">
    <SelectField label={t("ui-custom-apps-access")} bind:value={() => m.kind, (kind) => { m.kind = kind as Mount["kind"]; m.source = ""; m.readOnly = kind !== "data"; }}
      options={[{ value: "data", label: t("ui-custom-apps-app-data") }, { value: "share", label: t("ui-custom-apps-share") }, { value: "host", label: t("custom-app-server-folder") }]} hint={m.kind === "host" ? t("custom-app-full") : undefined} />
    {#if m.kind === "share"}
      <SelectField label={t("ui-custom-apps-share")} bind:value={m.source} hint={problems[`source:${key}:${i}`]} options={[{ value: "", label: t("ui-custom-apps-select") }, ...inventory.shares.map((share) => ({ value: share, label: share }))]} />
    {:else}
      <TextField label={t(m.kind === "host" ? "custom-app-server-folder" : "custom-form-folder-name")} bind:value={m.source} error={problems[`source:${key}:${i}`]} />
    {/if}
    <TextField label={t("ui-custom-apps-destination")} bind:value={m.target} error={problems[`target:${key}:${i}`]} />
    <SelectField label={t("custom-app-access")} bind:value={() => (m.readOnly ? "read" : "write"), (value) => (m.readOnly = value === "read")}
      options={[{ value: "write", label: t("ui-custom-apps-can-write") }, { value: "read", label: t("ui-custom-apps-read-only") }]} />
    <span class="remove"><IconButton icon="x" label={t("ui-custom-apps-remove-folder")} onclick={() => s.mounts.splice(i, 1)} /></span>
  </div>
{/snippet}

{#snippet part(key: string, s: Service)}
  <div class="part">
    <div class="head">
      <h3>{t("custom-form-folders")}</h3>
      <Button icon="plus" onclick={() => s.mounts.push({ kind: "data", source: freeName(key), target: "", readOnly: false })}>{t("ui-custom-apps-add-folder")}</Button>
    </div>
    {#if missingFolders?.service === key}
      <div class="note error" role="alert">
        <Icon name="triangle-alert" size={16} />
        <div><span>{t("custom-refusal-folders-missing", { detail: missingFolders.folders.join(", ") })}</span><Button onclick={() => addFolders(key, missingFolders!.folders)}>{t("custom-form-add-missing")}</Button></div>
      </div>
    {/if}
    <div class="box">
      {#each s.mounts as m, i}{@render folder(key, s, m, i)}{:else}<p class="hint">{t("custom-form-no-folders")}</p>{/each}
    </div>
  </div>

  <div class="part">
    <div class="head">
      <h3>{t("custom-form-page-settings")}</h3>
      <span class="buttons">
        {#if !draft.lan && !s.hostNetwork}<Button icon="plus" onclick={() => s.ports.push({ hostIp: "0.0.0.0", published: 8080, target: 8080, protocol: "tcp" })}>{t("ui-custom-apps-publish-a-port")}</Button>{/if}
        <Button icon="plus" onclick={() => (newSetting[key] ??= "")}>{t("ui-custom-apps-add-variable")}</Button>
      </span>
    </div>
    <div class="box">
      {#each s.ports as p, i}
        <div class="line port">
          {@render numberField(t("ui-custom-apps-host-port"), () => p.published, (v) => (p.published = v), `port:${key}:${i}`)}
          {@render numberField(t("ui-custom-apps-container-port"), () => p.target, (v) => (p.target = v), `target-port:${key}:${i}`)}
          <SelectField label={t("custom-form-port-kind")} bind:value={p.protocol} options={[{ value: "tcp", label: t("custom-form-port-page") }, { value: "udp", label: "UDP" }]} />
          <span class="remove"><IconButton icon="x" label={t("ui-custom-apps-remove-port")} onclick={() => s.ports.splice(i, 1)} /></span>
        </div>
      {/each}
      {#each Object.keys(s.environment) as name (name)}
        <div class="line setting">
          <TextField label={name} bind:value={s.environment[name]} />
          <span class="remove">
            <IconButton icon="lock" label={t("custom-form-keep-secret", { name })} onclick={() => keepSecret(key, s, name)} />
            <IconButton icon="x" label={t("custom-form-remove-setting", { name })} onclick={() => delete s.environment[name]} />
          </span>
        </div>
      {/each}
      {#each s.secrets as name, i (name)}
        <div class="line setting">
          <TextField label={name} type="password" autocomplete="new-password" hint={t("custom-form-secret-hint")} error={problems[`secret:${key}:${name}`]}
            bind:value={() => secrets[key]?.[name] ?? "", (value) => ((secrets[key] ??= {})[name] = value)} />
          <span class="remove"><IconButton icon="x" label={t("custom-form-remove-setting", { name })} onclick={() => { s.secrets.splice(i, 1); delete secrets[key]?.[name]; }} /></span>
        </div>
      {/each}
      {#if newSetting[key] !== undefined}
        <form class="line setting" onsubmit={(e) => { e.preventDefault(); addSetting(key, s); }}>
          <TextField label={t("ui-custom-apps-environment-variable-name")} bind:value={() => newSetting[key] ?? "", (value) => (newSetting[key] = value)} error={problems["setting:" + key]} />
          <span class="remove"><Button type="submit">{t("custom-form-add")}</Button></span>
        </form>
      {:else if !s.ports.length && !s.secrets.length && !Object.keys(s.environment).length}
        <p class="hint">{t("custom-form-no-settings")}</p>
      {/if}
    </div>
  </div>

  <div class="part">
    <h3>{t("custom-form-limits")}</h3>
    <div class="box">
      <button type="button" class="more" aria-expanded={!!more[key]} onclick={() => (more[key] = !more[key])}>
        <span><strong>{t("custom-form-more")}</strong><span class="hint">{t("custom-form-more-hint", { memory: String(s.memoryMib), cpus: s.cpus })}</span></span>
        <Icon name={more[key] ? "chevron-down" : "chevron-right"} size={16} />
      </button>
      {#if more[key]}
        <div class="two">
          {@render numberField(t("ui-custom-apps-memory-mib"), () => s.memoryMib, (v) => (s.memoryMib = v))}
          {@render numberField(t("custom-form-cpus"), () => s.cpus, (v) => (s.cpus = v))}
          {@render numberField(t("ui-custom-apps-processes-2"), () => s.pids, (v) => (s.pids = v))}
          {@render numberField(t("ui-custom-apps-scratch-mib"), () => s.scratchMib, (v) => (s.scratchMib = v))}
          <TextArea label={t("ui-custom-apps-command-arguments-one-per-line")} bind:value={() => (s.command ?? []).join("\n"), (text) => set(s, "command", text)} hint={t("custom-form-command-hint")} />
          <TextArea label={t("ui-custom-apps-entrypoint-override-one-per-line")} bind:value={() => (s.entrypoint ?? []).join("\n"), (text) => set(s, "entrypoint", text)} hint={t("custom-form-command-hint")} />
          {#each s.ports as p}
            <TextField label={t("custom-form-port-address", { port: String(p.published) })} bind:value={p.hostIp} hint={t("custom-form-port-address-hint")} />
          {/each}
        </div>
        {@render option(t("ui-custom-apps-give-one-service-its-own-lan"), t("ui-custom-apps-parent-enzimos-lan-remove-published-ports"), () => draft.lan?.service === key, (on) => (draft.lan = on ? { parent: "enzimos-lan", service: key, address: "", reserved: false, exposed: false } : undefined))}
        {#if draft.lan?.service === key}
          {@const lan = draft.lan}
          <div class="two"><TextField label={t("ui-custom-apps-lan-ipv4")} placeholder="192.168.1.50" bind:value={lan.address} error={problems.address} /></div>
          {@render option(t("custom-form-address-free"), t("ui-custom-apps-i-reserved-this-address-outside-dhcp"), () => lan.reserved, (on) => (lan.reserved = on))}
          {@render option(t("custom-form-address-open"), t("ui-custom-apps-allow-lan-access-to-all-listening"), () => lan.exposed, (on) => (lan.exposed = on))}
        {/if}
        <strong class="group">{t("custom-app-full")}</strong>
        <p class="hint">{t("custom-form-full-hint")}</p>
        <div data-root>{@render option(t("custom-form-root"), t("custom-form-root-hint"), () => s.rootUser, (on) => (s.rootUser = on))}</div>
        {@render option(t("custom-form-host-network"), t("custom-form-host-network-hint"), () => s.hostNetwork, (on) => (s.hostNetwork = on))}
        {@render option(t("custom-form-host-programs"), "--pid host", () => s.hostPid, (on) => (s.hostPid = on))}
        {@render option(t("custom-form-host-memory"), "--ipc host", () => s.hostIpc, (on) => (s.hostIpc = on))}
        {@render option(t("custom-form-privileged"), "--privileged", () => s.privileged, (on) => (s.privileged = on))}
        <TextArea label={t("ui-custom-apps-device-paths-one-per-line")} rows={2} placeholder="/dev/ttyUSB0" bind:value={() => s.devices.join("\n"), (text) => (s.devices = text.split("\n").filter(Boolean))} />
      {/if}
    </div>
  </div>
{/snippet}

<header>
  <div>
    <h2>{existing ? existing.plan.stack.name : t("ui-custom-apps-custom-container")}</h2>
    {#if !(task.kind === "replace" && how === "hand")}<p class="hint">{t(task.kind === "add" ? "ui-custom-apps-install-an-image-or-bring-a" : task.kind === "replace" ? "custom-app-change-hint" : "custom-app-review-first")}</p>{/if}
  </div>
  <Button disabled={busy && task.kind !== "review"} onclick={() => onclose()}>{t("ui-certificate-cancel")}</Button>
</header>

{#if task.kind === "review"}
  {#if busy && !review}<p class="hint" role="status">{t("ui-custom-apps-resolving-images")}</p>{/if}
  {#if error}<div class="note error" role="alert"><Icon name="triangle-alert" size={16} /><div><span>{error}</span><Button onclick={() => run(() => inspect())}>{t("custom-form-try-again")}</Button></div></div>{/if}
{:else if !inventory.pools.length}
  <div class="note"><Icon name="info" size={16} /><div><strong>{t("apps-need-pool")}</strong><span>{t("apps-need-pool-hint")}</span></div></div>
{:else}
  {#if task.kind === "add"}
    <Segmented label={t("custom-form-how")} bind:value={how} options={[{ value: "paste", label: t("ui-custom-apps-paste-from-readme") }, { value: "hand", label: t("custom-app-by-hand") }]} />
  {/if}
  {#if !showForm}
    {#if task.kind === "replace" && task.root}
      <div class="note"><Icon name="info" size={16} /><div><span>{t("custom-form-root-paste")}</span></div></div>
    {/if}
    <TextArea label={t("custom-form-text")} rows={12} placeholder={EXAMPLE} bind:value={raw} invalid={unread.length > 0} hint={t("custom-form-text-hint")} />
    {#if unread.length}
      <div class="note error" role="alert"><Icon name="triangle-alert" size={16} /><div><strong>{t("custom-form-unread")}</strong><ul>{#each unread as line}<li>{line}</li>{/each}</ul></div></div>
    {/if}
    <div class="end">
      <Button onclick={() => (raw = EXAMPLE)}>{t("ui-custom-apps-use-example")}</Button>
      <Button variant="primary" disabled={!raw.trim()} onclick={convert}>{t("ui-custom-apps-check-and-convert")}</Button>
    </div>
  {:else}
    {#if converted && how === "paste"}
      <div class="note">
        <Icon name="info" size={16} />
        <div>
          <strong>{t("custom-form-read")}</strong>
          {#if notes.length}<ul>{#each notes as note}<li>{note}</li>{/each}</ul>{/if}
          <Button onclick={() => (converted = false)}>{t("custom-form-change-text")}</Button>
        </div>
      </div>
    {/if}
    <div class="part">
      <h3>{t("custom-form-app")}</h3>
      <div class="box">
        <div class="two">
          <TextField label={t("ui-custom-apps-app-name")} bind:value={draft.name} error={problems.name} />
          {#each services as [key, s] (key)}
            <TextField label={t("custom-field-image") + (several ? " · " + key : "")} placeholder="busybox:1.37" bind:value={() => s.image, (value) => { s.image = value; askRegistry = false; }} error={problems["image:" + key]} hint={t("custom-form-image-hint")} />
          {/each}
          <SelectField label={t("custom-form-pool")} disabled={!!existing} bind:value={draft.pool} options={inventory.pools.map((pool) => ({ value: pool, label: homeLabel(homes, pool) }))} />
          {@render numberField(t("custom-form-data-limit"), () => draft.dataGib, (v) => (draft.dataGib = v), "limit")}
        </div>
        {#if keptHere.length}
          <SelectField label={t("custom-kept-choose")} bind:value={() => kept?.id ?? "", useKept}
            hint={kept ? t("custom-kept-use-hint", { folders: kept.folders.map((f) => f.name).join(", ") }) : t("custom-kept-choose-hint")}
            options={[{ value: "", label: t("custom-kept-new") }, ...keptHere.map((k) => ({ value: k.id, label: [keptName(k), keptDetails(k)].filter(Boolean).join(" · ") }))]} />
        {/if}
        {#if registries.length}
          {@render option(t("custom-form-registry", { names: registries.join(", ") }), t("custom-form-registry-hint"), () => askRegistry, (on) => (askRegistry = on))}
        {/if}
      </div>
    </div>
    {#each services as [key, s] (key)}
      {#if several}<h2 class="service">{key}</h2>{/if}
      {@render part(key, s)}
    {/each}
    {#if needsFull}
      <div class="note warning">
        <Icon name="triangle-alert" size={16} />
        <div><strong>{t("ui-custom-import-full-access")}</strong><span>{t(inventory.enabled ? "ui-custom-apps-this-stack-can-control-the-server" : "ui-custom-apps-this-stack-needs-full-access-enroll")}</span></div>
      </div>
    {/if}
    {#if error || Object.keys(problems).length}
      <div class="note error" role="alert"><Icon name="triangle-alert" size={16} /><div><span>{error || t("custom-form-check")}</span></div></div>
    {/if}
    <div class="end">
      <span class="hint" role="status">{t(busy ? "ui-custom-apps-resolving-images" : "custom-form-next")}</span>
      <Button variant="primary" disabled={busy || (needsFull && !inventory.enabled) || (registries.length > 0 && !askRegistry)} onclick={submit}>{t("ui-custom-apps-contact-registries-and-review")}</Button>
    </div>
  {/if}
{/if}

{#if review}
  <CustomReview {review} {task} {homes} onreadonly={setReadOnly} onback={leaveReview} onstart={(id) => onclose(id ?? existing?.id)} />
{/if}

{#if retained.length}
  {@const leave = () => { retained = []; if (task.kind === "review") onclose(); }}
  <Question
    bind:open={() => true, (open) => { if (!open) leave(); }}
    icon="folder"
    title={t("custom-reuse-title")}
    text={t("custom-reuse-text", { folders: retained.join(", ") })}
    confirm={t("custom-reuse-button")}
    {busy}
    {error}
    onconfirm={() => run(() => inspect(retained))}
  />
{/if}

<style>
  header { display: flex; align-items: flex-start; justify-content: space-between; gap: var(--enz-space-6); }
  header > div { display: flex; flex-direction: column; gap: 3px; min-width: 0; }
  h2, h3, p, ul { margin: 0; }
  h2 { font-size: var(--enz-text-title); font-weight: var(--enz-weight-semibold); overflow-wrap: anywhere; }
  h3 { font-size: var(--enz-text-footnote); font-weight: var(--enz-weight-semibold); color: var(--enz-text-muted); text-transform: uppercase; letter-spacing: 0.03em; }
  .service { margin-top: var(--enz-space-4); font-size: var(--enz-text-body); }
  .hint { font-size: var(--enz-text-footnote); color: var(--enz-text-muted); line-height: 1.4; }
  .part { display: flex; flex-direction: column; gap: var(--enz-space-4); min-width: 0; }
  .head { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-4); }
  .buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: var(--enz-space-3); }
  .box {
    display: flex;
    flex-direction: column;
    gap: var(--enz-space-6);
    padding: var(--enz-space-6);
    border: var(--enz-stroke-hairline) solid var(--enz-border);
    border-radius: var(--enz-shape-card);
    background: var(--enz-surface);
  }
  .two { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: var(--enz-space-6); align-items: start; }
  /* Lines up with the inputs, whatever note stands under a field. */
  .line { display: grid; gap: var(--enz-space-4); align-items: start; }
  .line :global(input), .line :global(select) { width: 100%; min-width: 0; box-sizing: border-box; }
  .folder { grid-template-columns: repeat(4, minmax(0, 1fr)) auto; }
  .port { grid-template-columns: repeat(3, minmax(0, 1fr)) auto; }
  .setting { grid-template-columns: minmax(0, 1fr) auto; }
  .remove { display: flex; align-items: center; height: var(--enz-field-height); margin-top: calc(var(--enz-text-footnote) * 1.4 + var(--enz-space-2)); }
  .option, .more { display: flex; align-items: center; justify-content: space-between; gap: var(--enz-space-6); }
  .option > span, .more > span { display: flex; flex-direction: column; gap: 2px; min-width: 0; }
  .option strong, .more strong { font-weight: var(--enz-weight-medium); }
  .group { margin-top: var(--enz-space-4); font-weight: var(--enz-weight-semibold); }
  .group + .hint { margin-top: calc(var(--enz-space-4) * -1); }
  .more { padding: 0; border: 0; background: none; color: inherit; font: inherit; text-align: start; cursor: pointer; }
  .note { display: flex; gap: var(--enz-space-5); padding: var(--enz-space-5) var(--enz-space-6); border-radius: var(--enz-shape-card); background: var(--enz-info-soft); line-height: 1.45; }
  .note > :global(.icon) { margin-top: 1px; }
  .note > div { display: flex; flex-direction: column; align-items: flex-start; gap: 6px; min-width: 0; overflow-wrap: anywhere; }
  .note ul { padding-inline-start: 16px; }
  .note.warning { background: var(--enz-warning-soft); }
  .note.error { border: var(--enz-stroke-hairline) solid var(--enz-error); background: var(--enz-surface); }
  .note.error > :global(.icon) { color: var(--enz-error); }
  .end { display: flex; flex-wrap: wrap; align-items: center; justify-content: flex-end; gap: var(--enz-space-4); }
  @media (max-width: 700px) {
    .head { flex-wrap: wrap; }
    .two { grid-template-columns: minmax(0, 1fr); }
    .folder, .port { grid-template-columns: repeat(2, minmax(0, 1fr)) auto; }
    .folder .remove, .port .remove { grid-area: 1 / 3; }
    .port > :global(:nth-child(3)) { grid-column: 1 / 3; }
    .folder + .folder, .port + .port { padding-top: var(--enz-space-6); border-top: var(--enz-stroke-hairline) solid var(--enz-border); }
  }
</style>
