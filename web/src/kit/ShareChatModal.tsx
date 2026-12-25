import { Link2, MessageCircle, Send, Share2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { cn } from "../lib/utils";
import { useStore } from "../store";
import { type UiMessage } from "../api/types";
import { Dialog } from "./ui/dialog";
import { Button } from "./ui/button";
import { extractAttachmentMarkers } from "./attachmentMarkers";
import { useMonoApi } from "./MonoClientProvider";
import { useT } from "./useT";

export interface ShareRequest {
  scope: "message" | "conversation";
  title: string;
  messages: Array<{ role: "user" | "assistant"; text: string }>;
}

export interface ShareResult {
  url: string;
}

export function ShareChatModal({
  open,
  targetMessageId,
  targetPlace,
  activePlace,
  messages: activeMessages,
  sessionTitle,
  onShare,
  onClose,
}: {
  open: boolean;
  targetMessageId?: string;
  targetPlace?: string;
  activePlace?: string | null;
  messages: readonly UiMessage[];
  sessionTitle: string;
  onShare?: (req: ShareRequest) => Promise<ShareResult>;
  onClose: () => void;
}) {
  const t = useT();
  const api = useMonoApi();
  const toast = useStore((s) => s.toast);
  const [scope, setScope] = useState<"message" | "conversation">(targetMessageId ? "message" : "conversation");
  const [urlsByScope, setUrlsByScope] = useState<{ message?: string; conversation?: string }>({});
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  const [fetchedMessages, setFetchedMessages] = useState<UiMessage[] | null>(null);

  useEffect(() => {
    const place = targetPlace ?? activePlace;
    // The open chat is all here unless it has older pages.
    if (!open || !place || (place === activePlace && !useStore.getState().olderByPlace[place])) {
      setFetchedMessages(null);
      return;
    }
    let cancelled = false;
    void api.wholeChat(place)
      .then((loaded) => {
        if (!cancelled) setFetchedMessages(loaded);
      })
      .catch(() => {
        if (!cancelled) setFetchedMessages([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, targetPlace, activePlace]);

  const messages = fetchedMessages ?? (targetPlace && targetPlace !== activePlace ? [] : activeMessages);

  const effectiveMessage = useMemo(() => {
    if (targetMessageId) {
      const hit = messages.find((m) => m.id === targetMessageId && !m.pending);
      if (hit) return hit;
    }
    for (let i = messages.length - 1; i >= 0; i -= 1) {
      const m = messages[i];
      if (m.role === "assistant" && !m.pending && m.text.trim()) return m;
    }
    return undefined;
  }, [messages, targetMessageId]);

  useEffect(() => {
    if (!open) return;
    setScope(targetMessageId ? "message" : "conversation");
    setUrlsByScope({});
    setBusy(false);
    setCopied(false);
  }, [open, targetMessageId]);

  const scopedMessages = useMemo<Array<{ role: "user" | "assistant"; text: string }>>(() => {
    if (scope === "message" && effectiveMessage) {
      return [{ role: effectiveMessage.role === "user" ? "user" : "assistant", text: effectiveMessage.text }];
    }
    const cutoff = effectiveMessage ? messages.findIndex((m) => m.id === effectiveMessage.id) : -1;
    const slice = cutoff >= 0 ? messages.slice(0, cutoff + 1) : messages;
    return slice
      .filter((m) => (m.role === "user" || m.role === "assistant") && !m.pending)
      .map((m) => ({
        role: m.role === "user" ? ("user" as const) : ("assistant" as const),
        text: extractAttachmentMarkers(m.text).text.trim(),
      }))
      .filter((m) => m.text.length > 0);
  }, [scope, effectiveMessage, messages]);

  const previewText = useMemo(() => {
    if (scope === "message" && scopedMessages.length === 1) {
      return scopedMessages[0].text;
    }
    return scopedMessages.map((m) => `${m.role === "user" ? "You" : "Assistant"}: ${m.text}`).join("\n\n");
  }, [scope, scopedMessages]);

  async function ensureShareUrl(nextScope: "message" | "conversation"): Promise<string | null> {
    if (!onShare) return null;
    const cached = urlsByScope[nextScope];
    if (cached) return cached;
    setBusy(true);
    try {
      const res = await onShare({ scope: nextScope, title: sessionTitle, messages: scopedMessages });
      setUrlsByScope((prev) => ({ ...prev, [nextScope]: res.url }));
      return res.url;
    } catch {
      toast("err", t.shareError);
      return null;
    } finally {
      setBusy(false);
    }
  }

  async function handleCopyLink() {
    const url = await ensureShareUrl(scope);
    if (!url) return;
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      try {
        await navigator.clipboard.writeText(url);
      } catch {
        toast("err", t.shareError);
        return;
      }
    }
    setCopied(true);
    toast("ok", t.linkCopied);
  }

  async function handleSocialShare(platform: "whatsapp" | "facebook" | "telegram") {
    const url = await ensureShareUrl(scope);
    if (!url) return;
    const encodedUrl = encodeURIComponent(url);
    const encodedTitleUrl = encodeURIComponent(`${sessionTitle} ${url}`);
    const encodedTitle = encodeURIComponent(sessionTitle);
    const target =
      platform === "whatsapp"
        ? `https://wa.me/?text=${encodedTitleUrl}`
        : platform === "facebook"
          ? `https://www.facebook.com/sharer/sharer.php?u=${encodedUrl}`
          : `https://t.me/share/url?url=${encodedUrl}&text=${encodedTitle}`;
    if (typeof window !== "undefined") {
      window.open(target, "_blank", "noopener,noreferrer");
    }
  }

  const shareCaption = scope === "message" ? t.shareCaptionMessage : t.shareCaptionConversation;
  const socialBtn =
    "inline-flex size-9 items-center justify-center rounded-full border border-border bg-surface text-fg2 transition-colors hover:bg-surface2 hover:text-fg disabled:opacity-50";

  return (
    <Dialog open={open} onClose={onClose} title={t.shareTitle}>
      <div className="space-y-4 px-5 py-4" data-testid="share-chat-modal">
        <div className="max-h-44 overflow-y-auto rounded-xl border border-border bg-surface2/50 p-3 text-xs leading-relaxed text-fg2 whitespace-pre-wrap">
          {previewText}
        </div>

        <div className="grid grid-cols-2 gap-1 rounded-xl border border-border bg-surface2 p-1" role="group" aria-label={t.shareTitle}>
          <button
            type="button"
            disabled={!effectiveMessage}
            aria-pressed={scope === "message"}
            onClick={() => { setScope("message"); setCopied(false); }}
            className={cn(
              "rounded-lg px-3 py-1.5 text-xs font-medium transition-colors disabled:opacity-40",
              scope === "message" ? "bg-surface text-fg shadow-sm" : "text-mutedfg hover:text-fg",
            )}
          >
            {t.shareScopeMessage}
          </button>
          <button
            type="button"
            aria-pressed={scope === "conversation"}
            onClick={() => { setScope("conversation"); setCopied(false); }}
            className={cn(
              "rounded-lg px-3 py-1.5 text-xs font-medium transition-colors",
              scope === "conversation" ? "bg-surface text-fg shadow-sm" : "text-mutedfg hover:text-fg",
            )}
          >
            {t.shareScopeConversation}
          </button>
        </div>

        <p className="text-xs leading-relaxed text-mutedfg" data-testid="share-privacy-caption">
          {shareCaption}
        </p>

        <div className="flex flex-wrap items-center justify-between gap-3 pt-1">
          <Button
            type="button"
            size="sm"
            disabled={busy || scopedMessages.length === 0}
            onClick={() => { void handleCopyLink(); }}
            className="rounded-full"
          >
            <Link2 className="size-3.5" aria-hidden="true" />
            {copied ? t.linkCopied : t.copyLink}
          </Button>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaWhatsApp}
              title={t.shareViaWhatsApp}
              onClick={() => { void handleSocialShare("whatsapp"); }}
              className={socialBtn}
            >
              <MessageCircle className="size-4" aria-hidden="true" />
            </button>
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaFacebook}
              title={t.shareViaFacebook}
              onClick={() => { void handleSocialShare("facebook"); }}
              className={socialBtn}
            >
              <Share2 className="size-4" aria-hidden="true" />
            </button>
            <button
              type="button"
              disabled={busy || scopedMessages.length === 0}
              aria-label={t.shareViaTelegram}
              title={t.shareViaTelegram}
              onClick={() => { void handleSocialShare("telegram"); }}
              className={socialBtn}
            >
              <Send className="size-4" aria-hidden="true" />
            </button>
          </div>
        </div>
      </div>
    </Dialog>
  );
}
