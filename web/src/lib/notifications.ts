import type { Dictionary } from "../i18n";

export type NotifyStatus = NotificationPermission | "unsupported";
type NotifyStrings = Pick<Dictionary, "setNotifyGranted" | "setNotifyDenied" | "setNotifyUnsupported">;

export function browserNotificationPermission(): NotifyStatus {
  return typeof Notification === "undefined" ? "unsupported" : Notification.permission;
}

/** Shared status copy used by Settings > General and the composer notification offer. */
export function notificationStatusText(status: NotifyStatus, t: NotifyStrings): string | undefined {
  if (status === "granted") return t.setNotifyGranted;
  if (status === "denied") return t.setNotifyDenied;
  if (status === "unsupported") return t.setNotifyUnsupported;
  return undefined;
}
