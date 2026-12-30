import { CircleAlert } from "lucide-react";
import { useEffect, useState } from "react";
import type { Approval } from "../api/types";
import type { Dictionary } from "../i18n";
import { fieldWords, settingWords } from "../lib/settingWords";
import { actionSentence, sentenceText } from "../lib/steps";
import { cn, focusRing } from "../lib/utils";
import { asLines } from "../lib/words";
import { useStore } from "../store";
import { Button } from "./ui/button";
import { Reveal } from "./ui/stay";
import { fieldText } from "./settings/PluginFields";
import { useT } from "./useT";

const CODE = "thin-scroll max-h-44 overflow-auto rounded-md bg-surface2 px-3 py-2 font-mono text-xs leading-5 whitespace-pre-wrap break-all text-fg";
/** Words that somebody will read. */
const WORDS = "thin-scroll max-h-56 overflow-auto rounded-xl bg-surface px-4 py-2.5 font-sans text-base whitespace-pre-wrap wrap-anywhere text-fg";
const MAX_FACTS = 160;
const TITLES = { read: "askRead", write: "askChange", exec: "askRun", network: "askNetwork" } as const;

/** Arguments that only say where inside the app something goes; "Details" shows them. */
const INNER = new Set(["soul_id", "human_prompt", "timezone", "place", "schedule_id", "plugin_id"]);
/** Their sentence already says which action it is. */
const EXACT = new Set(["system.schedule_manage", "system.plugin_config"]);

/** The arguments that mean something to people, with their names as people know them, on one line: "Never answered: Lina, Dodik". */
function factsOf(args: object, locale: string, t: Dictionary, names: Record<string, string> = {}): string {
  // One setting can also be given as its key and its value.
  const { key: setting, value: wanted } = args as { key?: unknown; value?: unknown };
  if (typeof setting === "string" && wanted !== undefined) return factsOf({ [setting]: wanted }, locale, t, names);
  return Object.entries(args).filter(([key, value]) => !INNER.has(key) && value !== null && !(key === "action" && value === "create")).map(([key, value]) => {
    if (value && typeof value === "object" && !Array.isArray(value)) return factsOf(value, locale, t, names);
    const name = key.split(".").pop() ?? key;
    const words = (v: unknown) => settingWords(name, asLines(v), locale, t);
    return `${names[key] || fieldWords(name, t)}: ${Array.isArray(value) ? value.map(words).join(", ") || t.valueNone : words(value)}`;
  }).filter(Boolean).join(" · ");
}

/**
 * What an assistant wants to do: its own sentence, always quoted, and below it in the page's words
 * what really happens. The exact action is one press away. Nothing here takes the focus, so no key pressed for the composer allows it.
 */
export function ApprovalCard({ approval, waiting }: { approval: Approval; waiting: number }) {
  const t = useT();
  const resolveApproval = useStore((s) => s.resolveApproval);
  const [busy, setBusy] = useState(false);
  const [all, setAll] = useState(false);
  const { request } = approval;
  const locale = useStore((s) => s.resolvedLocale);
  // One assistant is "Mono", as everywhere on the page; of several, the one that asks is named.
  const name = useStore((s) => (s.souls.length > 1 ? s.souls.find((x) => x.id === approval.soul_id)?.name ?? approval.soul_name : undefined)) ?? "Mono";
  // Words for somebody else: the card says to whom, and shows them as they will be read.
  const reader = useStore((s) => (approval.action === "chat.speak" ? s.conversations.find((x) => x.place === approval.places?.[0])?.title ?? approval.places?.[0] : undefined));
  const place = request?.context;
  const where = typeof place === "object" ? place[locale] ?? place.en : place;
  const args = request && typeof request.arguments === "object" && request.arguments ? request.arguments : {};
  const isInteraction = approval.action === "system.interaction_request";
  const ixTitle = isInteraction && typeof (args as { title?: unknown }).title === "string" && (args as { title: string }).title.trim() ? (args as { title: string }).title.trim() : null;
  const ixPrompt = isInteraction
    ? (typeof (args as { prompt?: unknown }).prompt === "string" && (args as { prompt: string }).prompt.trim()
      ? (args as { prompt: string }).prompt.trim()
      : typeof (args as { question?: unknown }).question === "string" && (args as { question: string }).question.trim()
        ? (args as { question: string }).question.trim()
        : "")
    : null;
  const title = reader
    ? t.askWriteTo.replace("{name}", name).replace("{chat}", reader)
    : ixTitle ?? (request?.kind ? t[TITLES[request.kind]] : t.askUse).replace("{name}", name).replace("{label}", request?.label ?? t.stepTool);
  const sentence = request?.kind !== "exec" ? actionSentence(request, "running", locale, t) : undefined;
  // One line of a file name or a link reads well in the sentence; anything longer gets a box of its own.
  const boxed = Boolean(request?.subject) && (!sentence || request?.activity === undefined || /\n/.test(request?.subject ?? "") || (request?.subject?.length ?? 0) > 80);
  // A schedule is known by its name; that the card is about changing or deleting it is in the sentence.
  const scheduled = "schedule_id" in args;
  const schedule = useStore((s) => (scheduled ? s.schedules.find((x) => x.id === (args as { schedule_id?: unknown }).schedule_id) : undefined));
  // A plugin names its own settings.
  const plugin = useStore((s) => (approval.action === "system.plugin_config" ? s.plugins.find((x) => x.id === (args as { plugin_id?: unknown }).plugin_id) : undefined));
  // One that was installed a moment ago is not known here yet.
  const unknown = approval.action === "system.plugin_config" && !plugin?.config_schema?.length;
  const loadPlugins = useStore((s) => s.loadPlugins);
  useEffect(() => { if (unknown) void loadPlugins(); }, [unknown, loadPlugins]);
  const names = Object.fromEntries((plugin?.config_schema ?? []).map((f) => [f.key, fieldText(f.label, locale)]));
  const about = { ...(scheduled ? { label: schedule?.label || schedule?.prompt } : {}), ...args, ...(EXACT.has(approval.action ?? "") ? { action: null, op: null } : {}) };
  const facts = factsOf(Object.fromEntries(Object.entries(about).filter(([, value]) => value !== undefined && value !== request?.subject)), locale, t, names);
  // The app's own sentence about a plugin or person says everything; the ids behind it are under "Details".
  const plain = (approval.action === "system.plugin_manage" && Boolean(request?.subject))
    || (approval.action === "system.people_manage" && Boolean(sentence));
  const more = facts.length > MAX_FACTS || facts.includes("\n");
  const answer = (decision: "approved" | "denied") => {
    setBusy(true);
    void resolveApproval(approval.id, decision).finally(() => setBusy(false));
  };
  const says = approval.human_prompt ? t.askSays.replace("{name}", name).replace("{text}", approval.human_prompt) : null;
  return (
    <section aria-label={title} data-testid="approval-request" className="min-w-0 space-y-2 px-4 pt-4 pb-3.5 text-sm">
      <div className="flex min-w-0 items-baseline justify-between gap-3">
        <h2 className="min-w-0 font-medium wrap-anywhere text-fg">{says ?? title}</h2>
        {waiting > 1 ? <span className="shrink-0 text-xs text-mutedfg">{t.askCount.replace("{n}", String(waiting))}</span> : null}
      </div>
      {request ? (
        <>
          {boxed && !isInteraction ? <pre data-testid="approval-subject" tabIndex={0} aria-label={title} className={cn(focusRing, reader ? WORDS : CODE)}>{request.subject}</pre> : null}
          <p data-testid="approval-facts" className={cn("wrap-anywhere text-mutedfg", !plain && !isInteraction && more && "line-clamp-2")}>
            {isInteraction
              ? ixPrompt
              : [boxed ? says && title : sentence && sentenceText(sentence), where && t.askIn.replace("{label}", where), !plain && facts].filter(Boolean).join(" · ")}
          </p>
          <Reveal>{all ? <pre data-testid="approval-arguments" tabIndex={0} aria-label={t.askEverything} className={cn(focusRing, CODE)}>{asLines(request.arguments)}</pre> : null}</Reveal>
        </>
      ) : <p role="alert" className="text-err">{t.approvalNotDisplayable}</p>}
      {plain && (args as { action?: unknown }).action === "install" ? <p className="text-mutedfg">{t.askInstall}</p> : null}
      {approval.warning ? <p data-testid="approval-warning" className="flex min-w-0 gap-2 wrap-anywhere text-err"><CircleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0" /><span className="min-w-0">{t.askNoWayBack}</span></p> : null}
      <div className="flex flex-wrap items-center gap-2 pt-1.5">
        <Button className="max-md:flex-1" disabled={!request || busy} onClick={() => answer("approved")}>{t.allowOnce}</Button>
        <Button className="max-md:flex-1" variant="outline" disabled={busy} onClick={() => answer("denied")}>{t.dontAllow}</Button>
        {Object.keys(args).length > 0 ? <Button className="ml-auto" variant="ghost" aria-expanded={all} onClick={() => setAll(!all)}>{all ? t.askLess : t.askEverything}</Button> : null}
      </div>
    </section>
  );
}
