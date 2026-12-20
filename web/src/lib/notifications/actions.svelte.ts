import { describe } from "../errors";
import type { InboxNotification, NotificationsClient } from "./types";

export function notificationActions(client: () => NotificationsClient, refresh: () => void) {
  let error = $state("");
  let saving = false;

  async function save(change: () => Promise<void>) {
    if (saving) return false;
    saving = true;
    error = "";
    try {
      await change();
    } catch (e) {
      error = describe(e);
      return false;
    } finally {
      saving = false;
    }
    refresh();
    return true;
  }

  return {
    get error() { return error; },
    read: (item: InboxNotification) => item.read || save(() => client().markRead(item.id)),
    readAll: () => save(() => client().markAllRead()),
    dismiss: (item: InboxNotification) => save(() => client().dismiss(item.id)),
  };
}
