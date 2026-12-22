import { Check, ChevronDown } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { cn, focusRing } from "../lib/utils";
import { BrandSymbol } from "./Brand";

const PROVIDER_NAMES: Record<string, string> = {
  openai: "OpenAI",
  anthropic: "Anthropic",
  google: "Google Gemini",
  gemini: "Google Gemini",
  "google-gemini": "Google Gemini",
  google_gemini: "Google Gemini",
  openrouter: "OpenRouter",
  groq: "Groq",
  mistral: "Mistral AI",
  mistralai: "Mistral AI",
  "mistral-ai": "Mistral AI",
  xai: "xAI",
  "x-ai": "xAI",
  deepseek: "DeepSeek",
  together: "Together AI",
  togetherai: "Together AI",
  "together-ai": "Together AI",
  fireworks: "Fireworks AI",
  "fireworks-ai": "Fireworks AI",
  cerebras: "Cerebras",
  deepinfra: "DeepInfra",
  nvidia: "NVIDIA NIM",
  "nvidia-nim": "NVIDIA NIM",
  moonshot: "Moonshot AI",
  moonshotai: "Moonshot AI",
  kimi: "Moonshot AI",
  zai: "Z.ai",
  "z.ai": "Z.ai",
  zhipu: "Z.ai",
  minimax: "MiniMax",
  dashscope: "DashScope",
  qwen: "DashScope",
  alibaba: "DashScope",
  huggingface: "Hugging Face",
  "hugging-face": "Hugging Face",
  hf: "Hugging Face",
  sambanova: "SambaNova",
  novita: "Novita AI",
  "novita-ai": "Novita AI",
  ollama: "Ollama",
  vllm: "vLLM",
  bedrock: "Amazon Bedrock",
  "aws-bedrock": "Amazon Bedrock",
  azure: "Azure OpenAI",
  "azure-openai": "Azure OpenAI",
  cohere: "Cohere",
  perplexity: "Perplexity",
  lmstudio: "LM Studio",
  "lm-studio": "LM Studio",
  llamacpp: "llama.cpp",
  "llama-cpp": "llama.cpp",
};

function titleCase(raw: string): string {
  return raw
    .split(/[-_\s]+/)
    .filter(Boolean)
    .map((w) => w.charAt(0).toUpperCase() + w.slice(1))
    .join(" ");
}

export function formatProviderName(id: string, fallbackName?: string): string {
  const key = id.trim().toLowerCase();
  if (key in PROVIDER_NAMES) return PROVIDER_NAMES[key];
  const fb = fallbackName?.trim();
  if (key.includes("monosaas") || key === "mono-relay") {
    if (fb && !/monosaas|\(custom\)/i.test(fb)) return fb;
    return "Mono";
  }
  if (fb && fb.toLowerCase() !== key) {
    const fbKey = fb.toLowerCase();
    if (fbKey in PROVIDER_NAMES) return PROVIDER_NAMES[fbKey];
    const trimmedFb = fb.trim();
    const customSuffix = "(custom)";
    const stripped = trimmedFb.toLowerCase().endsWith(customSuffix)
      ? trimmedFb.slice(0, trimmedFb.length - customSuffix.length).trim()
      : trimmedFb;
    return stripped || fb;
  }
  return titleCase(id) || id;
}

const TOKEN_MAP: Record<string, string> = {
  gpt: "GPT",
  o1: "o1",
  o3: "o3",
  o4: "o4",
  claude: "Claude",
  gemini: "Gemini",
  gemma: "Gemma",
  grok: "Grok",
  deepseek: "DeepSeek",
  mistral: "Mistral",
  mixtral: "Mixtral",
  llama: "Llama",
  qwen: "Qwen",
  kimi: "Kimi",
  minimax: "MiniMax",
  glm: "GLM",
  nim: "NIM",
  ai: "AI",
  r1: "R1",
  v3: "V3",
  xl: "XL",
  pro: "Pro",
  mini: "Mini",
  nano: "Nano",
  flash: "Flash",
  ultra: "Ultra",
  sonnet: "Sonnet",
  haiku: "Haiku",
  opus: "Opus",
  turbo: "Turbo",
  preview: "Preview",
  instruct: "Instruct",
  coder: "Coder",
  free: "Free",
};

export function formatModelName(id: string, fallbackName?: string): string {
  const raw = id.trim();
  const fb = fallbackName?.trim();
  if (fb && fb.toLowerCase() !== raw.toLowerCase() && !fb.includes("/") && /[A-Z]/.test(fb)) {
    return fb;
  }
  const withoutVendor = raw.includes("/") ? raw.slice(raw.indexOf("/") + 1) : raw;
  const [base, tag] = withoutVendor.split(":");
  const parts = base.split(/[-_]+/).filter(Boolean);
  const out: string[] = [];
  for (let i = 0; i < parts.length; i++) {
    const part = parts[i];
    const lower = part.toLowerCase();
    if (lower === "gpt" && i + 1 < parts.length) {
      out.push(`GPT-${parts[i + 1]}`);
      i++;
      continue;
    }
    if (lower in TOKEN_MAP) out.push(TOKEN_MAP[lower]);
    else if (/^\d+[bm]$/i.test(part)) out.push(part.toUpperCase());
    else if (/^gpt\d/i.test(part)) out.push(`GPT-${part.slice(3)}`);
    else if (/^\d/.test(part)) out.push(part);
    else out.push(part.charAt(0).toUpperCase() + part.slice(1));
  }
  const formatted = out.join(" ");
  if (tag) {
    const tagLabel = TOKEN_MAP[tag.toLowerCase()] ?? titleCase(tag);
    return `${formatted} (${tagLabel})`;
  }
  return formatted || raw;
}

/**
 * Brand key, then the token sequences that name it (`z-ai` also covers `z.ai` and `z_ai`).
 * The first match wins, so a host such as `azure` or `groq` comes before the models it serves.
 */
const BRAND_NAMES: readonly (readonly [brand: string, ...names: string[]])[] = [
  ["mono", "monosaas"],
  ["azure", "azure"],
  ["bedrock", "bedrock"],
  ["openai", "openai", "gpt", "chatgpt", "o1", "o3", "o4"],
  ["anthropic", "anthropic", "claude"],
  ["gemini", "google", "gemini", "gemma", "codegemma"],
  ["openrouter", "openrouter"],
  ["groq", "groq"],
  ["mistral", "mistral", "mistralai", "mixtral"],
  ["xai", "xai", "x-ai", "grok"],
  ["deepseek", "deepseek"],
  ["together", "together", "togetherai"],
  ["fireworks", "fireworks"],
  ["cerebras", "cerebras"],
  ["deepinfra", "deepinfra"],
  ["nvidia", "nvidia"],
  ["moonshot", "moonshot", "moonshotai", "kimi"],
  ["zai", "zai", "z-ai", "zhipu", "zhipuai", "glm"],
  ["minimax", "minimax", "minimaxai"],
  ["dashscope", "dashscope", "qwen", "codeqwen", "alibaba"],
  ["huggingface", "huggingface", "hugging-face", "hf"],
  ["sambanova", "sambanova"],
  ["novita", "novita"],
  ["ollama", "ollama"],
  ["vllm", "vllm"],
  ["cohere", "cohere", "command"],
  ["perplexity", "perplexity", "sonar"],
  ["lmstudio", "lmstudio", "lm-studio"],
  ["llamacpp", "llamacpp", "llama-cpp"],
  ["meta", "meta", "llama"],
];

/** `llama3` -> `llama`: the part of a token before its version digits. */
function withoutVersion(token: string): string {
  const digit = token.search(/\d/);
  return digit < 0 ? token : token.slice(0, digit);
}

/** Brand of a provider id, upstream model id or model alias, matched on whole tokens. */
export function inferBrandKey(id: string): string {
  const key = id.trim().toLowerCase();
  if (key === "mono" || key === "mono-relay") return "mono";
  const tokens = key.split(/[-_/.:\s]/);
  const exact = `-${tokens.join("-")}-`;
  const unversioned = `-${tokens.map(withoutVersion).join("-")}-`;
  const match = BRAND_NAMES.find(([, ...names]) =>
    names.some((name) => exact.includes(`-${name}-`) || unversioned.includes(`-${name}-`)));
  return match ? match[0] : key;
}

const MONOCHROME_SVG_IDS = new Set([
  "openai",
  "anthropic",
  "openrouter",
  "groq",
  "xai",
  "cerebras",
  "moonshot",
  "ollama",
  "lmstudio",
]);

const PROVIDER_SVG_IDS = new Set([
  ...MONOCHROME_SVG_IDS,
  "gemini",
  "mistral",
  "deepseek",
  "together",
  "fireworks",
  "deepinfra",
  "nvidia",
  "zai",
  "minimax",
  "dashscope",
  "huggingface",
  "sambanova",
  "novita",
  "vllm",
  "cohere",
  "perplexity",
  "bedrock",
  "azure",
  "meta",
]);

/** Official provider SVG marks (`/providers/<id>.svg`) with monogram fallback. */
export function ProviderLogo({
  id,
  name,
  size = 16,
  className,
}: {
  id: string;
  name?: string;
  size?: number;
  className?: string;
}) {
  const brand = inferBrandKey(id);
  const label = formatProviderName(id, name);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
  }, [brand]);

  if (brand === "mono") {
    return <BrandSymbol size={size} className={cn("shrink-0", className)} />;
  }

  if (PROVIDER_SVG_IDS.has(brand) && !failed) {
    const isMono = MONOCHROME_SVG_IDS.has(brand);
    return (
      <img
        key={brand}
        src={`/providers/${brand}.svg`}
        alt=""
        width={size}
        height={size}
        aria-hidden="true"
        onError={() => setFailed(true)}
        style={{ width: size, height: size }}
        className={cn(
          "shrink-0 object-contain",
          isMono && "opacity-85 dark:invert dark:opacity-90",
          className,
        )}
      />
    );
  }

  const initial = label.slice(0, 1).toUpperCase() || "A";
  return (
    <span
      style={{ width: size, height: size }}
      className={cn(
        "inline-flex shrink-0 items-center justify-center rounded-[4px] border border-borderstrong bg-surface2 text-[10px] font-semibold leading-none text-fg2",
        className,
      )}
      aria-hidden="true"
    >
      {initial}
    </span>
  );
}

interface SelectOption {
  value: string;
  label: string;
  sublabel?: string;
  logoId?: string;
  rightLogoId?: string;
  rightLogoName?: string;
  badge?: string;
}

function CustomBrandSelect({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder,
  emptyHint,
  compact,
  className,
  open: controlledOpen,
  onOpenChange,
}: {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  ariaLabel: string;
  placeholder?: string;
  emptyHint?: string;
  compact?: boolean;
  className?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const [internalOpen, setInternalOpen] = useState(false);
  const open = controlledOpen ?? internalOpen;
  const setOpen = (next: boolean) => { setInternalOpen(next); onOpenChange?.(next); };
  const rootRef = useRef<HTMLDivElement | null>(null);
  const listboxId = useId();
  const active = options.find((o) => o.value === value);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const triggerLogoId = active?.rightLogoId ?? active?.logoId;
  const triggerText = active?.label ?? placeholder ?? ariaLabel;

  return (
    <div ref={rootRef} className={cn("relative", className)}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listboxId}
        aria-label={triggerText === ariaLabel ? ariaLabel : `${ariaLabel}: ${triggerText}`}
        title={active?.sublabel ?? active?.label ?? placeholder}
        onClick={() => setOpen(!open)}
        className={cn(
          "flex w-full items-center gap-2 text-left transition-colors",
          focusRing,
          compact
            ? "h-7 max-w-[220px] rounded-md px-1.5 text-[12px] text-fg2 hover:bg-surface2 hover:text-fg"
            : "h-9 rounded-lg border border-border bg-surface px-2.5 text-sm text-fg hover:border-borderstrong focus-visible:border-ring",
        )}
      >
        {triggerLogoId && !compact ? <ProviderLogo id={triggerLogoId} name={active?.rightLogoName ?? active?.label} size={16} /> : null}
        <span className="min-w-0 truncate">{triggerText}</span>
        {compact ? null : (
          <ChevronDown className={cn("ml-auto size-4 shrink-0 text-mutedfg transition-transform duration-150", open && "rotate-180")} aria-hidden="true" />
        )}
      </button>

      {open ? (
        <ul
          id={listboxId}
          role="listbox"
          aria-label={ariaLabel}
          className={cn(
            "mono-pop-in thin-scroll absolute z-50 max-h-72 overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl",
            compact ? "bottom-full right-0 mb-1 w-max min-w-[260px] max-w-[min(340px,calc(100vw-2rem))]" : "top-full left-0 mt-1 w-full min-w-[240px]",
          )}
        >
          {options.map((opt) => {
            const selected = opt.value === value;
            return (
              <li key={opt.value} role="option" aria-selected={selected}>
                <button
                  type="button"
                  title={opt.sublabel ?? opt.label}
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                  }}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-surface2",
                    selected && "bg-sidebar/70 font-medium",
                  )}
                >
                  {opt.logoId ? <ProviderLogo id={opt.logoId} name={opt.label} size={15} /> : null}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[13px] leading-snug text-fg">{opt.label}</span>
                    {opt.sublabel && opt.sublabel !== opt.label ? (
                      <span className="block truncate font-mono text-[10px] leading-tight text-mutedfg">{opt.sublabel}</span>
                    ) : null}
                  </span>
                  {opt.badge ? (
                    <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">{opt.badge}</span>
                  ) : null}
                  {selected ? <Check className="size-3.5 shrink-0 text-fg" aria-hidden="true" /> : null}
                  {opt.rightLogoId ? (
                    <ProviderLogo
                      id={opt.rightLogoId}
                      name={opt.rightLogoName ?? opt.label}
                      size={15}
                      className="ml-0.5 shrink-0"
                    />
                  ) : null}
                </button>
              </li>
            );
          })}
          {emptyHint && options.length <= 1 ? (
            <li role="presentation" className="px-2.5 py-2 text-[11px] text-mutedfg">
              {emptyHint}
            </li>
          ) : null}
        </ul>
      ) : null}
    </div>
  );
}

export function ProviderSelect({
  providers,
  value,
  onChange,
  ariaLabel,
  configuredLabel,
  className,
}: {
  providers: { id: string; name: string; display_name?: string; configured?: boolean }[];
  value: string;
  onChange: (id: string) => void;
  ariaLabel: string;
  configuredLabel?: string;
  className?: string;
}) {
  const options: SelectOption[] = providers.map((p) => ({
    value: p.id,
    label: formatProviderName(p.id, p.display_name ?? p.name),
    sublabel: p.id,
    logoId: p.id,
    badge: p.configured && configuredLabel ? configuredLabel : undefined,
  }));
  return (
    <CustomBrandSelect
      value={value}
      options={options}
      onChange={onChange}
      ariaLabel={ariaLabel}
      className={className}
    />
  );
}

/**
 * Model alias picker. `models` are registry aliases (`id` = alias, `name` = display name); the
 * empty value means "inherit", labelled with the inherited alias when known.
 */
export function ModelSelect({
  models,
  value,
  onChange,
  ariaLabel,
  emptyLabel,
  emptyHint,
  inheritedModel,
  compact,
  className,
  open,
  onOpenChange,
}: {
  models: { id: string; name?: string }[];
  value: string;
  onChange: (id: string) => void;
  ariaLabel: string;
  emptyLabel: string;
  emptyHint?: string;
  inheritedModel?: string;
  compact?: boolean;
  className?: string;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const option = (id: string, name?: string): SelectOption => ({
    value: id,
    label: name || formatModelName(id),
    sublabel: id,
    rightLogoId: id,
  });
  const list: { id: string; name?: string }[] = value && !models.some((m) => m.id === value) ? [{ id: value }, ...models] : models;
  const aliasOptions = list.map((m) => option(m.id, m.name));
  const inherited = inheritedModel ? models.find((m) => m.id === inheritedModel) : undefined;
  // The inherited alias is listed already: select it instead of a separate "inherit" row.
  const options = inherited
    ? aliasOptions
    : [inheritedModel ? { ...option(inheritedModel), value: "" } : { value: "", label: emptyLabel }, ...aliasOptions];
  const effectiveValue = !value && inherited ? inherited.id : value;
  return (
    <CustomBrandSelect
      value={effectiveValue}
      options={options}
      onChange={onChange}
      ariaLabel={ariaLabel}
      placeholder={emptyLabel}
      emptyHint={emptyHint}
      compact={compact}
      className={className}
      open={open}
      onOpenChange={onOpenChange}
    />
  );
}
