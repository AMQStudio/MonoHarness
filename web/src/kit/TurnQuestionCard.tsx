import { Check } from "lucide-react";
import { useState } from "react";
import { cn, focusRing } from "../lib/utils";
import { useStore } from "../store";
import type { TurnQuestionField, TurnQuestionItem } from "../api/types";
import { ConnectPluginCard } from "./ConnectPluginCard";
import { Button } from "./ui/button";
import { Field, Textarea } from "./ui/field";
import { useT } from "./useT";

export function TurnQuestionCard({ messageId, item }: { messageId: string; item: TurnQuestionItem }) {
  if (item.connects) return <ConnectPluginCard messageId={messageId} item={item} pluginId={item.connects} />;
  const open = !item.answered && !item.dismissed;
  return open && item.fields?.length ? <FormCard messageId={messageId} item={item} fields={item.fields} /> : <AnswerCard messageId={messageId} item={item} />;
}

/** Several questions at once. What is left empty is not sent; each answer goes back with its question. */
function FormCard({ messageId, item, fields }: { messageId: string; item: TurnQuestionItem; fields: TurnQuestionField[] }) {
  const t = useT();
  const replyQuestion = useStore((s) => s.replyQuestion);
  const dismissQuestion = useStore((s) => s.dismissQuestion);
  const [values, setValues] = useState<Record<string, string>>(() => Object.fromEntries(fields.map((f) => [f.key, f.default_value ?? ""])));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const said = (f: TurnQuestionField) => (values[f.key] ?? "").trim();
  const answers = fields.filter(said).map((f) => `${f.label}${/[?:]$/.test(f.label) ? "" : ":"} ${said(f)}`);
  const complete = answers.length > 0;
  const run = (act: Promise<string | void | null>) => {
    setBusy(true);
    setError(null);
    void act.then((err) => { if (typeof err === "string" && err) setError(err); }).finally(() => setBusy(false));
  };
  return (
    <form
      aria-label={item.header}
      data-testid="turn-question-card"
      data-question-id={item.id}
      className="mt-2.5 min-w-0 space-y-4 rounded-xl border border-border bg-surface2/60 p-4 text-sm text-fg"
      onSubmit={(e) => { e.preventDefault(); if (complete && !busy) run(replyQuestion(messageId, item.id, answers)); }}
    >
      <div className="min-w-0 space-y-1">
        <h3 className="font-semibold wrap-anywhere">{item.header}</h3>
        {item.question && item.question !== item.header ? <p className="leading-relaxed wrap-anywhere text-mutedfg">{item.question}</p> : null}
      </div>
      {fields.map((f) => {
        const text = <Textarea className="min-h-10" rows={1} aria-label={f.label} value={values[f.key] ?? ""} disabled={busy} onChange={(e) => { setError(null); setValues({ ...values, [f.key]: e.target.value }); }} />;
        // A label around buttons would press the first of them.
        return f.options?.length ? (
          <div key={f.key} role="group" aria-label={f.label} className="min-w-0 space-y-1.5">
            <p className="font-medium wrap-anywhere">{f.label}</p>
            <div className="flex flex-wrap gap-1.5">{f.options.map((o) => (
              <Button key={o} size="sm" variant={said(f) === o ? "default" : "outline"} aria-pressed={said(f) === o} disabled={busy} className="!h-auto max-w-full py-1.5 text-left !whitespace-normal wrap-anywhere" onClick={() => setValues({ ...values, [f.key]: said(f) === o ? "" : o })}>{o}</Button>
            ))}</div>
            {text}
          </div>
        ) : <Field key={f.key} label={f.label} hint={f.description || undefined}>{text}</Field>;
      })}
      {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button type="submit" disabled={busy || !complete}>{t.questionSubmit}</Button>
        <Button variant="outline" disabled={busy} onClick={() => run(dismissQuestion(messageId, item.id))}>{t.questionSkip}</Button>
      </div>
    </form>
  );
}

function AnswerCard({
  messageId,
  item,
}: {
  messageId: string;
  item: TurnQuestionItem;
}) {
  const t = useT();
  const replyQuestion = useStore((s) => s.replyQuestion);
  const dismissQuestion = useStore((s) => s.dismissQuestion);
  const [selected, setSelected] = useState<string[]>([]);
  const [customText, setCustomText] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (item.answered || item.dismissed) {
    return (
      <div
        data-testid="turn-question-card"
        data-question-id={item.id}
        className="mt-2 min-w-0 rounded-xl border border-border bg-surface2/40 px-3 py-2 text-xs text-fg2"
      >
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="max-w-full rounded-md border border-border bg-surface px-2 py-0.5 font-medium wrap-anywhere text-fg">
            {item.header}
          </span>
          <span className="min-w-0 wrap-anywhere text-mutedfg">
            {item.answered
              ? item.secret ? t.questionSecretSaved : item.fields?.length ? t.questionAnswered : `${t.questionAnswered}: ${(item.answers ?? []).join(", ") || t.questionAnswered}`
              : t.questionSkipped}
          </span>
        </div>
        {item.answered && item.fields?.length ? <ul className="mt-1.5 space-y-1">{(item.answers ?? []).map((a) => <li key={a} className="wrap-anywhere text-fg">{a}</li>)}</ul> : null}
      </div>
    );
  }

  const toggleOption = (label: string) => {
    setSelected((prev) => {
      if (item.multiple) {
        return prev.includes(label) ? prev.filter((x) => x !== label) : [...prev, label];
      }
      return prev.includes(label) ? [] : [label];
    });
  };

  const trimmedCustom = customText.trim();
  const finalAnswers = trimmedCustom
    ? (item.multiple ? [...selected, trimmedCustom] : [trimmedCustom])
    : selected;

  const placeholder = item.secret ? t.questionSecretPlaceholder : t.questionCustomPlaceholder;

  async function submit() {
    if (finalAnswers.length === 0 || submitting) return;
    setSubmitting(true);
    setError(null);
    try {
      const err = await replyQuestion(messageId, item.id, finalAnswers);
      if (err) setError(err);
    } finally {
      setSubmitting(false);
    }
  }

  async function skip() {
    if (submitting) return;
    setSubmitting(true);
    try {
      await dismissQuestion(messageId, item.id);
    } finally {
      setSubmitting(false);
    }
  }

  return (
    <div
      role="region"
      aria-label={item.header}
      data-testid="turn-question-card"
      data-question-id={item.id}
      className="mt-2.5 min-w-0 space-y-2.5 rounded-xl border border-border bg-surface2/60 p-3 text-sm text-fg"
    >
      <div className="flex min-w-0 flex-wrap items-center justify-between gap-2">
        <span className="max-w-full rounded-md border border-border bg-surface px-2 py-0.5 text-xs font-semibold wrap-anywhere text-fg">
          {item.header}
        </span>
        <span className="text-xs font-medium text-mutedfg">{t.phaseWaitingQuestion}</span>
      </div>
      <p className="text-sm leading-relaxed wrap-anywhere text-fg">{item.question}</p>
      {item.options.length > 0 ? (
        <div className="space-y-1.5">
          {item.options.map((opt) => {
            const isSelected = selected.includes(opt.label);
            return (
              <button
                key={opt.label}
                type="button"
                aria-pressed={isSelected}
                disabled={submitting}
                onClick={() => toggleOption(opt.label)}
                className={cn(
                  focusRing,
                  "flex w-full min-w-0 items-start gap-2 rounded-lg border px-2.5 py-2 text-left transition-colors",
                  isSelected
                    ? "border-accent bg-surface font-medium text-fg"
                    : "border-border bg-surface/60 text-fg2 hover:bg-hover",
                )}
              >
                <span className="min-w-0 flex-1">
                  <span className="block text-xs font-medium wrap-anywhere text-fg">{opt.label}</span>
                  {opt.description ? (
                    <span className="block text-2xs leading-snug wrap-anywhere text-mutedfg">{opt.description}</span>
                  ) : null}
                </span>
                {isSelected ? <Check className="mt-0.5 size-3.5 shrink-0 text-accent" aria-hidden="true" /> : null}
              </button>
            );
          })}
        </div>
      ) : null}
      {item.custom !== false ? (
        <input
          type={item.secret ? "password" : "text"}
          autoComplete={item.secret ? "new-password" : "off"}
          value={customText}
          disabled={submitting}
          onChange={(e) => { setError(null); setCustomText(e.target.value); }}
          placeholder={placeholder}
          aria-label={placeholder}
          className={cn(
            focusRing,
            "h-8 w-full rounded-lg border border-border bg-surface px-2.5 text-xs text-fg placeholder:text-mutedfg",
          )}
        />
      ) : null}
      {error ? <p role="alert" className="text-xs text-err">{error}</p> : null}
      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="xs"
          disabled={submitting || finalAnswers.length === 0}
          onClick={() => void submit()}
        >
          {item.secret ? t.questionSecretSave : t.questionSubmit}
        </Button>
        <Button
          type="button"
          size="xs"
          variant="outline"
          disabled={submitting}
          onClick={() => void skip()}
        >
          {t.questionSkip}
        </Button>
      </div>
    </div>
  );
}
