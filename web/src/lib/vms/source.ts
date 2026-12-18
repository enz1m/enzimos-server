// Where the VM pages get their data: the server's API, or sample data on
// the demo page.
import { api, vmApi, uploadImage } from "../api/client";
import type { StorageOverview } from "../api/generated/StorageOverview";

export type VmSource = typeof vmApi & {
  upload: typeof uploadImage;
  storage: () => Promise<StorageOverview>;
};

export let source: VmSource = { ...vmApi, upload: uploadImage, storage: api.storage };

/** The demo page replaces the API with sample data. */
export function useSource(next: VmSource): void {
  source = next;
}
