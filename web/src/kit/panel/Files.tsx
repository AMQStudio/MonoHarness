import { FileDiff, FileText } from "lucide-react";
import { Suspense, lazy, useMemo } from "react";
import { fileChanges } from "../../lib/display";
import { mediaFilePath } from "../../lib/utils";
import { useStore } from "../../store";
import { useMonoApi } from "../MonoClientProvider";
import { Cell, List } from "../ui/list";
import { useT } from "../useT";

const PluginWebviewHost = lazy(() => import("../PluginWebviewHost").then((m) => ({ default: m.PluginWebviewHost })));

/** Files of this conversation: what was changed, what came out of it, and what was sent in. */
export function Files() {
  const t = useT();
  const api = useMonoApi();
  const messages = useStore((s) => s.messages);
  const openChanges = useStore((s) => s.openChanges);
  const contributions = useStore((s) => s.contributions);
  // A plugin can add what it keeps, like artifacts.
  const views = contributions?.chat_panels.filter((c) => c.under === "files") ?? [];
  const setPreview = useStore((s) => s.setPluginPreview);
  const { changed, made, sent } = useMemo(() => {
    // The newest version of a file is the one to open.
    const newestFirst = [...messages].reverse();
    const once = <T extends { name: string }>(list: T[]) => [...new Map([...list].reverse().map((x) => [x.name, x])).values()].reverse();
    return {
      changed: once(newestFirst.flatMap((m) => fileChanges(m.parts ?? []).filter((f) => f.change).map((f) => ({ name: f.path, messageId: m.id })))),
      made: once(newestFirst.flatMap((m) => (m.role === "assistant" ? m.media ?? [] : []).map((item) => ({ name: item.title || item.filename || mediaFilePath(item)?.split("/").pop() || item.kind, item })))),
      sent: once(newestFirst.flatMap((m) => (m.attachments ?? []).map((a) => ({ name: a.filename, a })))),
    };
  }, [messages]);
  return (
    <>
      {!changed.length && !made.length && !sent.length && !views.length ? <p className="px-3 py-2 text-sm text-mutedfg">{t.filesEmpty}</p> : null}
      {made.length ? <List title={t.filesMade}>{made.map(({ name, item }) => <Cell key={name} icon={<FileText />} title={name} onClick={() => setPreview({ name, mime: item.mime_type, streamUrl: item.handle ? api.attachmentUrl(item.handle) : item.url, text: item.content })} />)}</List> : null}
      {changed.length ? <List title={t.changes}>{changed.map((f) => <Cell key={f.name} icon={<FileDiff />} title={f.name.split("/").pop()} hint={f.name.includes("/") ? f.name : undefined} onClick={() => openChanges({ messageId: f.messageId, path: f.name })} />)}</List> : null}
      {sent.length ? <List title={t.filesSent}>{sent.map(({ name, a }) => <Cell key={a.handle} icon={<FileText />} title={name} onClick={() => setPreview({ name, mime: a.mime_type, streamUrl: api.attachmentUrl(a.handle) })} />)}</List> : null}
      {views.map((v) => (
        <List key={`${v.plugin_id}:${v.id}`} title={v.title}><Suspense fallback={null}><PluginWebviewHost contribution={v} embedded /></Suspense></List>
      ))}
    </>
  );
}
