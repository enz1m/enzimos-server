import type { PciDevice } from "../api/generated/PciDevice";
import type { VmHost } from "../api/generated/VmHost";

/** PCI devices by IOMMU group, bridges left out; devices without a group last. */
export function pciGroups(host: VmHost): { id: number | null; devices: PciDevice[] }[] {
  const out: { id: number | null; devices: PciDevice[] }[] = [];
  for (const g of host.iommuGroups) {
    const devices = host.pci.filter((d) => d.iommuGroup === g.id && d.kind !== "bridge");
    if (devices.length) out.push({ id: g.id, devices });
  }
  const loose = host.pci.filter((d) => d.iommuGroup === undefined && d.kind !== "bridge");
  if (loose.length) out.push({ id: null, devices: loose });
  return out;
}

const slot = (address: string) => address.slice(0, address.lastIndexOf("."));

/** The devices that must move together with `address`: its IOMMU group and
 * the other functions of the same card (excluding SR-IOV VFs and their parent PF). */
export function companions(host: VmHost, address: string): string[] {
  const device = host.pci.find((d) => d.address === address);
  if (!device) return [address];
  const together = host.pci.filter(
    (d) =>
      d.kind !== "bridge" &&
      ((device.iommuGroup !== undefined && d.iommuGroup === device.iommuGroup) ||
        (!device.physfn && !d.physfn && slot(d.address) === slot(address))),
  );
  return [...new Set([address, ...together.map((d) => d.address)])].sort();
}

/** A device the server needs itself, except the console GPU (allowed with a warning). */
export const hostNeeds = (d: PciDevice) => !!d.hostUse && !(d.kind === "gpu" && d.hostUse.includes("screen"));
