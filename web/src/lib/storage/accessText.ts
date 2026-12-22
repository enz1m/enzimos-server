import type { AccessLevel } from "../api/generated/AccessLevel";
import type { EffectiveAccess } from "../api/generated/EffectiveAccess";
import type { Share } from "../api/generated/Share";
import { t } from "../i18n";

type Option = { value: string; label: string };

export function levelName(level: AccessLevel): string {
  return t(level === "none" ? "access-none" : level === "read" ? "access-read" : "access-edit");
}

/** "Edit, from Family": what someone can do on a share and why. */
export function describeAccess(access: EffectiveAccess | undefined): string {
  if (!access || access.reason.kind === "unlisted") return t("access-none");
  const level = levelName(access.level);
  if (access.reason.kind === "groups") {
    return t("access-reason-groups", { level, groups: access.reason.groups.join(", ") });
  }
  return t(access.reason.kind === "public" ? "access-reason-public" : "access-reason-direct", { level });
}

export function grantOptions(readOnly: boolean): Option[] {
  return [
    { value: "read", label: t("access-read") },
    ...(readOnly ? [] : [{ value: "write", label: t("access-edit") }]),
  ];
}

export function groupOptions(readOnly: boolean, isPublic = false): Option[] {
  return [{ value: "none", label: t(isPublic ? "share-public" : "access-none") }, ...grantOptions(readOnly)];
}

/** Choices for one person's own entry. Without groups, having no entry already means no access. */
export function ownOptions(readOnly: boolean, hasGroups: boolean, own: string, share?: Share): Option[] {
  const excluded = { value: "none", label: t("access-none") };
  if (share?.guest) return [{ value: "", label: t("share-public") }, excluded, ...grantOptions(readOnly)];
  if (hasGroups || own === "none") {
    return [{ value: "", label: t("access-by-group") }, excluded, ...grantOptions(readOnly)];
  }
  return [{ value: "", label: t("access-none") }, ...grantOptions(readOnly)];
}
