<script lang="ts" module>
  export type Internet = { kind: string; endpoint: string; region: string; access: string; secret: string; hostKey: string; oauthTokenId: string };
  export const newInternet = (kind = "gdrive"): Internet => ({ kind, endpoint: signsIn(kind) ? "server-backup" : "", region: "", access: "", secret: "", hostKey: "", oauthTokenId: "" });
  export const signsIn = (kind: string) => ["gdrive", "onedrive", "dropbox"].includes(kind);
  export const internetReady = (v: Internet) =>
    !!v.endpoint.trim() && !!v.access.trim() && (signsIn(v.kind) ? !!v.oauthTokenId : !!v.secret && (v.kind !== "sftp" || !!v.hostKey.trim()));
</script>

<script lang="ts">
  import { api } from "../api/client";
  import { describe } from "../errors";
  import { t } from "../i18n";
  import { Button, SelectField, TextArea, TextField } from "../ui";

  let { value = $bindable() }: { value: Internet } = $props();
  type SignIn = { sessionId: string; flow: "device" | "code"; authUrl: string; userCode?: string };
  let signIn = $state<SignIn | null>(null);
  let code = $state(""), busy = $state(false), note = $state(""), error = $state("");

  async function run(work: () => Promise<void>) {
    busy = true;
    note = error = "";
    try {
      await work();
    } catch (e) {
      error = describe(e);
    } finally {
      busy = false;
    }
  }
  const start = () =>
    run(async () => {
      value.oauthTokenId = code = "";
      signIn = await api.cloudBackup<SignIn>("oauth-start", { provider: value.kind, clientId: value.access.trim(), clientSecret: value.hostKey.trim() });
    });
  const complete = () =>
    run(async () => {
      const res = await api.cloudBackup<{ tokenId?: string }>("oauth-complete", {
        sessionId: signIn!.sessionId,
        code: signIn!.flow === "code" ? code.trim() : undefined,
      });
      if (!res.tokenId) return void (note = t("ui-cloud-oauth-pending"));
      value.oauthTokenId = res.tokenId;
      signIn = null;
    });
</script>

<div class="fields">
  {#if error}<p role="alert">{error}</p>{/if}
  <SelectField
    label={t("ui-cloud-storage")}
    bind:value={() => value.kind, (kind) => { value = newInternet(kind); signIn = null; }}
    options={["gdrive", "onedrive", "dropbox", "s3", "sftp"].map((kind) => ({ value: kind, label: kind === "s3" ? t("backup-setup-s3") : t(`ui-cloud-kind-${kind}`) }))}
  />
  <TextField
    label={signsIn(value.kind) ? t("ui-cloud-remote-folder") : t("backup-setup-address")}
    placeholder={value.kind === "s3" ? "https://s3.example.com/bucket/server" : value.kind === "sftp" ? "sftp://host:22/folder" : ""}
    need={!value.endpoint.trim()} bind:value={value.endpoint}
  />
  {#if value.kind === "s3"}
    <TextField label={t("ui-cloud-region")} bind:value={value.region} />
    <TextField label={t("ui-cloud-access-key")} autocomplete="off" need={!value.access.trim()} bind:value={value.access} />
    <TextField label={t("ui-cloud-secret-key")} type="password" autocomplete="off" need={!value.secret} bind:value={value.secret} />
  {:else if value.kind === "sftp"}
    <TextField label={t("ui-cloud-ssh-user")} autocomplete="off" need={!value.access.trim()} bind:value={value.access} />
    <TextField label={t("ui-cloud-host-key")} hint={t("ui-cloud-host-key-hint")} placeholder="ssh-ed25519 …" need={!value.hostKey.trim()} bind:value={value.hostKey} />
    <TextArea label={t("ui-cloud-private-key")} need={!value.secret} bind:value={value.secret} />
  {:else}
    <TextField label={t("ui-cloud-oauth-client-id")} autocomplete="off" need={!value.access.trim()} bind:value={value.access} />
    <TextField label={t("ui-cloud-oauth-client-secret")} type="password" autocomplete="off" bind:value={value.hostKey} />
    {#if signIn}
      <p>{t("ui-cloud-oauth-open")} <a href={signIn.authUrl} target="_blank" rel="noreferrer">{signIn.authUrl}</a></p>
      {#if signIn.userCode}<p><strong>{t("ui-cloud-oauth-user-code")}: {signIn.userCode}</strong></p>{/if}
      {#if signIn.flow === "code"}<TextField label={t("ui-cloud-oauth-code-input")} autocomplete="off" need={!code.trim()} bind:value={code} />{/if}
      <div><Button disabled={busy} invalid={signIn.flow === "code" && !code.trim()} need={t("form-authorize")} onclick={complete}>{t("ui-cloud-oauth-complete")}</Button></div>
    {:else}
      <div><Button disabled={busy} invalid={!value.access.trim()} need={value.access.trim() && !value.oauthTokenId ? t("form-authorize") : undefined} onclick={start}>{value.oauthTokenId ? t("ui-cloud-oauth-reauthorize") : t("ui-cloud-oauth-authorize")}</Button></div>
    {/if}
    {#if note || value.oauthTokenId}<p role="status">{note || t("ui-cloud-oauth-authorized")}</p>{/if}
  {/if}
</div>

<style>
  .fields { display: grid; gap: var(--enz-space-5); padding: 4px 2px 8px; }
  p { margin: 0; overflow-wrap: anywhere; font-size: var(--enz-text-footnote); color: var(--enz-text-muted); }
  p[role="alert"] { color: var(--enz-tone-error-fg); }
</style>
