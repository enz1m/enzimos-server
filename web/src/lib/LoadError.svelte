<script lang="ts">
  import { t } from "./i18n";
  import Button from "./ui/Button.svelte";
</script>

<div role="alert">
  {t("error-unreachable")}
  <Button onclick={() => location.reload()}>{t("startup-retry")}</Button>
</div>
