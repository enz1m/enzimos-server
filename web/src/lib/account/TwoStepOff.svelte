<script lang="ts">
  // For somebody who lost the phone with the codes.
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, Question, TextField, showToast } from "../ui";

  let { name, onchanged }: { name: string; onchanged: () => void } = $props();
  let open = $state(false);
  let busy = $state(false);
  let password = $state("");
  let error = $state("");

  async function turnOff() {
    busy = true;
    error = "";
    try {
      await api.turnOffTwoStep(name, password);
      open = false;
      showToast("success", t("account-totp-off-done"));
      onchanged();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
      password = "";
    }
  }
</script>

<Button onclick={() => { password = error = ""; open = true; }}>{t("way-back-turn-off")}</Button>
<Question
  bind:open
  icon="shield-check"
  title={t("two-step-off-title", { name })}
  text={t("two-step-off-body", { name })}
  confirm={t("way-back-turn-off")}
  destructive
  {busy}
  {error}
  onconfirm={turnOff}
>
  <TextField label={t("server-password")} type="password" autocomplete="current-password" bind:value={password} />
</Question>
