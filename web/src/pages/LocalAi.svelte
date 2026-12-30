<script lang="ts">
  // Local AI management: detected hardware, automatic backend selection &
  // overrides, model catalogue & custom GGUF import, workload unit assignment,
  // benchmarks, resource limits, per-device access/usage counts (no content),
  // and optional LAN OpenAI-compatible API key (off by default).
  import { onDestroy, onMount } from "svelte";
  import { aiApi, uploadGgufModel } from "../lib/api/client";
  import type { AiModelEntry } from "../lib/api/generated/AiModelEntry";
  import type { AiOverview } from "../lib/api/generated/AiOverview";
  import { describe } from "../lib/errors";
  import { bytes } from "../lib/format";
  import { t } from "../lib/i18n";
  import { canRunBenchmark, canSaveAiSettings, effectiveDefaultModel, serviceStatusKey } from "../lib/local-ai";
  import { Badge, Button, Dialog, Meter, PageHeader, Question, Row, Section, Select, Stat, Switch, TextField, showToast } from "../lib/ui";
  import { pollVisible } from "../lib/poll";

  let {
    server = "",
    load = aiApi.overview,
  }: {
    server?: string;
    load?: () => Promise<AiOverview>;
  } = $props();

  let data = $state<AiOverview | null>(null);
  let error = $state("");
  let saving = $state(false);
  let benchmarking = $state(false);
  let benchModel = $state("");
  let benchBackend = $state("auto");

  // Resource limit form state.
  let ramCapMib = $state("4096");
  let vramCapMib = $state("0");
  let maxConcurrent = $state("1");
  let idleUnload = $state("300");

  let importOpen = $state(false);
  let importAttempted = $state(false);
  let importPath = $state("");
  let importTitle = $state("");
  let importFile = $state<File | null>(null);
  let uploadSent = $state(0);
  let uploadTotal = $state(0);
  let importing = $state(false);

  let removing = $state<AiModelEntry | null>(null);
  let removeOpen = $state(false);

  // One-time LAN API key reveal dialog.
  let revealedKey = $state("");
  let keyDialogOpen = $state(false);

  let stopPolling: (() => void) | undefined;

  let shownLimits: AiOverview["limits"] | undefined;

  // A refresh leaves a limit alone while its new value isn't saved yet.
  function syncForms(o: AiOverview, saved = false) {
    const was = saved ? undefined : shownLimits;
    if (!was || ramCapMib === String(was.ramCapMib)) ramCapMib = String(o.limits.ramCapMib);
    if (!was || vramCapMib === String(was.vramCapMib)) vramCapMib = String(o.limits.vramCapMib);
    if (!was || maxConcurrent === String(was.maxConcurrent)) maxConcurrent = String(o.limits.maxConcurrent);
    if (!was || idleUnload === String(was.idleUnloadSeconds)) idleUnload = String(o.limits.idleUnloadSeconds);
    shownLimits = o.limits;
    if (!benchModel && o.defaultModel) benchModel = o.defaultModel;
  }

  async function refresh() {
    try {
      const next = await load();
      data = next;
      syncForms(next);
      error = "";
      managePolling(next);
    } catch (e) {
      error = describe(e);
    }
  }

  function managePolling(o: AiOverview) {
    const active = o.models.some(
      (m) => downloading(m),
    );
    if (active && !stopPolling) {
      stopPolling = pollVisible(refresh, 1500);
    } else if (!active && stopPolling) {
      stopPolling();
      stopPolling = undefined;
    }
  }

  onMount(refresh);
  onDestroy(() => stopPolling?.());

  const installedModels = $derived(data ? data.models.filter((m) => m.installed) : []);
  const activeDefaultModel = $derived(data ? effectiveDefaultModel(data) : null);
  const benchReady = $derived(canRunBenchmark(data));
  const settingsReady = $derived(canSaveAiSettings(data));
  const missingModels = $derived(data ? data.models.filter((m) => m.missing) : []);
  const catalogueModels = $derived(data ? data.models.filter((m) => !m.installed && !m.missing) : []);
  const maxBenchTps = $derived(
    data && data.benchmarks.length ? Math.max(...data.benchmarks.map((b) => b.generationTps), 1) : 1,
  );

  const backendOptions = $derived([
    { value: "auto", label: t("local-ai-backend-auto") },
    { value: "cuda", label: "CUDA (NVIDIA)" },
    { value: "rocm", label: "ROCm (AMD)" },
    { value: "sycl", label: "SYCL (Intel)" },
    { value: "vulkan", label: "Vulkan" },
    { value: "cpu", label: "CPU" },
  ].filter((option) => option.value === "auto" || data?.hardware.runtimes.some((runtime) => runtime.id === option.value && runtime.installed)));

  function downloading(model: AiModelEntry): boolean {
    const status = model.downloadProgress?.status;
    return status === "downloading" || status === "verifying" || status === "cancelling";
  }

  const idleOptions = $derived([
    { value: "0", label: t("local-ai-idle-never") },
    { value: "15", label: t("local-ai-idle-15s") },
    { value: "60", label: t("local-ai-idle-1m") },
    { value: "300", label: t("local-ai-idle-5m") },
    { value: "900", label: t("local-ai-idle-15m") },
    { value: "1800", label: t("local-ai-idle-30m") },
  ]);

  const parallelAnswers = $derived.by(() => {
    const limits = data?.limits;
    const used = limits?.parallelAnswers;
    return used && used < limits.maxConcurrent && maxConcurrent === String(limits.maxConcurrent) ? used : null;
  });
  const concurrencyOptions = [1, 2, 3, 4, 6, 8].map((n) => ({ value: String(n), label: String(n) }));

  function fmtMib(mib: number): string {
    return mib >= 1024 ? `${(mib / 1024).toFixed(1)} GiB` : `${mib} MiB`;
  }

  function fitTone(status: string): "success" | "accent" | "warning" | "error" | "neutral" {
    if (status === "vram" || status === "multi_gpu_vram") return "success";
    if (status === "shared_memory" || status === "ram") return "accent";
    if (status === "insufficient") return "error";
    return "neutral";
  }

  function fitLabel(status: string): string {
    switch (status) {
      case "vram":
        return t("local-ai-fit-vram");
      case "multi_gpu_vram":
        return t("local-ai-fit-multi-gpu");
      case "shared_memory":
        return t("local-ai-fit-shared");
      case "ram":
        return t("local-ai-fit-ram");
      default:
        return t("local-ai-fit-insufficient");
    }
  }

  function workloadLabel(w: string): string {
    if (w === "chat") return t("local-ai-unit-chat");
    if (w === "transcription") return t("local-ai-unit-transcription");
    if (w === "embeddings") return t("local-ai-unit-embeddings");
    return w;
  }

  async function toggleEnabled(enabled: boolean) {
    saving = true;
    try {
      data = await aiApi.updateSettings({ enabled });
      syncForms(data);
      showToast("success", enabled ? t("local-ai-enabled-toast") : t("local-ai-disabled-toast"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function setGlobalBackend(backendOverride: string) {
    saving = true;
    try {
      data = await aiApi.updateSettings({ backendOverride });
      syncForms(data);
      showToast("success", t("local-ai-saved"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function setDefaultModel(modelId: string) {
    saving = true;
    try {
      data = await aiApi.updateSettings({ defaultModel: modelId });
      syncForms(data);
      showToast("success", t("local-ai-default-updated"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function setModelBackend(modelId: string, backend: string) {
    saving = true;
    try {
      data = await aiApi.updateSettings({ modelBackend: { modelId, backend } });
      syncForms(data);
      showToast("success", t("local-ai-saved"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  function capError(value: string, min: number, max: number) {
    return /^\d+$/.test(value) && Number(value) >= min && Number(value) <= max
      ? undefined
      : t("form-whole-range", { min: String(min), max: String(max) });
  }

  const ramError = $derived(data ? capError(ramCapMib, 1024, data.limits.ramSafeMaxMib) : undefined);
  const vramError = $derived(data && data.limits.vramSafeMaxMib > 0
    ? capError(vramCapMib, 0, data.limits.vramSafeMaxMib)
    : undefined);

  async function saveLimits() {
    if (!data || ramError || vramError) return;
    saving = true;
    try {
      data = await aiApi.updateSettings({
        ramCapMib: Number(ramCapMib),
        vramCapMib: data.limits.vramSafeMaxMib > 0 ? Number(vramCapMib) : undefined,
        maxConcurrent: Number(maxConcurrent),
        idleUnloadSeconds: Number(idleUnload),
      });
      syncForms(data, true);
      showToast("success", t("local-ai-saved"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function moveModel(id: string) {
    if (!data?.modelPoolId) return;
    try {
      data = await aiApi.moveModel(id, data.modelPoolId);
      managePolling(data);
    } catch (e) {
      showToast("error", t("local-ai-move-failed"), describe(e));
    }
  }

  async function downloadModel(id: string) {
    try {
      data = await aiApi.startDownload(id);
      managePolling(data);
      showToast("info", t("local-ai-download-started"));
    } catch (e) {
      showToast("error", t("local-ai-download-failed"), describe(e));
    }
  }

  async function cancelDownload(id: string) {
    const progress = data?.models.find((m) => m.id === id)?.downloadProgress;
    if (progress) progress.status = "cancelling";
    try {
      data = await aiApi.cancelDownload(id);
      managePolling(data);
    } catch (e) {
      showToast("error", t("local-ai-download-failed"), describe(e));
    }
  }

  async function confirmRemove() {
    if (!removing) return;
    saving = true;
    try {
      data = await aiApi.removeModel(removing.id);
      removeOpen = false;
      showToast("success", t("local-ai-model-removed"));
    } catch (e) {
      showToast("error", t("local-ai-remove-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function submitImport() {
    importAttempted = true;
    if (!importFile && !importPath.trim()) return;
    importing = true;
    uploadSent = 0;
    uploadTotal = 0;
    try {
      if (importFile) {
        data = await uploadGgufModel(importFile, (sent, total) => {
          uploadSent = sent;
          uploadTotal = total;
        });
      } else {
        data = await aiApi.importPath(importPath.trim(), importTitle.trim() || undefined);
      }
      importOpen = false;
      importFile = null;
      importPath = "";
      importTitle = "";
      showToast("success", t("local-ai-import-success"));
    } catch (e) {
      showToast("error", t("local-ai-import-failed"), describe(e));
    } finally {
      importing = false;
    }
  }

  async function toggleDeviceAccess(id: string, allowed: boolean) {
    try {
      data = await aiApi.setDeviceAccess(id, allowed);
      showToast("success", t("local-ai-saved"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    }
  }

  async function generateLanKey() {
    saving = true;
    try {
      const created = await aiApi.generateLanKey();
      revealedKey = created.apiKey;
      keyDialogOpen = true;
      await refresh();
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function toggleLan(enabled: boolean) {
    try {
      data = await aiApi.toggleLanAccess(enabled);
      showToast("success", t("local-ai-saved"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    }
  }

  async function revokeLanKey() {
    saving = true;
    try {
      data = await aiApi.revokeLanKey();
      showToast("success", t("local-ai-lan-revoked"));
    } catch (e) {
      showToast("error", t("local-ai-save-failed"), describe(e));
    } finally {
      saving = false;
    }
  }

  async function runBench() {
    benchmarking = true;
    try {
      await aiApi.runBenchmark({
        model: benchModel || undefined,
        backend: benchBackend === "auto" ? undefined : benchBackend,
      });
      await refresh();
      showToast("success", t("local-ai-bench-done"));
    } catch (e) {
      showToast("error", t("local-ai-bench-failed"), describe(e));
    } finally {
      benchmarking = false;
    }
  }

  async function copyText(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      showToast("success", t("copied"));
    } catch {
    }
  }

  const endpointBase = $derived(
    typeof location !== "undefined" ? `${location.origin}/api/v1/ai/v1` : `https://${server}/api/v1/ai/v1`,
  );
</script>

{#snippet progress(model: AiModelEntry)}
  {#if model.downloadProgress}
    <div class="meter-pad download-meter">
      <div class="dl-meta">
        <span>
          {model.downloadProgress.status === "cancelling"
            ? t("local-ai-dl-cancelling")
            : model.downloadProgress.status === "verifying"
              ? t("local-ai-dl-verifying")
              : model.downloadProgress.status === "failed"
                ? model.downloadProgress.error ?? t("local-ai-download-failed")
                : `${bytes(model.downloadProgress.downloadedBytes)} / ${bytes(model.downloadProgress.totalBytes)}`}
        </span>
        <span>
          {model.downloadProgress.totalBytes > 0
            ? `${Math.round((model.downloadProgress.downloadedBytes / model.downloadProgress.totalBytes) * 100)}%`
            : ""}
        </span>
      </div>
      <Meter
        value={model.downloadProgress.downloadedBytes}
        max={Math.max(model.downloadProgress.totalBytes, 1)}
        label={model.title}
        tone={model.downloadProgress.status === "failed" ? "error" : "accent"}
      />
    </div>
  {/if}
{/snippet}

<PageHeader title={t("local-ai-title")} description={t("local-ai-description")}>
  {#snippet actions()}
    <Button disabled={!data || (data.enabled && !data.available)} onclick={() => { importAttempted = false; importOpen = true; }}>{t("local-ai-import-gguf")}</Button>
    <Button variant="primary" disabled={benchmarking || !benchReady} onclick={runBench}>
      {benchmarking ? t("local-ai-bench-running") : t("local-ai-bench-run")}
    </Button>
  {/snippet}
</PageHeader>

{#if error && !data}
  <Section><Row icon="triangle-alert" title={t("local-ai-unavailable")} subtitle={error} /></Section>
{:else if data}
  {#if data.enabled && !data.available}
    <div class="security-note" role="status">{t("local-ai-service-stopped-banner")}</div>
  {/if}
  {#if data.syncNote}
    <div class="security-note" role="status">{data.syncNote}</div>
  {/if}
  <div class="summary-grid">
    <Stat
      label={t("local-ai-stat-status")}
      value={t(serviceStatusKey(data))}
      detail={data.enabled && !data.available ? t("local-ai-service-stopped-detail") : data.defaultDecision.unitLabel}
    />
    <Stat
      label={t("local-ai-stat-default-model")}
      value={activeDefaultModel ?? t("local-ai-none-installed")}
      detail={activeDefaultModel ? fitLabel(data.defaultDecision.fitStatus) : t("local-ai-models-none")}
    />
    <Stat
      label={t("local-ai-stat-memory")}
      value={data.hardware.totalDiscreteVramMib > 0 ? fmtMib(data.hardware.totalDiscreteVramMib) : fmtMib(data.hardware.cpu.ramTotalMib)}
      detail={data.hardware.totalDiscreteVramMib > 0 ? t("local-ai-stat-vram") : t("local-ai-stat-ram")}
    />
    <Stat
      label={t("local-ai-stat-devices")}
      value={String(data.devices.filter((d) => d.allowed).length)}
      detail={t("local-ai-stat-devices-detail", { total: data.devices.length })}
    />
  </div>

  <Section title={t("local-ai-hardware-title")} description={t("local-ai-hardware-desc")}>
    <Row
      icon="cpu"
      title={data.hardware.cpu.model}
      subtitle={t("local-ai-cpu-summary", {
        cores: data.hardware.cpu.physicalCores,
        threads: data.hardware.cpu.logicalThreads,
        avail: fmtMib(data.hardware.cpu.ramAvailableMib),
        total: fmtMib(data.hardware.cpu.ramTotalMib),
      })}
    >
      {#snippet trailing()}
        <Badge tone="accent">{data?.hardware.cpu.isaTier.toUpperCase()}</Badge>
      {/snippet}
    </Row>

    {#each data.hardware.gpus as gpu (gpu.pciSlot || gpu.index)}
      <Row
        icon="monitor"
        title={gpu.name}
        subtitle={[
          gpu.discrete ? t("local-ai-gpu-discrete") : t("local-ai-gpu-integrated"),
          gpu.vramTotalMib > 0 ? `${fmtMib(gpu.vramUsedMib)} / ${fmtMib(gpu.vramTotalMib)} VRAM` : t("local-ai-gpu-shared"),
          gpu.computeCapability ? `CC ${gpu.computeCapability}` : gpu.gfxTarget ?? gpu.driver,
        ].join(" · ")}
      >
        {#snippet trailing()}
          <span class="badges">
            {#each gpu.supportedBackends as b (b)}
              <Badge tone="neutral">{b.toUpperCase()}</Badge>
            {/each}
          </span>
        {/snippet}
      </Row>
      {#if gpu.vramTotalMib > 0}
        <div class="meter-pad">
          <Meter value={gpu.vramUsedMib} max={gpu.vramTotalMib} label={gpu.name} tone="accent" />
        </div>
      {/if}
    {:else}
      <Row icon="monitor" title={t("local-ai-gpu-none")} subtitle={t("local-ai-gpu-none-hint")} />
    {/each}

    {#each data.hardware.npus as npu (npu.deviceNode)}
      <Row
        icon="cpu"
        title={npu.name}
        subtitle={`${npu.driver} · ${npu.deviceNode}`}
      >
        {#snippet trailing()}
          <Badge tone={npu.openvinoAvailable ? "success" : "neutral"}>
            {npu.openvinoAvailable ? "OpenVINO" : npu.vendor.toUpperCase()}
          </Badge>
        {/snippet}
      </Row>
    {/each}

    <Row
      icon="sparkles"
      title={t("local-ai-backend-selected", { backend: data.defaultDecision.backend.toUpperCase() })}
      subtitle={data.defaultDecision.reason}
    >
      {#snippet trailing()}
        <Select
          value={data?.limits.backendOverride ?? "auto"}
          options={backendOptions}
          label={t("local-ai-backend-override")}
          disabled={saving || !settingsReady}
          onchange={setGlobalBackend}
        />
      {/snippet}
    </Row>

    <div class="runtimes-bar">
      {#each data.hardware.runtimes as rt (rt.id)}
        <Badge tone={rt.available ? "success" : rt.installed ? "warning" : "neutral"}>
          {rt.id.toUpperCase()} · {rt.available ? t("local-ai-rt-ready") : rt.installed ? t("local-ai-rt-installed") : t("local-ai-rt-absent")}
        </Badge>
      {/each}
    </div>
  </Section>

  <Section title={t("local-ai-units-title")} description={t("local-ai-units-desc")}>
    {#each data.units as unit (unit.workload)}
      <Row
        icon={unit.workload === "transcription" ? "sparkles" : "cpu"}
        title={workloadLabel(unit.workload)}
        subtitle={`${unit.model} · ${unit.reason}`}
      >
        {#snippet trailing()}
          <Badge tone={unit.backend === "cpu" ? "neutral" : "accent"}>{unit.unitLabel}</Badge>
        {/snippet}
      </Row>
    {/each}
  </Section>

  <Section title={t("local-ai-models-installed-title")} description={t("local-ai-models-installed-desc")}>
    {#each missingModels as model (model.id)}
      <Row
        icon="triangle-alert"
        title={model.title}
        subtitle={model.pool ? t("local-ai-open-pool", { pool: model.pool }) : model.source === "custom" ? t("local-ai-missing-hint-custom") : t("local-ai-missing-hint")}
      >
        {#snippet trailing()}
          <div class="model-controls">
            <Badge tone="warning">{t("local-ai-missing")}</Badge>
            {#if downloading(model)}
              <Button disabled={model.downloadProgress?.status === "cancelling"} onclick={() => cancelDownload(model.id)}>{t("cancel")}</Button>
            {:else if !model.pool}
              {#if model.source !== "custom"}
                <Button variant="primary" onclick={() => downloadModel(model.id)}>{t("local-ai-download-again")}</Button>
              {/if}
              <Button
                variant="destructive"
                disabled={saving}
                onclick={() => {
                  removing = model;
                  removeOpen = true;
                }}
              >
                {t("local-ai-remove")}
              </Button>
            {/if}
          </div>
        {/snippet}
      </Row>
      {@render progress(model)}
    {/each}
    {#each installedModels as model (model.id)}
      <Row
        icon="box"
        title={model.title}
        subtitle={`${model.pool ? model.pool + " · " : ""}${bytes(model.sizeBytes)} · ~${fmtMib(model.estimatedMemoryMib)} · ${model.decision.reason}`}
      >
        {#snippet trailing()}
          <div class="model-controls">
            <Badge tone={fitTone(model.decision.fitStatus)}>{fitLabel(model.decision.fitStatus)}</Badge>
            {#if model.isDefault}
              <Badge tone="accent">{t("local-ai-default-badge")}</Badge>
            {:else}
              <Button disabled={saving} onclick={() => setDefaultModel(model.id)}>{t("local-ai-set-default")}</Button>
            {/if}
            <Select
              value={model.backendOverride}
              options={backendOptions}
              label={t("local-ai-backend-override")}
              disabled={saving}
              onchange={(val) => setModelBackend(model.id, val)}
            />
            {#if downloading(model)}
              <Button disabled={model.downloadProgress?.status === "cancelling"} onclick={() => cancelDownload(model.id)}>{t("cancel")}</Button>
            {:else if !model.pool && data?.modelPool}
              <Button disabled={saving} onclick={() => moveModel(model.id)}>{t("local-ai-move", { pool: data.modelPool })}</Button>
            {/if}
            <Button
              variant="destructive"
              disabled={saving || downloading(model)}
              onclick={() => {
                removing = model;
                removeOpen = true;
              }}
            >
              {t("local-ai-remove")}
            </Button>
          </div>
        {/snippet}
      </Row>
      {@render progress(model)}
    {:else}
      {#if !missingModels.length}
        <Row icon="box" title={t("local-ai-models-none")} subtitle={t("local-ai-models-none-hint")} />
      {/if}
    {/each}
  </Section>

  <Section title={t("local-ai-catalogue-title")} description={data?.modelPool ? t("local-ai-download-pool", { pool: data.modelPool }) : t("local-ai-catalogue-desc")}>
    {#each catalogueModels as model (model.id)}
      <Row
        icon="download"
        title={model.title}
        subtitle={`${bytes(model.sizeBytes)} · ~${fmtMib(model.estimatedMemoryMib)} · ${model.license} · ${model.description}`}
      >
        {#snippet trailing()}
          <div class="model-controls">
            {#if model.supportsReasoning}
              <Badge tone="neutral">{t("local-ai-cap-reasoning")}</Badge>
            {/if}
            {#if model.supportsVision}
              <Badge tone="neutral">{t("local-ai-cap-vision")}</Badge>
            {/if}
            <Badge tone={fitTone(model.decision.fitStatus)}>{fitLabel(model.decision.fitStatus)}</Badge>
            {#if downloading(model)}
              <Button disabled={model.downloadProgress?.status === "cancelling"} onclick={() => cancelDownload(model.id)}>{t("cancel")}</Button>
            {:else}
              <Button variant="primary" disabled={data?.enabled && !data.available} onclick={() => downloadModel(model.id)}>{t("local-ai-download")}</Button>
            {/if}
          </div>
        {/snippet}
      </Row>
      {@render progress(model)}
    {/each}
  </Section>

  <Section title={t("local-ai-bench-title")} description={t("local-ai-bench-desc")}>
    <Row icon="sparkles" title={t("local-ai-bench-target")} subtitle={t("local-ai-bench-target-hint")}>
      {#snippet trailing()}
        <div class="model-controls">
          <Select
            bind:value={benchBackend}
            options={backendOptions}
            label={t("local-ai-backend-override")}
            disabled={benchmarking}
          />
          <Button variant="primary" disabled={benchmarking || !benchReady} onclick={runBench}>
            {benchmarking ? t("local-ai-bench-running") : t("local-ai-bench-run")}
          </Button>
        </div>
      {/snippet}
    </Row>
    {#each data.benchmarks as row (`${row.model}-${row.backend}`)}
      <Row
        icon="sparkles"
        title={`${row.model} · ${row.unitLabel}`}
        subtitle={t("local-ai-bench-row", {
          gen: row.generationTps.toFixed(1),
          prompt: row.promptTps.toFixed(1),
          ttft: Math.round(row.ttftMs),
        })}
      >
        {#snippet trailing()}
          <Badge tone="accent">{row.generationTps.toFixed(1)} tok/s</Badge>
        {/snippet}
      </Row>
      <div class="meter-pad">
        <Meter value={row.generationTps} max={maxBenchTps} label={row.unitLabel} tone="success" />
      </div>
    {:else}
      <Row icon="sparkles" title={t("local-ai-bench-empty")} subtitle={t("local-ai-bench-empty-hint")} />
    {/each}
  </Section>

  <!-- 6. Service On/Off & Resource Limits -->
  <Section title={t("local-ai-limits-title")} description={t("local-ai-limits-desc")}>
    <Row icon="power" title={t("local-ai-enable")} subtitle={t("local-ai-enable-hint")}>
      {#snippet trailing()}
        <Switch checked={data?.limits.enabled ?? false} label={t("local-ai-enable")} size="row" disabled={saving} onchange={toggleEnabled} />
      {/snippet}
    </Row>

    <div class="limits-grid">
      <TextField
        label={t("local-ai-ram-cap", { max: String(data.limits.ramSafeMaxMib) + " MiB" })}
        need={!!ramError} bind:value={ramCapMib}
        error={ramError}
        inputmode="numeric"
        type="text"
      />
      {#if data.limits.vramSafeMaxMib > 0}
        <TextField
          label={t("local-ai-vram-cap", { max: String(data.limits.vramSafeMaxMib) + " MiB" })}
          need={!!vramError} bind:value={vramCapMib}
          error={vramError}
          inputmode="numeric"
          type="text"
        />
      {/if}
    </div>

    <Row
      icon="layers"
      title={t("local-ai-max-concurrent")}
      subtitle={parallelAnswers
        ? t("local-ai-max-concurrent-lowered", { count: parallelAnswers })
        : t("local-ai-max-concurrent-hint")}
    >
      {#snippet trailing()}
        <Select bind:value={maxConcurrent} options={concurrencyOptions} label={t("local-ai-max-concurrent")} />
      {/snippet}
    </Row>

    <Row icon="clock" title={t("local-ai-idle-unload")} subtitle={t("local-ai-idle-unload-hint")}>
      {#snippet trailing()}
        <Select bind:value={idleUnload} options={idleOptions} label={t("local-ai-idle-unload")} />
      {/snippet}
    </Row>

    <div class="save-bar">
      {#if !settingsReady}
        <span class="muted">{t("local-ai-service-required")}</span>
      {/if}
      <Button variant="primary" disabled={saving || !settingsReady} invalid={!!ramError || !!vramError} onclick={saveLimits}>{t("local-ai-save-limits")}</Button>
    </div>
  </Section>

  <!-- 7. Paired Device Access & Usage (counts only, no content) -->
  <Section title={t("local-ai-devices-title")} description={t("local-ai-devices-privacy")}>
    {#each data.devices as device (device.id)}
      <Row
        icon="laptop"
        title={device.name}
        subtitle={`${device.account} · ${t("local-ai-usage-counts", {
          today: device.requestsToday,
          week: device.requests7d,
          total: device.requestsTotal,
        })}`}
      >
        {#snippet trailing()}
          <Switch
            checked={device.allowed}
            label={device.name}
            size="row"
            onchange={(checked) => toggleDeviceAccess(device.id, checked)}
          />
        {/snippet}
      </Row>
    {:else}
      <Row icon="laptop" title={t("local-ai-devices-none")} subtitle={t("local-ai-devices-none-hint")} />
    {/each}
  </Section>

  <!-- 8. Optional LAN OpenAI-Compatible API Key (off by default) -->
  <Section title={t("local-ai-lan-title")} description={t("local-ai-lan-desc")}>
    <div class="security-note" role="note">
      <strong>{t("local-ai-lan-security-title")}</strong>
      <p>{t("local-ai-lan-security-body")}</p>
    </div>

    <Row icon="globe" title={t("local-ai-lan-enable")} subtitle={endpointBase}>
      {#snippet trailing()}
        <Switch
          checked={data?.lan.enabled ?? false}
          label={t("local-ai-lan-enable")}
          size="row"
          disabled={saving || !data?.lan.hasKey}
          onchange={toggleLan}
        />
      {/snippet}
    </Row>

    <Row
      icon="key-round"
      title={data.lan.hasKey ? t("local-ai-lan-key-present", { prefix: data.lan.keyPrefix ?? "" }) : t("local-ai-lan-key-none")}
      subtitle={t("local-ai-lan-key-hint")}
    >
      {#snippet trailing()}
        <div class="model-controls">
          <Button variant="primary" disabled={saving} onclick={generateLanKey}>
            {data?.lan.hasKey ? t("local-ai-lan-rotate") : t("local-ai-lan-generate")}
          </Button>
          {#if data?.lan.hasKey}
            <Button variant="destructive" disabled={saving} onclick={revokeLanKey}>{t("local-ai-lan-revoke")}</Button>
          {/if}
        </div>
      {/snippet}
    </Row>
  </Section>
{:else}
  <p class="loading" role="status">{t("loading")}</p>
{/if}

<Dialog submitOnEnter bind:open={importOpen} icon="upload" title={t("local-ai-import-title")}>
  <div class="dialog-stack">
    <p class="muted">{t("local-ai-import-hint")}</p>
    <label class="file-drop">
      <input
        type="file"
        accept=".gguf"
        onchange={(e) => {
          const input = e.currentTarget as HTMLInputElement;
          importFile = input.files?.[0] ?? null;
        }}
      />
      <span>{importFile ? `${importFile.name} (${bytes(importFile.size)})` : t("local-ai-import-choose-file")}</span>
    </label>
    {#if importing && uploadTotal > 0}
      <Meter value={uploadSent} max={uploadTotal} label={t("local-ai-upload")} tone="accent" />
    {/if}
    <TextField label={t("local-ai-import-path-label")} bind:value={importPath} error={importAttempted && !importFile && !importPath.trim() ? t("local-ai-import-required") : ""} placeholder="/srv/models/custom.gguf" />
    <TextField label={t("local-ai-import-title-label")} bind:value={importTitle} placeholder={t("local-ai-import-title-placeholder")} />
  </div>
  {#snippet actions()}
    <Button onclick={() => (importOpen = false)}>{t("cancel")}</Button>
    <Button variant="primary" disabled={importing} onclick={submitImport}>
      {importing ? t("local-ai-importing") : t("local-ai-import-submit")}
    </Button>
  {/snippet}
</Dialog>

<Question
  bind:open={removeOpen}
  icon="trash-2"
  title={t("apps-remove-title", { name: removing?.title ?? "" })}
  text={t("local-ai-remove-confirm-body")}
  confirm={t("local-ai-remove")}
  destructive
  busy={saving}
  onconfirm={confirmRemove}
/>

<!-- One-time LAN API key reveal dialog -->
<Dialog bind:open={keyDialogOpen} icon="key-round" dismissible={false} title={t("local-ai-lan-created-title")}>
  <div class="dialog-stack">
    <p class="muted">{t("local-ai-lan-created-hint")}</p>
    <code class="key-box">{revealedKey}</code>
  </div>
  {#snippet actions()}
    <Button onclick={() => copyText(revealedKey)}>{t("copy")}</Button>
    <Button variant="primary" onclick={() => (keyDialogOpen = false)}>{t("done")}</Button>
  {/snippet}
</Dialog>

<style>
  .summary-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: var(--enz-space-5);
    margin-bottom: var(--enz-space-6);
  }
  .badges, .model-controls {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: flex-end;
    gap: var(--enz-space-3);
  }
  .meter-pad {
    padding: 0 var(--enz-space-5) var(--enz-space-4);
  }
  .download-meter {
    padding-block: var(--enz-space-4) var(--enz-space-5);
  }
  .dl-meta {
    display: flex;
    justify-content: space-between;
    font-size: var(--enz-text-label);
    color: var(--enz-text-muted);
    margin-bottom: var(--enz-space-2);
  }
  .runtimes-bar {
    display: flex;
    flex-wrap: wrap;
    gap: var(--enz-space-3);
    padding: var(--enz-space-4) var(--enz-space-5);
    border-top: 1px solid var(--enz-border);
  }
  .limits-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(220px, 1fr));
    gap: var(--enz-space-4);
    padding: var(--enz-space-4) var(--enz-space-5);
  }
  .save-bar {
    display: flex;
    justify-content: flex-end;
    padding: var(--enz-space-3) var(--enz-space-5) var(--enz-space-4);
  }
  .security-note {
    margin: var(--enz-space-4) var(--enz-space-5);
    padding: var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-warning-soft);
    color: var(--enz-tone-warning-fg);
    font-size: var(--enz-text-caption);
  }
  .security-note p { margin: var(--enz-space-2) 0 0; }
  .dialog-stack { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .muted { color: var(--enz-text-muted); margin: 0; font-size: var(--enz-text-caption); }
  .file-drop {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: var(--enz-space-5);
    border: 1px dashed var(--enz-border);
    border-radius: var(--enz-shape-row);
    cursor: pointer;
    font-size: var(--enz-text-caption);
    color: var(--enz-text-muted);
  }
  .file-drop input { display: none; }
  .key-box {
    display: block;
    padding: var(--enz-space-4);
    border-radius: var(--enz-shape-row);
    background: var(--enz-surface-alt);
    font-family: var(--enz-font-mono, monospace);
    font-size: var(--enz-text-caption);
    word-break: break-all;
  }
  .loading { color: var(--enz-text-muted); }
  @media (max-width: 640px) {
    .model-controls { justify-content: flex-start; }
  }
</style>
