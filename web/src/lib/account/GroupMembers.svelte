<script lang="ts">
  import type { Account } from "../api/generated/Account";
  import { t } from "../i18n";
  import { accountAvatarUrl } from "../storage/shares";
  import { Switch, UserAvatar } from "../ui";

  let { accounts, members = $bindable() }: { accounts: Account[]; members: string[] } = $props();
</script>

<div class="members" role="group" aria-label={t("groups-members")}>
  {#each accounts as account (account.name)}
    <div class="member">
      <UserAvatar name={account.name} src={accountAvatarUrl(account)} size={28} />
      <div>
        <strong>{account.name}</strong>
        <small>{account.sharePassword ? t(`role-${account.role}`) : t("share-password-none-short")}</small>
      </div>
      <Switch
        label={account.name}
        bind:checked={() => members.includes(account.name), (on) => {
          members = on ? [...members, account.name] : members.filter((m) => m !== account.name);
        }}
      />
    </div>
  {/each}
</div>

<style>
  .members { display: flex; flex-direction: column; gap: var(--enz-space-4); }
  .member { display: flex; text-align: start; align-items: center; gap: var(--enz-space-5); color: var(--enz-text); }
  .member > div { flex: 1; min-width: 0; display: flex; flex-direction: column; }
  small { font-size: var(--enz-text-label); color: var(--enz-text-muted); }
</style>
