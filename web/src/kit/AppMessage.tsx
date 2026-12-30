import { Ban, FileText, Image, MapPin, Mic, UserRound, Video } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import type { AppNative, AttachmentInfo, UiMessage } from "../api/types";
import { prefixApiUrl } from "../api/http";
import type { Dictionary } from "../i18n";
import { fewAtOnce } from "../lib/fewAtOnce";
import { cn, focusRing } from "../lib/utils";
import { useStore } from "../store";
import { PersonAvatar } from "./BotAvatar";
import { LinkedText } from "./LinkedText";
import { Reveal } from "./ui/stay";
import { UserAttachmentView } from "./UserMessageParts";
import { useT } from "./useT";

const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;

/** The reactions on a message, each sign once with how many gave it. */
export function Reactions({ message, mine }: { message: UiMessage; mine?: boolean }) {
  const all = message.reactions ?? [];
  const signs = [...new Set(all.map((r) => r.emoji))];
  return (
    <Reveal>{signs.length ? (
      <p data-testid="reactions" title={all.map((r) => `${r.from} ${r.emoji}`).join(", ")} className={cn("-mt-1.5 flex w-fit gap-1 rounded-full border border-border bg-surface px-2 py-0.5 text-sm", mine ? "ms-auto me-2" : "ms-2")}>
        {signs.map((sign) => { const n = all.filter((r) => r.emoji === sign).length; return <span key={sign}>{sign}{n > 1 ? <span className="ps-0.5 text-xs text-mutedfg">{n}</span> : null}</span>; })}
      </p>
    ) : null}</Reveal>
  );
}

/** Each one is a question to the person's phone. */
const fetchFew = fewAtOnce(2);

/** What something is whose bytes are not here, such as a photo from before the app was connected. Pressed, it is fetched from the app; a sticker comes by itself when it is in view. */
function Known({ app }: { app: AppNative }) {
  const t = useT();
  const place = useStore((s) => s.activePlace);
  const holder = useStore((s) => s.conversations.find((c) => c.place === s.activePlace)?.main ?? "");
  const preview = useStore((s) => s.setPluginPreview);
  const [state, setState] = useState<"known" | "coming" | "failed" | "only there">(app.seen_once ? "only there" : "known");
  const [src, setSrc] = useState("");
  const file = useRef<Uint8Array<ArrayBuffer>>(undefined);
  const left = useRef(false);
  useEffect(() => { left.current = false; return () => { left.current = true; }; }, []);
  useEffect(() => () => { if (src) URL.revokeObjectURL(src); }, [src]);
  const type = app.mime_type?.split(";")[0] ?? (app.type === "sticker" ? "image/webp" : "");
  const isShownHere = app.type === "sticker" || (app.kind !== "document" && app.kind !== undefined);
  const id = app.message_id;
  const show = (bytes: Uint8Array<ArrayBuffer>) => preview({ name: app.filename || t.appFile, mime: type, bytes });
  const open = async () => {
    if (!place || !id || state === "coming") return;
    if (file.current) { show(file.current); return; }
    setState("coming");
    try {
      const res = await fetchFew(() => fetch(prefixApiUrl(`/api/chats/file?${new URLSearchParams({ soul_id: holder, place, message_id: id })}`), { credentials: "same-origin" }));
      if (res.status === 410) { setState("only there"); return; }
      if (!res.ok) throw new Error(String(res.status));
      const bytes = new Uint8Array(await res.arrayBuffer());
      // Meanwhile another chat was opened: the file would lie over that one.
      if (left.current) return;
      setState("known");
      // An address of this page may only hold what cannot run in it.
      const inert = /^(image\/(?!svg)|audio\/|video\/)/.test(type) ? type : "application/octet-stream";
      if (isShownHere) setSrc(URL.createObjectURL(new Blob([bytes], { type: inert })));
      else { file.current = bytes; show(bytes); }
    } catch {
      setState("failed");
    }
  };
  const spot = useRef<HTMLSpanElement>(null);
  const openNow = useRef(open);
  openNow.current = open;
  const comesByItself = app.type === "sticker" && state === "known" && !src;
  useEffect(() => {
    if (!comesByItself || !spot.current || typeof IntersectionObserver === "undefined") return;
    const seen = new IntersectionObserver(([entry]) => {
      if (!entry.isIntersecting) return;
      seen.disconnect();
      void openNow.current();
    });
    seen.observe(spot.current);
    return () => seen.disconnect();
  }, [comesByItself]);
  if (src && isShownHere) {
    if (app.type === "sticker") return <img src={src} alt={app.emoji || t.appSticker} className="size-32 object-contain" />;
    if (app.kind === "voice" || app.kind === "audio") return <audio controls src={src} className="max-w-full" />;
    if (app.kind === "video" || app.kind === "gif") return <video controls src={src} className="max-h-72 max-w-full rounded-lg" />;
    return <img src={src} alt={t.appPhoto} className="max-h-72 max-w-[min(18rem,100%)] rounded-lg object-contain" />;
  }
  const note = state === "coming" ? t.appFileComing : state === "failed" ? t.appFileFailed : state === "only there" ? t.appFileOnlyThere : "";
  const pressed = (inner: ReactNode) => (
    <>
      <button type="button" disabled={!id || state === "only there"} aria-busy={state === "coming"} onClick={() => void open()} className={cn(focusRing, "max-w-full rounded-md text-left", state === "coming" && "opacity-60")}>{inner}</button>
      {note ? <span role="status" className="block pt-1 text-xs opacity-75">{note}</span> : null}
    </>
  );
  if (app.type === "sticker") return <span ref={spot} className="block">{state === "failed" ? pressed(<span className="text-4xl leading-tight">{app.emoji || "🙂"}</span>) : <span role="img" aria-label={t.appSticker} className="mono-late block size-32 rounded-2xl bg-surface2" />}</span>;
  const [Icon, words] = app.kind === "image" || app.kind === "gif" ? [Image, t.appPhoto] as const : app.kind === "video" ? [Video, t.appVideo] as const : app.kind === "voice" || app.kind === "audio" ? [Mic, t.appVoice] as const : [FileText, app.filename || t.appFile] as const;
  return pressed(<span className="flex max-w-full items-center gap-2"><Icon aria-hidden="true" className="size-4 shrink-0" /><span className="min-w-0 wrap-anywhere underline underline-offset-2">{words}{app.seconds ? ` · ${clock(app.seconds)}` : ""}</span></span>);
}

/** When it was written. */
function Clock({ at }: { at?: string }) {
  const locale = useStore((s) => s.resolvedLocale);
  const ms = Date.parse(at ?? "");
  if (Number.isNaN(ms)) return null;
  return <time dateTime={at} className="shrink-0 self-end pb-1 text-2xs text-mutedfg tabular-nums">{new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(ms)}</time>;
}

/** The body of what is not plain words; `null` when the words say everything. */
function native(app: AppNative, here: boolean, t: Dictionary): ReactNode {
  switch (app.type) {
    case "media": return here ? null : <Known app={app} />;
    case "sticker": return here ? null : <Known app={app} />;
    case "location": return (
      <a className="flex max-w-full items-center gap-2 underline underline-offset-2" target="_blank" rel="noreferrer noopener" href={`https://www.google.com/maps/search/?api=1&query=${Number(app.latitude)},${Number(app.longitude)}`}>
        <MapPin aria-hidden="true" className="size-4 shrink-0" /><span className="min-w-0 wrap-anywhere" title={`${app.latitude}, ${app.longitude}`}>{[app.name, app.address].filter(Boolean).join(", ") || t.appLocation}</span>
      </a>
    );
    case "contact": return <span className="flex max-w-full items-center gap-2"><UserRound aria-hidden="true" className="size-4 shrink-0" /><span className="min-w-0 wrap-anywhere"><span className="font-medium">{app.display_name}</span>{app.phone ? ` · ${app.phone}` : ""}</span></span>;
    case "poll_create": return <span className="grid min-w-0 gap-1"><span className="font-medium wrap-anywhere">{app.question}</span>{app.options?.map((o) => <span key={o} className="rounded-lg border border-current/20 px-2.5 py-1 text-sm wrap-anywhere">{o}</span>)}</span>;
    default: return null;
  }
}

/** Words that stand for a thing are drawn as the thing; the caption stays. */
function caption(message: UiMessage): string {
  const { app } = message;
  if (!app || app.type === "text" || message.edited) return message.text;
  if (app.type !== "media") return "";
  const known = [app.seconds !== undefined ? clock(app.seconds) : "", app.filename ?? ""].filter(Boolean);
  let rest = message.text.replace(/^(📷|🎬|🎤|📄)\s*/u, "");
  for (const word of known) if (rest.startsWith(word)) rest = rest.slice(word.length).trimStart();
  return rest;
}

/** A message of a connected app the way that app shows it: of somebody else on the left, of the owner on the right. */
export function AppMessage({ message, atts, goesOn }: { message: UiMessage; atts: AttachmentInfo[]; goesOn?: boolean }) {
  const t = useT();
  const mine = message.sender === undefined;
  const assistant = useStore((s) => s.souls.find((x) => x.id === s.conversations.find((c) => c.place === s.activePlace)?.main)?.name);
  const app: AppNative = message.app ?? { type: "text" };
  const words = caption(message);
  const thing = native(app, atts.length > 0, t);
  const sticker = app.type === "sticker";
  const bubble = mine ? "ms-auto rounded-br-[7px] bg-who text-white" : "rounded-bl-[7px] border border-border bg-surface text-fg";
  return (
    <div tabIndex={-1} data-message-id={message.id} data-testid="app-message" className={cn("mono-msg outline-none flex w-full items-start gap-2.5 px-4", goesOn ? "py-0.5" : "py-1.5", mine && "justify-end")}>
      {mine ? null : goesOn ? <span className="w-[30px] shrink-0" /> : <PersonAvatar name={message.sender ?? ""} size={30} />}
      <div className={cn("min-w-0 space-y-1.5", "max-w-[85%] sm:max-w-[76%]")}>
        {mine || goesOn ? null : <p className="flex h-[30px] items-center text-sm font-semibold"><span className="truncate">{message.sender}</span></p>}
        {message.revoked ? <p className={cn("flex w-fit max-w-full items-center gap-2 rounded-2xl border border-border px-4 py-2.5 text-base text-mutedfg italic", mine && "ms-auto")}><Ban aria-hidden="true" className="size-4 shrink-0" />{t.appDeleted}</p> : (
          <>
            {atts.map((a) => <div key={a.handle} className={cn("max-w-full", mine && "flex justify-end", sticker ? "[&>button]:size-32 [&>button]:rounded-none [&>button]:border-0 [&_img]:object-contain" : "[&>button]:size-auto [&_img]:max-h-72 [&_img]:w-auto [&_img]:max-w-[min(18rem,100%)]")}><UserAttachmentView att={a} /></div>)}
            {thing || words ? (
              <div className={cn("w-fit max-w-full text-base", sticker && !words ? "" : cn("rounded-2xl px-4 py-2.5", bubble))}>
                {app.quoted_text ? (
                  <blockquote className="mb-1.5 min-w-0 border-s-2 border-current/40 ps-2 text-sm">
                    {app.quoted_from ? <p className="truncate font-semibold">{app.quoted_from.me ? assistant : app.quoted_from.name}</p> : null}
                    <p className="line-clamp-2 wrap-anywhere opacity-75">{app.quoted_text}</p>
                  </blockquote>
                ) : null}
                {thing}
                {words ? <p className={cn("wrap-anywhere whitespace-pre-wrap", Boolean(thing) && "pt-1.5")}><LinkedText text={words} mentions={app.mentions} myName={assistant} />{message.edited ? <span className="ps-2 text-xs opacity-70">{t.appEdited}</span> : null}</p> : null}
              </div>
            ) : null}
          </>
        )}
        <Reactions message={message} mine={mine} />
      </div>
      <Clock at={message.created_at} />
    </div>
  );
}
