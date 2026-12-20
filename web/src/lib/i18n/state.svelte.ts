let revision = $state(0);
let currentTag = $state("en");

export function localeRevision(): number {
  return revision;
}

export function activeLocale(): string {
  return currentTag;
}

export function bumpLocale(tag: string): void {
  currentTag = tag;
  revision += 1;
}
