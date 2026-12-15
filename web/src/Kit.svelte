<script lang="ts">
  import {
    Badge, Button, Dialog, IconButton, Meter, PageHeader, Row, SearchField, Section, Segmented, Select, Sidebar,
    Switch, TextField, Toasts, showToast, type SidebarGroup,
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
  let search = $state("");
  let dialogOpen = $state(false);

  showToast("success", "Backup finished", "anna-laptop · 2.1 GB in 4 minutes", 0);
  showToast("warning", "Disk needs attention", "D3 has 12 reallocated sectors.", 0);
</script>

<div class="shell">
  <Sidebar title="tower" {groups} bind:selected={page} />
  <div class="main">
    <div class="toolbar">
      <IconButton icon="chevron-left" label="Back" />
      <SearchField bind:value={search} placeholder="Find a setting…" />
      <span class="spacer"></span>
      <IconButton icon="bell" label="Notifications" />
      <IconButton icon="settings" label="Settings" filled />
    </div>
    <div class="content">
      <PageHeader title="Storage" description="Pools, shares and the disks behind them.">
        {#snippet actions()}
          <Button icon="refresh-cw" variant="ghost">Rescan</Button>
          <Button icon="plus" variant="primary">Create pool</Button>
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
        <Row icon="hard-drive" title="Disk D3" subtitle="WDC WD40EFRX · 12 reallocated sectors" onclick={() => (dialogOpen = true)}>
          {#snippet trailing()}<Badge tone="warning">Attention</Badge>{/snippet}
        </Row>
      </Section>

      <Section title="Snapshots">
        <Row icon="refresh-cw" title="Automatic snapshots" subtitle="Every share keeps its recent history.">
          {#snippet trailing()}<Switch label="Automatic snapshots" bind:checked={snapshots} />{/snippet}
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
          {#snippet trailing()}<Switch label="Remote access" bind:checked={remote} />{/snippet}
        </Row>
      </Section>

      <Section title="Usage">
        <div class="meters">
          <div><span>Storage</span><Meter label="Storage" value={0.71} /></div>
          <div><span>Memory</span><Meter label="Memory" value={0.34} tone="success" /></div>
          <div><span>Disk D3 wear</span><Meter label="Disk D3 wear" value={0.86} tone="warning" /></div>
        </div>
      </Section>

      <Section title="Server">
        <div class="form">
          <TextField label="Server name" bind:value={name} />
          <TextField label="Admin password" type="password" bind:value={password} error="Use at least 12 characters." />
          <div class="buttons">
            <Button>Cancel</Button>
            <Button variant="destructive">Restart</Button>
            <Button variant="primary">Save</Button>
            <Button disabled>Disabled</Button>
          </div>
        </div>
      </Section>
    </div>
  </div>
</div>

<Dialog bind:open={dialogOpen} title="Replace disk D3?">
  The disk is still working. Replacing it now keeps your data protected.
  {#snippet actions()}
    <Button onclick={() => (dialogOpen = false)}>Later</Button>
    <Button variant="primary" onclick={() => (dialogOpen = false)}>Plan replacement</Button>
  {/snippet}
</Dialog>
<Toasts />

<style>
  .shell { display: flex; height: 100vh; }
  .main { flex: 1; display: flex; flex-direction: column; min-width: 0; }
  .toolbar { display: flex; align-items: center; gap: var(--enz-space-4); height: var(--enz-toolbar-height); padding: 0 var(--enz-space-8); }
  .spacer { flex: 1; }
  .content { flex: 1; overflow-y: auto; display: flex; flex-direction: column; gap: var(--enz-space-12); padding: var(--enz-space-6) var(--enz-space-12) var(--enz-space-15); max-width: 920px; }
  .meters { display: grid; grid-template-columns: repeat(3, 1fr); gap: var(--enz-space-10); padding: var(--enz-space-8) 0; }
  .meters div { display: flex; flex-direction: column; gap: var(--enz-space-4); color: var(--enz-text-muted); }
  .form { display: flex; flex-direction: column; gap: var(--enz-space-8); padding: var(--enz-space-8) 0; max-width: 420px; }
  .buttons { display: flex; gap: var(--enz-space-4); }
</style>
