import { type Dictionary } from "../i18n";
import { extractUsageResetLabel, isUsageWindowExceeded } from "../lib/utils";
import { type UiMessage } from "../api/types";

function sanitizeManagedReasonTag(raw: UiMessage): string {
  const code = (raw.error_code ?? "").toLowerCase();
  const detail = (raw.error_detail ?? "").toLowerCase();
  const msg = (raw.error ?? "").toLowerCase();
  const combined = `${code} ${detail} ${msg}`;
  if (combined.includes("budget") || combined.includes("token_limit") || combined.includes("daily_token")) {
    return "daily token budget limit";
  }
  if (combined.includes("policy") || combined.includes("safety") || combined.includes("cedar") || combined.includes("door")) {
    return "safety/policy gate";
  }
  if (combined.includes("timeout") || combined.includes("timed out")) {
    return "provider timeout";
  }
  if (combined.includes("rate") || combined.includes("429") || combined.includes("quota")) {
    return "provider rate limit";
  }
  if (combined.includes("citation")) {
    return "citation/grounding check";
  }
  return "provider or policy gate";
}

/** N8: rolling usage-window exhaustion gets a friendly message + reset time, never generic busy text. */
export function friendlyUsageWindowMessage(raw: UiMessage, t: Dictionary): string | null {
  const parts = [raw.error_code, raw.error, raw.error_detail, raw.error_upstream_status];
  if (!isUsageWindowExceeded(parts)) return null;
  const reset = extractUsageResetLabel(parts.map((p) => String(p ?? "")).join(" "));
  return reset
    ? t.usageWindowExceeded.replace("{reset}", reset)
    : t.usageWindowExceededNoReset;
}

/** Failures the app explains in the user's language, in every shell. */
export function friendlyTurnError(raw: UiMessage, t: Dictionary): string | null {
  if (raw.error_code === "restart_loop") return t.errorRestartLoop;
  return friendlyUsageWindowMessage(raw, t);
}

export function friendlyManagedError(raw: UiMessage, t: Dictionary): string {
  const msg = raw.error ?? "";
  const lower = msg.toLowerCase();
  const code = (raw.error_code ?? "").toLowerCase();
  const detail = (raw.error_detail ?? "").toLowerCase();
  if (code === "provider_timeout" || /timed?\s?out/i.test(msg)) {
    return t.errorTimedOut;
  }
  const friendly = friendlyTurnError(raw, t);
  if (friendly) return friendly;
  // Output-format / empty-reply failures are not "model unavailable": show the
  // actual reason (the provider answered, just not with a usable reply).
  if (code === "invalid_model_output" || code === "empty_reply") {
    return msg || t.errorGeneric;
  }
  if (code === "provider_connection_failed") {
    return msg || t.managedConnectionInterrupted;
  }
  if (
    code === "daily_token_budget_exhausted" ||
    detail.includes("daily_token_budget") ||
    detail.includes("token_budget") ||
    lower.includes("daily_token_budget")
  ) {
    return t.managedDailyBudgetReached;
  }
  if (
    code === "rate_limited" ||
    raw.error_upstream_status === 429 ||
    lower.includes("rate limit") ||
    lower.includes("rate_limit") ||
    lower.includes("quota") ||
    lower.includes("429")
  ) {
    return t.managedRateLimited;
  }
  if (
    code === "model_not_found" ||
    lower.includes("not found at the provider") ||
    lower.includes("configured model") ||
    lower.includes("http://") ||
    lower.includes("https://") ||
    msg.includes("{")
  ) {
    return t.managedModelUnavailable;
  }
  if (
    code === "context_door_blocked" ||
    code === "door_refused" ||
    detail.includes("policy") ||
    detail.includes("cedar")
  ) {
    return t.managedPolicyBlocked;
  }
  if (code === "delivery_refused" || lower.includes("delivery_refused")) {
    return t.managedDeliveryRefused.replace("{reason}", sanitizeManagedReasonTag(raw));
  }
  if (code === "reply_withheld" || lower.includes("withheld")) {
    return t.managedReplyWithheldReason.replace("{reason}", sanitizeManagedReasonTag(raw));
  }
  return msg || t.errorGeneric;
}
