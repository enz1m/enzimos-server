<script lang="ts">
  import { t } from "../i18n";
  import hdd from "../icons/drives/hdd.svg";
  import m2 from "../icons/drives/m2.svg";
  import ssd from "../icons/drives/ssd.svg";
  import usb from "../icons/drives/usb.svg";
  import { driveKind } from "./drives";

  let {
    disk,
    size = 32,
    named = false,
  }: {
    disk: { rotational: boolean; transport: string };
    size?: number;
    /** True where nothing beside the picture says what kind of drive it is. */
    named?: boolean;
  } = $props();
  const pictures = { hdd, ssd, m2, usb };
  const kind = $derived(driveKind(disk));
</script>

<img src={pictures[kind]} width={size} height={size} alt={named ? t(`drive-kind-${kind}`) : ""} title={named ? t(`drive-kind-${kind}`) : undefined} />

<style>
  img { flex: none; display: block; }
</style>
