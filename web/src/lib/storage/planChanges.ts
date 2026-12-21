export type PackageChange = { name: string; from?: string; to: string };

export function isPackageChange(value: unknown): value is PackageChange {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { name?: unknown }).name === "string" &&
    typeof (value as { to?: unknown }).to === "string" &&
    ((value as { from?: unknown }).from === undefined ||
      typeof (value as { from?: unknown }).from === "string")
  );
}

export function classifyPlanChanges(plan: Record<string, unknown>): {
  packageChanges: PackageChange[] | null;
  textChanges: string[];
} {
  if (!Array.isArray(plan.changes)) {
    return { packageChanges: null, textChanges: [] };
  }
  const packageChanges = plan.changes.filter(isPackageChange);
  if (packageChanges.length > 0 && packageChanges.length === plan.changes.length) {
    return { packageChanges, textChanges: [] };
  }
  if (plan.changes.length === 0 && typeof plan.released === "string") {
    return { packageChanges: [], textChanges: [] };
  }
  const textChanges = plan.changes.filter((c): c is string => typeof c === "string");
  return { packageChanges: null, textChanges };
}
