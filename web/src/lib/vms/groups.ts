import type { PciDevice } from "../api/generated/PciDevice";
import type { VmConfig } from "../api/generated/VmConfig";
import type { VmHost } from "../api/generated/VmHost";
import type { VmPci } from "../api/generated/VmPci";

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

/** The server's built-in Intel graphics, which is always at this address. */
export const builtInGraphics = (d: { vendorId: string; address: string }) => d.vendorId === "8086" && d.address === "0000:00:02.0";

/** A VM with the built-in graphics shows its picture on the monitor, not in the dashboard. */
export const dashboardScreen = (c: VmConfig) => c.graphics.rescueScreen || !c.pci.some(builtInGraphics);

/** Whether the chosen device is still at its address; one that isn't has to be chosen again. */
export const stillThere = (host: VmHost, p: VmPci) =>
  host.pci.some((d) => d.address === p.address && !!p.path && d.path === p.path && d.vendorId === p.vendorId && d.deviceId === p.deviceId && (!p.serial || !d.serial || p.serial === d.serial));
