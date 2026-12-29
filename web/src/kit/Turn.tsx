import { MessagePrimitive } from "@assistant-ui/react";
import { Check, ChevronRight, Copy, FilePlus2, FileText, Globe, Info, Lightbulb, Shield, SquareTerminal, Wrench, type LucideIcon } from "lucide-react";
import { useEffect, useState, type ReactNode } from "react";
import type { TurnPart, UiMessage } from "../api/types";
import { fileChanges } from "../lib/display";
import { noteName, outcomeText, sentenceText, statusOf, summaryOf, turnBlocks, type Sentence, type Step, type StepIcon } from "../lib/steps";
/** What a message was before the turn ended, and how a person's joined message stands between blocks. */
import { hasTurnBody, hasVisibleTurnPart, isTurnActive, isTurnHalted, questionOf, splitTurnSegments } from "../lib/turnParts";
import { useCopyToClipboard } from "../lib/useCopyToClipboard";
import { cn, focusRing, formatElapsedShort, normalizeReasoningSpacing } from "../lib/utils";
import { useStore } from "../store";
import { MarkdownText } from "./assistant-ui/markdown-text";
import { AssistantMediaList } from "./AssistantMedia";
import { ChangesCard, DisplayItems } from "./DisplayItems";
import { Plan } from "./Plan";
import { PluginMessagePartCard } from "./PluginWebviewHost";
import { ScheduleLine } from "./ScheduleLine";
import { TurnQuestionCard } from "./TurnQuestionCard";
import { IconButton } from "./ui/button";
import { UserAttachmentView, UserText } from "./UserMessageParts";
import { useMonoApi } from "./MonoClientProvider";
import { useT } from "./useT";

const LINE = "flex w-fit max-w-full cursor-pointer list-none items-center gap-1.5 rounded-md text-sm text-mutedfg hover:text-fg [&::-webkit-details-marker]:hidden";
/** What an assistant says. */
export const BUBBLE = "w-fit max-w-full rounded-2xl rounded-bl-[7px] bg-surface2 px-4 py-2.5";
const CARD = "overflow-hidden rounded-lg border border-border";
const STEP_ICONS: Record<StepIcon, LucideIcon> = {
  read: FileText, write: FilePlus2, exec: SquareTerminal, network: Globe, other: Wrench, thought: Lightbulb, notice: Info,
};

/** Stable DOM identity of a part: live and reload must produce identical `[id, kind, status]`. */
function partAttrs(part: TurnPart) {
  return { "data-part-id": part.id, "data-part-kind": part.kind, "data-part-status": part.kind === "tool" ? part.state : part.status };
}

function SentenceText({ sentence: { before, subject, after } }: { sentence: Sentence }) {
  const note = subject && noteName(subject);
  return <>{before}{subject ? <span title={note ? subject : undefined} className={cn("mx-0.5", !note && "font-mono text-xs")}>{note ?? subject}</span> : null}{after}</>;
}

/** Raw input or output as text: a string as it is, a command's own output, or the whole value. */
function rawText(value: unknown): string {
  if (value == null || value === "") return "";
  if (typeof value === "string") return value;
  const { stdout, stderr } = value as { stdout?: unknown; stderr?: unknown };
  if (typeof stdout === "string" || typeof stderr === "string") return [stdout, stderr].filter(Boolean).join("\n");
  const text = JSON.stringify(value, null, 2);
  return text === "{}" || text === "[]" ? "" : text;
}

function Raw({ title, text: whole, plain }: { title: string; text: string; plain?: boolean }) {
  const t = useT();
  // On a hosted account the machine's own services are not the person's to see.
  const hosted = useStore((s) => s.deploymentMode) === "managed";
  const text = hosted ? whole.replace(/https?:\/\/(?:127\.0\.0\.1|localhost|\[::1\])[^\s"'<>]*/g, "[internal service]") : whole;
  const { isCopied, copyToClipboard } = useCopyToClipboard();
  return (
    <div className="bg-surface2 px-3 py-2">
      <div className="flex min-h-7 items-center justify-between gap-2 text-xs text-mutedfg">
        <span>{title}</span>
        <IconButton size="icon-sm" label={isCopied ? t.copied : t.copy} onClick={() => copyToClipboard(text)}>
          {isCopied ? <Check className="mono-swap" aria-hidden="true" /> : <Copy aria-hidden="true" />}
        </IconButton>
      </div>
      <pre
        tabIndex={0}
        role="group"
        aria-label={title}
        className={cn(focusRing, "thin-scroll max-h-64 overflow-auto rounded-sm text-xs leading-5 whitespace-pre-wrap break-words text-fg2", plain ? "font-sans" : "font-mono")}
      >{text}</pre>
    </div>
  );
}

/** `alone`: the only step of its group, which opens with the group. */
function StepRow({ step, alone }: { step: Step; alone: boolean }) {
  const t = useT();
  const api = useMonoApi();
  const Icon = STEP_ICONS[step.icon];
  const outcome = outcomeText(step, t);
  const thought = step.icon === "thought";
  const shown = step.display?.length ? step.display : undefined;
  // A diff or a terminal already says what was asked for.
  const input = shown?.some((x) => x.type !== "file") ? "" : rawText(step.input);
  const output = shown ? "" : rawText(typeof step.output === "string" && thought ? normalizeReasoningSpacing(step.output) : step.output);
  const opens = Boolean(input || output || shown);
  const head = (
    <>
      <Icon className={cn("size-4 shrink-0", step.outcome === "failed" ? "text-err" : "text-mutedfg")} aria-hidden="true" />
      <span className="min-w-0 flex-1 break-words text-fg2">
        {/* One line while closed, however long the command is; the outcome stays in view. */}
        <span className={cn(opens && "flex gap-1 group-open/step:block")}>
          <span className={cn(opens && "truncate group-open/step:whitespace-normal")}><SentenceText sentence={step.sentence} /></span>
          {outcome ? <span className={cn("shrink-0", step.outcome === "failed" ? "text-err" : "text-mutedfg")}> {outcome}</span> : null}
        </span>
        {step.reason ? <span className="block text-mutedfg">{t.youSaid.replace("{text}", step.reason)}</span> : null}
      </span>
      {step.ms >= 1000 && !thought ? <span className="shrink-0 text-xs text-mutedfg tabular-nums">{formatElapsedShort(step.ms / 1000)}</span> : null}
      {step.part.kind === "job" && step.part.state === "running" && step.part.place?.startsWith("task:") ? (
        <button
          type="button"
          className={cn(focusRing, "-my-0.5 shrink-0 rounded px-1.5 py-1 text-xs text-mutedfg hover:bg-hover hover:text-fg")}
          onClick={(e) => {
            e.preventDefault();
            e.stopPropagation();
            if (step.part.kind === "job" && step.part.place) void api.cancelChat(step.part.place);
          }}
        >
          {t.stepTaskStop}
        </button>
      ) : null}
    </>
  );
  const row = "flex w-full items-center gap-2.5 px-3 py-2 text-left text-sm";
  if (!opens) return <div data-testid="turn-step" {...partAttrs(step.part)} className={row}>{head}</div>;
  return (
    <details data-testid="turn-step" className="group/step" open={alone} {...partAttrs(step.part)}>
      <summary className={cn(focusRing, row, "cursor-pointer list-none hover:bg-hover [&::-webkit-details-marker]:hidden")}>{head}</summary>
      <div className="divide-y divide-border border-t border-border">
        {input ? <Raw title={step.part.kind === "tool" ? `${t.toolInput} · ${step.part.name}` : t.toolInput} text={input} /> : null}
        {shown ? <DisplayItems items={shown} pluginId={step.part.kind === "tool" ? step.part.plugin_id : undefined} /> : null}
        {output ? (
          <Raw
            plain={thought}
            title={thought ? t.thinking : step.exitCode ? t.toolOutputCode.replace("{code}", String(step.exitCode)) : t.toolOutput}
            text={output}
          />
        ) : null}
      </div>
    </details>
  );
}

function StepGroup({ steps }: { steps: Step[] }) {
  const t = useT();
  const { before, subject, after } = summaryOf(steps, t);
  // A single step names what it worked on: one line, however long the command is, with its end in view.
  const summary = subject
    ? <span className="flex min-w-0"><span className="truncate"><SentenceText sentence={{ before, subject, after: "" }} /></span><span className="shrink-0 whitespace-pre">{after}</span></span>
    : <span className="min-w-0 break-words">{before}{after}</span>;
  const alone = steps.length === 1;
  if (alone && !steps[0].reason && !rawText(steps[0].input) && !rawText(steps[0].output) && !steps[0].display?.length) {
    return <div data-testid="turn-steps" className="text-sm text-mutedfg"><div data-testid="turn-step" {...partAttrs(steps[0].part)}>{summary}</div></div>;
  }
  return (
    <details data-testid="turn-steps" className="group/steps">
      <summary className={cn(focusRing, LINE)}>
        {summary}
        <ChevronRight className="size-4 shrink-0 transition-transform group-open/steps:rotate-90" aria-hidden="true" />
      </summary>
      <div className={cn(CARD, "mt-2 divide-y divide-border")}>
        {steps.map((step) => <StepRow key={step.part.id} step={step} alone={alone} />)}
      </div>
    </details>
  );
}

function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 500);
    return () => clearInterval(id);
  }, [since]);
  return <span aria-hidden="true" data-testid="turn-elapsed" className="shrink-0 tabular-nums">{formatElapsedShort((now - since) / 1000)}</span>;
}

/** The one line of a working turn. The live region of the page says it aloud, without the seconds. */
function StatusLine({ message }: { message: UiMessage }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const status = statusOf(message, locale, t);
  if (!status) return null;
  const line = (
    <>
      {status.mark === "you"
        ? <Shield className="size-4 shrink-0 text-warn" aria-hidden="true" />
        : <span data-testid="working-mark" aria-hidden="true" className="mono-dots flex shrink-0 gap-1 pr-1"><i /><i /><i /></span>}
      <span key={sentenceText(status.sentence)} className="mono-swap min-w-0 origin-left truncate"><SentenceText sentence={status.sentence} /></span>
      {status.mark === "work" ? <Elapsed since={status.since} /> : null}
    </>
  );
  if (!status.reasoning) return <div data-testid="turn-status" className="flex items-center gap-2 text-sm text-mutedfg">{line}</div>;
  return (
    <details data-testid="turn-status" className="group/status">
      <summary className={cn(focusRing, LINE, "gap-2")}>
        {line}
        <ChevronRight className="size-4 shrink-0 transition-transform group-open/status:rotate-90" aria-hidden="true" />
      </summary>
      <p data-testid="live-reasoning" className="thin-scroll mt-2 max-h-64 overflow-auto text-sm whitespace-pre-wrap break-words text-mutedfg">{normalizeReasoningSpacing(status.reasoning)}</p>
    </details>
  );
}

/** A turn's visible content: prose, finished steps, cards, and the status line while it works. */
export function Turn({ message, contentLength, isInlineHtmlActive, parts: partsOverride, showTail = true, textOffset = 0 }: {
  message: UiMessage;
  /** Text parts the runtime exposes; it can be one commit behind `message.parts`. */
  contentLength: number;
  isInlineHtmlActive: (key: string) => boolean;
  /** Optional subset of `message.parts` when splitting around joined person messages. */
  parts?: TurnPart[];
  /** Whether this slice renders the live status line, plan, and changes card. */
  showTail?: boolean;
  /** Starting index into the assistant-ui runtime's text parts for this slice. */
  textOffset?: number;
}) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const allParts = message.parts ?? [];
  const parts = partsOverride ?? allParts;
  const active = isTurnActive(message);
  const titleKey = (title: string | undefined) => (title ?? "").trim().toLowerCase();
  const delivered = new Set(allParts.flatMap((p) => (p.kind === "media" ? p.items.map((item) => titleKey(item.title)) : [])));
  const shown = parts.filter((part) => part.kind !== "artifact" || part.inline?.eligible || !part.title || !delivered.has(titleKey(part.title)));
  const plan = showTail ? allParts.findLast((part) => part.kind === "tasks") : undefined;
  // A chat goes on for ever: what an earlier answer finished is not part of this one's plan.
  const before = useStore((s) => {
    if (!plan) return undefined;
    const at = s.messages.findIndex((m) => m.id === message.id);
    return s.messages.slice(0, Math.max(at, 0)).findLast((m) => m.parts?.some((part) => part.kind === "tasks"))?.parts?.findLast((part) => part.kind === "tasks");
  });
  const over = new Set(before?.tasks.flatMap((task) => (task.status === "completed" ? [task.title] : [])));
  const tasks = plan?.tasks.filter((task) => task.status !== "completed" || !over.has(task.title)) ?? [];
  // Only a file edit or a command can have changed something that is kept.
  const touched = showTail && allParts.some((part) => part.kind === "tool" && (part.action?.kind === "write" || part.display?.some((item) => item.type !== "file")));
  let textIndex = textOffset;
  const prose = (index: number, text: string): ReactNode => index < contentLength
    ? <MessagePrimitive.PartByIndex index={index} components={{ Text: MarkdownText }} />
    : <p className="whitespace-pre-wrap">{text}</p>;
  const card = (part: TurnPart): ReactNode => {
    switch (part.kind) {
      case "speech": return prose(textIndex++, part.text);
      case "message": return <JoinedMessage part={part} />;
      case "media": return <AssistantMediaList messageId={message.id} items={part.items} isInlineHtmlActive={isInlineHtmlActive} />;
      case "plugin_part": return <PluginMessagePartCard partType={part.part_type} pluginId={part.plugin_id} partKind={part.part_kind} data={part.data} />;
      case "question": return <TurnQuestionCard messageId={message.id} item={questionOf(part)} />;
      case "artifact": return (
        <div data-testid="linked-artifact-card" data-artifact-id={part.artifact_id} className={cn(CARD, "flex items-center gap-2.5 bg-surface px-3 py-2 text-sm font-medium")}>
          <FileText className="size-4 shrink-0 text-fg2" aria-hidden="true" />
          <span className="min-w-0 break-words">{part.title || t.artifacts}</span>
        </div>
      );
      default: return null;
    }
  };
  const blocks = turnBlocks(shown, locale, t);
  const showStatus = showTail && active;
  if (blocks.length === 0 && !(showTail && message.pending && message.preview_text) && !(plan && tasks.length > 0) && !showStatus && !(showTail && !active && fileChanges(allParts).length > 0)) {
    return null;
  }
  return (
    <div className="min-w-0 space-y-2 text-base text-fg" data-testid="turn">
      {blocks.map((block) => block.type === "steps"
        ? <StepGroup key={block.key} steps={block.steps} />
        : <div key={block.part.id} {...partAttrs(block.part)} className={cn(block.part.kind === "speech" && cn(BUBBLE, "mono-committed-speech"), active && block.part.kind !== "speech" && "mono-swap origin-left")}>{card(block.part)}</div>)}
      {showTail && message.pending && message.preview_text ? (
        <div data-streaming="true" className={BUBBLE}>{prose(textIndex, message.preview_text)}</div>
      ) : null}
      {plan && tasks.length > 0 ? <div {...partAttrs(plan)}><Plan tasks={tasks} live={active} halted={isTurnHalted(message)} /></div> : null}
      {/* A finished step takes the place of the line that announced it; the next line starts below. */}
      {showStatus ? <StatusLine key={blocks.length} message={message} /> : showTail ? (
        <ChangesCard messageId={message.id} turnId={touched ? message.turn_id : undefined} soulId={message.soul_id} files={fileChanges(allParts)} />
      ) : null}
    </div>
  );
}

/** A message from a person that joined a running turn, rendered outside the assistant header block. */
export function JoinedMessage({ part }: { part: Extract<TurnPart, { kind: "message" }> }) {
  if (part.schedule) return <ScheduleLine name={part.schedule} className="mono-msg px-4 pt-4" />;
  return (
    <div className="mono-msg flex w-full justify-end px-4 py-1.5" data-testid="joined-message" {...partAttrs(part)}>
      <div className="flex max-w-[85%] flex-col items-end gap-1.5 sm:max-w-[76%]">
        {part.attachments?.map((a) => <UserAttachmentView key={a.handle} att={a} />)}
        <div className="mono-who ms-auto w-fit rounded-2xl rounded-br-[7px] bg-who px-4 py-2.5 text-base text-white [&_a]:text-white [&_code]:bg-white/20">
          <UserText type="text" text={part.text} status={{ type: "complete" }} />
        </div>
      </div>
    </div>
  );
}

export { hasTurnBody, hasVisibleTurnPart, splitTurnSegments };
