/** Why a turn failed, by the code the server sends. A new code needs one line here. */
import type { Dictionary } from "../i18n";

export type FailureAction = "connect" | "key" | "model" | "again" | "continue" | "edit" | "settings" | "raiseBudget";

interface Failure {
  title: keyof Dictionary;
  body: keyof Dictionary;
  action: FailureAction;
  /** A second way out, when there is one. */
  other?: FailureAction;
}

const NO_MODEL: Failure = { title: "failNoModel", body: "failNoModelBody", action: "connect" };
const KEY: Failure = { title: "failKey", body: "failKeyBody", action: "key", other: "model" };
const CREDIT: Failure = { title: "failCredit", body: "failCreditBody", action: "model", other: "again" };
const LIMIT: Failure = { title: "failLimit", body: "failLimitBody", action: "again", other: "model" };
const BUDGET: Failure = { title: "failBudget", body: "failBudgetBody", action: "raiseBudget", other: "settings" };
const SILENT: Failure = { title: "failSilent", body: "failSilentBody", action: "continue", other: "model" };
const MODEL: Failure = { title: "failModel", body: "failModelBody", action: "model", other: "again" };
const UNREADABLE: Failure = { title: "failUnreadable", body: "failUnreadableBody", action: "again", other: "model" };
const WITHHELD: Failure = { title: "failWithheld", body: "failWithheldBody", action: "edit", other: "again" };
const STUCK: Failure = { title: "failStuck", body: "failStuckBody", action: "continue", other: "edit" };
const UNANSWERED: Failure = { title: "failUnanswered", body: "failUnansweredBody", action: "continue" };
const RESTARTED: Failure = { title: "failRestarted", body: "failRestartedBody", action: "again" };
const UNDELIVERED: Failure = { title: "failUndelivered", body: "failUndeliveredBody", action: "again" };
const UNREACHABLE: Failure = { title: "failUnreachable", body: "failUnreachableBody", action: "again" };
const UNKNOWN: Failure = { title: "failUnknown", body: "failUnknownBody", action: "again", other: "model" };

const BY_CODE: Record<string, Failure> = {
  app_unreachable: UNREACHABLE,
  no_provider: NO_MODEL,
  provider_auth_failed: KEY,
  provider_forbidden: KEY,
  provider_no_credit: CREDIT,
  rate_limited: LIMIT,
  usage_window_exceeded: LIMIT,
  budget_exhausted: BUDGET,
  daily_token_budget_exhausted: BUDGET,
  provider_timeout: SILENT,
  provider_connection_failed: SILENT,
  upstream_error: SILENT,
  model_not_found: MODEL,
  request_rejected: MODEL,
  invalid_model_output: UNREADABLE,
  empty_reply: UNREADABLE,
  reply_withheld: WITHHELD,
  door_refused: WITHHELD,
  action_refused: WITHHELD,
  unanswered_questions: UNANSWERED,
  doom_loop: STUCK,
  no_progress: STUCK,
  tool_failed: STUCK,
  restart_loop: RESTARTED,
  delivery_refused: UNDELIVERED,
  place_not_routed: UNDELIVERED,
  capability_not_supported: UNDELIVERED,
};

export function failureOf(code: string | undefined): Failure {
  return BY_CODE[code ?? ""] ?? UNKNOWN;
}
