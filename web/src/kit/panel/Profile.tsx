import { Brain, CalendarClock, Clock, Cpu, Gauge, MessageCircleQuestion, MessagesSquare, Pencil, Plus, ShieldCheck, Signpost, Sparkles, Star, Trash2, UserPlus, X } from "lucide-react";
import { useState } from "react";
import type { Conversation, Soul } from "../../api/types";
import { chatName } from "../../lib/chats";
import { effortLabel, effortOf, modelInUse } from "../../lib/models";
import { tint } from "../../lib/look";
import { limitChoices, shareOfAll, spent, money, usedShare } from "../../lib/money";
import { cn } from "../../lib/utils";
import { useStore } from "../../store";
import { APPROVAL_PRESETS, OFFERED_PRESETS, detectPreset, presetText } from "../approvalMode";
import { BotAvatar } from "../BotAvatar";
import { ChatFace } from "../ChatRow";
import { DeleteChatModal } from "../DeleteChatModal";
import { ProviderLogo, formatModelName, formatProviderName } from "../ProviderBrand";
import { AssistantPlugins } from "../settings/Assistants";
import { Button, IconButton } from "../ui/button";
import { Popover } from "../ui/popover";
import { Cell, Choice, List } from "../ui/list";
import { MenuItem } from "../ui/row";
import { Switch } from "../ui/switch";
import { useConfig } from "../useConfig";
import { useT } from "../useT";

export function Profile({ chat }: { chat: Conversation }) {
  const souls = useStore((s) => s.souls);
  const soul = souls.find((x) => x.id === chat.main);
  if (chat.kind === "channel") return <Channel chat={chat} souls={souls} />;
  if (chat.kind === "pair") return <Pair chat={chat} souls={souls} />;
  return soul ? <Assistant key={soul.id} soul={soul} /> : null;
}

/** Puts words into the message field, for the person to finish. */
function useStartWriting() {
  const setDraft = useStore((s) => s.setDraft);
  return (text: string) => { setDraft(text); document.getElementById("message")?.focus(); };
}

function Assistant({ soul }: { soul: Soul }) {
  const t = useT();
  const write = useStartWriting();
  const setAssistantForm = useStore((s) => s.setAssistantForm);
  const openScheduled = useStore((s) => s.openScheduled);
  const setSettings = useStore((s) => s.setSettings);
  const schedules = useStore((s) => s.schedules.filter((x) => x.soul_id === soul.id && x.status !== "completed").length);
  const edit = () => setAssistantForm(soul.id);
  return (
    <div style={tint(soul)}>
      <div className="flex flex-col items-center pt-3 pb-5 text-center">
        <button type="button" aria-label={t.editBot} onClick={edit} className="rounded-[32%] transition-transform active:scale-95"><BotAvatar soul={soul} size={84} /></button>
        <h2 className="mt-3 text-xl font-semibold">{soul.name}</h2>
        {soul.bio ? <p className="text-sm text-mutedfg">{soul.bio}</p> : null}
        <Button variant="outline" size="sm" className="mt-3" onClick={() => write(t.askToSetUpDraft)}><MessageCircleQuestion aria-hidden="true" />{t.askToSetUp}</Button>
      </div>
      <List title={t.character}>
        <Cell title={<span className="line-clamp-3">{soul.instructions || t.setNoInstructions}</span>} onClick={edit} label={t.editBot}><Pencil className="size-4 shrink-0 text-mutedfg" aria-hidden="true" /></Cell>
      </List>
      <Work soul={soul} />
      <Usage soul={soul} />
      <AssistantPlugins soul={soul} />
      <List title={t.memoryStats}>
        <Cell icon={<Sparkles />} title={t.setRemembers.replace("{n}", (soul.memory_facts ?? 0).toLocaleString())} onClick={() => setSettings(true, "assistants")} />
        <Cell icon={<CalendarClock />} title={t.scheduled} value={String(schedules)} onClick={() => openScheduled({ place: `web:${soul.id}` })} />
      </List>
    </div>
  );
}

/** The choice that leads to the models an account has, where more can be switched on. */
const MORE_MODELS = "+";

/** How it works: its model, how long it thinks, and when it asks. */
function Work({ soul }: { soul: Soul }) {
  const t = useT();
  const models = useStore((s) => s.models);
  const providers = useStore((s) => s.providers);
  const updateSoul = useStore((s) => s.updateSoul);
  const toast = useStore((s) => s.toast);
  const alias = useStore((s) => modelInUse({ ...s, activeSoulId: soul.id }).alias);
  const managed = useStore((s) => s.deploymentMode) === "managed";
  const setSettings = useStore((s) => s.setSettings);
  const { config, save, setConfig } = useConfig(soul.id);
  const model = models.find((m) => m.alias === alias);
  const levels = model?.efforts ?? [];
  const effort = effortOf(model, soul.effort ?? (config.model as { reasoning_effort?: string } | undefined)?.reasoning_effort);
  const text = presetText(t);
  const approve = (id: (typeof OFFERED_PRESETS)[number]) => {
    const before = config;
    const valve = APPROVAL_PRESETS[id];
    setConfig((c) => ({ ...c, valve: { ...(c.valve as object | undefined), ...valve } }));
    void save({ valve }).catch((e: unknown) => { setConfig(() => before); toast("err", e instanceof Error ? e.message : t.errorGeneric); });
  };
  return (
    <List title={t.howItWorks}>
      <Choice
        testId="profile-model" icon={<Cpu />} title={t.model} value={alias}
        options={models.filter((m) => !m.retired || m.alias === alias).map((m) => ({ id: m.alias, label: m.display_name || formatModelName(m.alias), hint: m.provider ? formatProviderName(m.provider, providers.find((p) => p.id === m.provider)?.name) : undefined, icon: <ProviderLogo id={m.alias} size={16} /> }))
          .concat(managed ? [] : [{ id: MORE_MODELS, label: t.moreModels, hint: t.moreModelsHint, icon: <Plus /> }])}
        onPick={(model) => (model === MORE_MODELS ? setSettings(true, "models", models.find((m) => m.alias === alias)?.provider ?? undefined) : void updateSoul(soul.id, { model }))}
      />
      {levels.length > 0 ? <Choice testId="profile-effort" icon={<Brain />} title={t.thinking} value={effort ?? t.auto} options={levels.map((id) => ({ id, label: effortLabel(id, t) }))} onPick={(next) => void updateSoul(soul.id, { effort: next })} /> : null}
      <Choice testId="profile-approval" icon={<ShieldCheck />} title={t.approvals} value={OFFERED_PRESETS.find((id) => id === detectPreset(config)) ?? "request"} options={OFFERED_PRESETS.map((id) => ({ id, label: text[id].label, hint: text[id].hint }))} onPick={approve} />
      <Cell icon={<MessagesSquare />} title={t.peers} hint={t.peersHint}><Switch checked={soul.peers !== false} label={t.peers} onChange={() => void updateSoul(soul.id, { peers: soul.peers === false })} /></Cell>
    </List>
  );
}

/** What it costs: today against its limit, or without one its part of what all of them cost. An assistant that is alone and has no limit has nothing to compare with. */
function Usage({ soul }: { soul: Soul }) {
  const t = useT();
  const locale = useStore((s) => s.resolvedLocale);
  const souls = useStore((s) => s.souls);
  const updateSoul = useStore((s) => s.updateSoul);
  const { usage } = soul;
  if (!usage) return null;
  const share = usedShare(usage) ?? shareOfAll(usage, souls.map((x) => x.usage));
  const compared = Boolean(usage.limit) || souls.length > 1;
  const limits = [...new Set([...limitChoices(locale), ...(usage.limit ? [usage.limit] : [])])].sort((a, b) => a - b);
  return (
    <List title={t.usageTitle} testId="profile-usage">
      <div className="px-4 pt-3 pb-2 text-sm">
        <p className="flex items-baseline justify-between gap-2"><span>{t.today}</span><span className="tabular-nums">{compared ? <b className="font-semibold">{share}% </b> : null}<span className={cn(compared && "text-mutedfg")}>{spent(usage.today, usage.tokens_today, usage, locale)}</span></span></p>
        {compared ? <div role="meter" aria-label={usage.limit ? t.ofLimit : t.ofAll} aria-valuemin={0} aria-valuemax={100} aria-valuenow={share} className="mt-2 h-1.5 overflow-clip rounded-full bg-fg/10">
          <div className={cn("h-full origin-left rounded-full transition-transform duration-500", usage.limit && share >= 80 ? "bg-warn" : "bg-who")} style={{ transform: `scaleX(${share / 100})` }} />
        </div> : null}
        <p className="pt-1.5 text-xs text-mutedfg">{compared ? `${usage.limit ? t.ofLimit : t.ofAll} · ` : null}{t.thisMonth} {spent(usage.month, usage.tokens_month, usage, locale)}</p>
        {usage.unpriced ? <p className="pt-1 text-xs text-mutedfg">{t.noPrice}</p> : null}
      </div>
      <Choice icon={<Gauge />} title={t.dailyLimit} value={usage.limit === null ? "none" : String(usage.limit)} onPick={(id) => void updateSoul(soul.id, { daily_limit: id === "none" ? null : Number(id) })} options={[{ id: "none", label: t.noLimit }, ...limits.map((x) => ({ id: String(x), label: money(x, locale) }))]} />
    </List>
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
