<script lang="ts">
  import {
    AppShell, Badge, Button, Dialog, IconButton, Indicator, Menu, Meter, PageHeader, ProblemBox, Question, Row, SearchField, Section, Segmented, Select, Sidebar,
    SplitView, Switch, TextField, Toasts, showToast, type SidebarGroup,
  } from "./lib/ui";

  // A component gallery laid out like a real screen, used for design review.
  const groups: SidebarGroup[] = [
    { items: [{ id: "overview", label: "Overview", icon: "layout-dashboard" }] },
    {
      label: "Storage",
      items: [
        { id: "pools", label: "Pools", icon: "database" },
        { id: "shares", label: "Shares", icon: "folder" },
        { id: "health", label: "Disk health", icon: "hard-drive", badge: "1" },
      ],
    },
    {
      label: "Services",
      items: [
        { id: "apps", label: "Apps", icon: "package" },
        { id: "devices", label: "Devices", icon: "laptop" },
        { id: "ai", label: "AI", icon: "sparkles" },
      ],
    },
    {
      label: "System",
      items: [
        { id: "users", label: "Users", icon: "users" },
        { id: "settings", label: "Settings", icon: "settings" },
      ],
    },
  ];
  let page = $state("overview");
  let view = $state("all");
  let snapshots = $state(true);
  let remote = $state(false);
  let schedule = $state("daily");
  let name = $state("tower");
  let password = $state("");
  let restartOpen = $state(false);
  let removeOpen = $state(false);
  let step = $state(0);
  let search = $state("");
  let dialogOpen = $state(false);
  let picked = $state("");
  const pools = [{ name: "tank", detail: "ZFS mirror · 2 disks" }, { name: "fast", detail: "Btrfs · 1 disk" }];

  showToast("success", "Backup finished", "anna-laptop · 2.1 GB in 4 minutes", 0);
  showToast("warning", "Disk needs attention", "D3 has 12 reallocated sectors.", 0);
</script>

<AppShell flush={page === "pools"}>
  {#snippet sidebar()}<Sidebar {groups} bind:selected={page} />{/snippet}
  {#snippet status()}
    <Indicator icon="cpu" percent={7} label="Processor: 7% used" />
    <Indicator icon="memory-stick" percent={93} tone="warning" label="Memory: 93% used" />
    <Indicator icon="triangle-alert" percent={60} tone="error" label="tank: 60% used · Needs attention" />
    <Indicator icon="lock" label="vault · Locked" />
  {/snippet}
  {#snippet trailing()}
    <IconButton icon="bell" label="Notifications" />
    <IconButton icon="settings" label="Settings" filled />
  {/snippet}
  {#if page === "pools"}
    <SplitView label="Pools" open={!!picked}>
      {#snippet list()}
        <div class="pane">
          <h1>Pools</h1>
          <SearchField bind:value={search} placeholder="Find a pool…" />
          {#each pools.filter((p) => p.name.toLowerCase().includes(search.toLowerCase())) as pool (pool.name)}
            <Row icon="database" title={pool.name} subtitle={pool.detail} onclick={() => (picked = pool.name)} />
          {/each}
        </div>
      {/snippet}
      <div class="pane">
        <PageHeader title={picked || pools[0].name} />
        <Button icon="chevron-left" onclick={() => (picked = "")}>All pools</Button>
      </div>
    </SplitView>
  {:else}
  <PageHeader title="Storage" description="Pools, shares and the disks behind them.">
    {#snippet actions()}
      <Button icon="refresh-cw" variant="ghost" size="lg">Rescan</Button>
      <Button icon="plus" variant="primary" size="lg">Create pool</Button>
    {/snippet}
  </PageHeader>

  <Segmented
    label="Show"
    bind:value={view}
    options={[
      { value: "all", label: "All", icon: "layout-dashboard" },
      { value: "pools", label: "Pools", icon: "database" },
      { value: "imported", label: "Imported", icon: "archive" },
    ]}
  />

  <Section title="Pools" description="Data stays on these disks when the system is reinstalled.">
    <Row icon="database" title="tank" subtitle="ZFS mirror · 2 × 8 TB · 5.1 of 7.2 TB used">
      {#snippet trailing()}<Badge tone="success">Healthy</Badge>{/snippet}
    </Row>
    <Row icon="archive" title="Unraid array (read-only)" subtitle="4 data disks · parity left untouched">
      {#snippet trailing()}<Badge tone="accent">Read-only</Badge>{/snippet}
    </Row>
    <Row icon="laptop" title="anna-laptop" subtitle="Less used actions sit in the menu">
      {#snippet trailing()}<Button>Backup space…</Button><Menu items={[{ label: "Allow cleanup", onselect: () => {} }, { label: "Remove…", danger: true, onselect: () => {} }]} />{/snippet}
    </Row>
    <Row icon="hard-drive" title="Disk D3" subtitle="WDC WD40EFRX · 12 reallocated sectors" onclick={() => (dialogOpen = true)}>
      {#snippet trailing()}<Badge tone="warning">Attention</Badge>{/snippet}
    </Row>
  </Section>

  <Section title="Snapshots">
    <Row icon="refresh-cw" title="Automatic snapshots" subtitle="Every share keeps its recent history.">
      {#snippet trailing()}<Switch size="row" label="Automatic snapshots" bind:checked={snapshots} />{/snippet}
    </Row>
    <Row icon="archive" title="Schedule">
      {#snippet trailing()}
        <Select
          label="Schedule"
          bind:value={schedule}
          options={[
            { value: "hourly", label: "Every hour" },
            { value: "daily", label: "Every day" },
            { value: "weekly", label: "Every week" },
          ]}
        />
      {/snippet}
    </Row>
    <Row icon="shield" title="Remote access" subtitle="Reach this server from outside your home network.">
      {#snippet trailing()}<Switch size="row" label="Remote access" bind:checked={remote} />{/snippet}
    </Row>
  </Section>

  <Section title="Problems" description="One box for one problem, with one next step.">
    <ProblemBox>
      <strong>Samsung 990 PRO is missing</strong>
      <span>Reconnect it if you can.</span>
      {#snippet details()}<span>If its files are still the same, it is used again by itself.</span>{/snippet}
      {#snippet action()}<Button variant="primary">Continue without the disk</Button>{/snippet}
      {#snippet others()}<Button>Replace SSD side</Button>{/snippet}
    </ProblemBox>
  </Section>

  <Section title="Usage">
    <div class="meters">
      <div><span class="meter-label">Storage<b>71 %</b></span><Meter label="Storage" value={0.71} /></div>
      <div><span class="meter-label">Memory<b>34 %</b></span><Meter label="Memory" value={0.34} tone="success" /></div>
      <div><span class="meter-label">Disk D3 wear<b>86 %</b></span><Meter label="Disk D3 wear" value={0.86} tone="warning" /></div>
    </div>
  </Section>

  <Section title="Server">
    <div class="form">
      <TextField label="Server name" bind:value={name} />
      <TextField label="Admin password" type="password" bind:value={password} error="Use at least 12 characters." />
      <div class="buttons">
        <Button>Cancel</Button>
        <Button variant="destructive" onclick={() => (removeOpen = true)}>Remove share</Button>
        <Button onclick={() => (restartOpen = true)}>Restart</Button>
        <Button variant="primary">Save</Button>
        <Button disabled>Disabled</Button>
      </div>
    </div>
  </Section>
  {/if}
</AppShell>

<!-- A question: one icon, one sentence. -->
<Question bind:open={restartOpen} icon="refresh-cw" title="Restart tower?" text="Apps and shares are away for about two minutes." confirm="Restart" onconfirm={() => (restartOpen = false)} />
<Question bind:open={removeOpen} icon="share-2" title="Remove the share media?" text="People can no longer open it. The files stay on the pool." confirm="Remove share" destructive onconfirm={() => (removeOpen = false)} />

<!-- A change with steps: the left half keeps showing what it is about. -->
<Dialog
  bind:open={dialogOpen}
  icon="hard-drive"
  title={step ? "Erase the new disk?" : "Choose the new disk"}
  steps={["Choose disk", "Review"]}
  {step}
  facts={[{ label: "Pool", value: "tank" }, { label: "Old disk", value: "Disk D3 · 4 TB" }]}
>
  {#if step}
    <p>Everything on WDC WD40EFRX (4 TB) is erased. Your files stay on tank.</p>
  {:else}
    <TextField label="Search disks" bind:value={name} />
  {/if}
  {#snippet actions()}
    <Button autofocus onclick={() => (step ? (step = 0) : (dialogOpen = false))}>{step ? "Back" : "Cancel"}</Button>
    <Button variant={step ? "destructive" : "primary"} onclick={() => (step ? (dialogOpen = false) : (step = 1))}>{step ? "Erase and replace" : "Review"}</Button>
  {/snippet}
</Dialog>
<Toasts />

<style>
  .pane { display: flex; flex-direction: column; align-items: flex-start; gap: var(--enz-space-6); padding: var(--enz-space-8); }
  .meters { display: grid; grid-template-columns: repeat(auto-fit, minmax(160px, 1fr)); gap: var(--enz-space-10); padding: var(--enz-space-6) var(--enz-space-5); }
  .meters div { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .meter-label { display: flex; justify-content: space-between; color: var(--enz-text-muted); }
  .meter-label b { font-weight: var(--enz-weight-medium); color: var(--enz-text); font-variant-numeric: tabular-nums; }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-8); padding: var(--enz-space-6) var(--enz-space-5); max-width: 420px; }
  .buttons { display: flex; gap: var(--enz-space-4); }
</style>
