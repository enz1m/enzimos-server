import type { AiOverview } from "./api/generated/AiOverview";

export type LocalAiStatusKey =
  | "local-ai-status-running"
  | "local-ai-status-stopped"
  | "local-ai-status-off";

/** Service status label key reflecting both the admin toggle and live daemon reachability. */
export function serviceStatusKey(
  data: Pick<AiOverview, "enabled" | "available">,
): LocalAiStatusKey {
  if (!data.enabled) return "local-ai-status-off";
  return data.available ? "local-ai-status-running" : "local-ai-status-stopped";
}

/**
 * Returns the active default model only when it is actually installed.
 * Prevents showing a fallback catalogue id when zero models are installed.
 */
export function effectiveDefaultModel(
  data: Pick<AiOverview, "defaultModel" | "models">,
): string | null {
  const installed = data.models.filter((m) => m.installed);
  if (installed.length === 0) return null;
  if (data.defaultModel && installed.some((m) => m.id === data.defaultModel)) {
    return data.defaultModel;
  }
  return installed[0].id;
}

export function canRunBenchmark(
  data: Pick<AiOverview, "enabled" | "available" | "models"> | null,
): boolean {
  return Boolean(data && data.enabled && data.available && data.models.some((m) => m.installed));
}

export function canSaveAiSettings(
  data: Pick<AiOverview, "available"> | null,
): boolean {
  return Boolean(data && data.available);
}
