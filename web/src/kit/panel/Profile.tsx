import { Clock, MessageCircleQuestion, Signpost, Star, Trash2, UserPlus, X } from "lucide-react";
import { useState } from "react";
import type { Conversation, Soul } from "../../api/types";
import { chatName, isOnlyRead } from "../../lib/chats";
import { tint } from "../../lib/look";
import { WIDE, useMedia } from "../../lib/useMedia";
import { chatAt, useStore } from "../../store";
import { BotAvatar } from "../BotAvatar";
import { ChatFace } from "../ChatRow";
import { DeleteChatModal } from "../DeleteChatModal";
import { formatModelName } from "../ProviderBrand";
import { AssistantDetails } from "../settings/AssistantDetails";
import { Button, IconButton } from "../ui/button";
import { Popover } from "../ui/popover";
import { Cell, Choice, List } from "../ui/list";
import { MenuItem } from "../ui/row";
import { useT } from "../useT";

export function Profile({ chat }: { chat: Conversation }) {
  const souls = useStore((s) => s.souls);
  const soul = souls.find((x) => x.id === chat.main);
  if (chat.kind === "channel") return <Channel chat={chat} souls={souls} />;
  if (chat.kind === "pair") return <Pair chat={chat} souls={souls} />;
  return soul ? <Assistant key={soul.id} soul={soul} /> : null;
}

/** Puts words for an assistant into the message field, for the person to finish. */
function useStartWriting(soulId: string) {
  const wide = useMedia(WIDE);
  return (text: string) => {
    const { activePlace, selectSession, setDraft, openPanel } = useStore.getState();
    const chat = chatAt(useStore.getState(), activePlace);
    if (chat && isOnlyRead(chat)) void selectSession(`web:${soulId}`);
    setDraft(text);
    // The panel lies over the message field here.
    if (!wide) openPanel(null);
    setTimeout(() => document.getElementById("message")?.focus());
  };
}

function Assistant({ soul }: { soul: Soul }) {
  const t = useT();
  const write = useStartWriting(soul.id);
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const edit = () => setAssistantForm(soul.id);
  return (
    <div style={tint(soul)}>
      <div className="flex flex-col items-center pt-3 pb-5 text-center">
        <button type="button" aria-label={t.editBot} onClick={edit} className="rounded-[32%] transition-transform active:scale-95"><BotAvatar soul={soul} size={84} /></button>
        <h2 className="mt-3 text-xl font-semibold">{soul.name}</h2>
        {soul.bio ? <p className="text-sm text-mutedfg">{soul.bio}</p> : null}
        <Button variant="outline" size="sm" className="mt-3" onClick={() => write(t.askToSetUpDraft)}><MessageCircleQuestion aria-hidden="true" />{t.askToSetUp}</Button>
      </div>
      <AssistantDetails soul={soul} />
    </div>
  );
}

function Channel({ chat, souls }: { chat: Conversation; souls: readonly Soul[] }) {
  const t = useT();
  const saveChannel = useStore((s) => s.saveChannel);
  const deleteSession = useStore((s) => s.deleteSession);
  const models = useStore((s) => s.models);
  const [adding, setAdding] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const outside = souls.filter((x) => !chat.members.includes(x.id));
  const save = (body: Parameters<typeof saveChannel>[1]) => void saveChannel(chat.place, body);
  return (
    <>
      <div className="flex flex-col items-center pt-3 pb-5 text-center">
        <ChatFace chat={chat} souls={souls} size={84} />
        <h2 className="mt-3 text-xl font-semibold">{chatName(chat, souls, t)}</h2>
        <p className="text-sm text-mutedfg">{t.assistantsCount.replace("{n}", String(chat.members.length))}</p>
      </div>
      <List
        title={t.assistants}
        action={outside.length ? (
          <Popover open={adding} onOpenChange={setAdding} align="end" className="w-56" trigger={<IconButton label={t.channelAdd} aria-haspopup="menu"><UserPlus /></IconButton>}>
            {outside.map((x) => <MenuItem key={x.id} icon={<BotAvatar soul={x} size={22} />} onClick={() => { setAdding(false); save({ members: [...chat.members, x.id] }); }}>{x.name}</MenuItem>)}
          </Popover>
        ) : null}
      >
        {chat.members.map((id) => {
          const soul = souls.find((x) => x.id === id);
          if (!soul) return null;
          const main = chat.main === id;
          return (
            <Cell key={id} icon={<BotAvatar soul={soul} size={34} />} title={soul.name} hint={main ? t.channelAnswersFirst : soul.bio}>
              <IconButton label={main ? t.channelMain : `${t.channelMakeMain}: ${soul.name}`} aria-pressed={main} onClick={() => { if (!main) save({ main: id }); }}><Star className={main ? "fill-current text-warn" : undefined} /></IconButton>
              {chat.members.length > 1 ? <IconButton label={t.channelRemove.replace("{name}", soul.name)} onClick={() => save({ members: chat.members.filter((x) => x !== id), ...(main ? { main: chat.members.find((x) => x !== id) } : {}) })}><X /></IconButton> : null}
            </Cell>
          );
        })}
      </List>
      <List title={t.howItWorks}>
        <Choice icon={<Clock />} title={t.channelLevel} value={chat.level ?? "called"} onPick={(level) => save({ level })} options={[{ id: "called", label: t.levelCalled, hint: t.levelCalledHint }, { id: "important", label: t.levelImportant, hint: t.levelImportantHint }, { id: "active", label: t.levelActive, hint: t.levelActiveHint }]} />
        <Choice icon={<Signpost />} title={t.director} value={chat.director ?? ""} onPick={(id) => save({ director: id || null })} options={[{ id: "", label: t.directorDefault, hint: t.directorDefaultHint }, { id: "auto", label: t.auto, hint: t.directorAutoHint }, ...models.filter((m) => !m.retired).map((m) => ({ id: m.alias, label: m.display_name || formatModelName(m.alias) })), { id: "off", label: t.directorOff, hint: t.directorOffHint }]} />
      </List>
      <List><Cell icon={<Trash2 className="text-err!" />} title={<span className="text-err">{t.channelDelete}</span>} onClick={() => setDeleting(true)} /></List>
      <DeleteChatModal open={deleting} sessionTitle={chatName(chat, souls, t)} onClose={() => setDeleting(false)} onConfirm={async (deleteFiles) => { await deleteSession(chat.place, { deleteFiles }); }} />
    </>
  );
}

function Pair({ chat, souls }: { chat: Conversation; souls: readonly Soul[] }) {
  const t = useT();
  const selectSession = useStore((s) => s.selectSession);
  return (
    <>
      <div className="flex flex-col items-center pt-3 pb-5 text-center">
        <ChatFace chat={chat} souls={souls} size={84} />
        <h2 className="mt-3 text-xl font-semibold">{chatName(chat, souls, t)}</h2>
        <p className="mt-1 text-sm text-pretty text-mutedfg">{t.pairAbout}</p>
      </div>
      <List title={t.assistants}>
        {chat.members.map((id) => souls.find((x) => x.id === id)).map((soul) => soul ? <Cell key={soul.id} icon={<BotAvatar soul={soul} size={34} />} title={soul.name} hint={soul.bio} onClick={() => void selectSession(`web:${soul.id}`)} /> : null)}
      </List>
    </>
  );
}
