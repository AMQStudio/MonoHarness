import { Check, ChevronDown } from "lucide-react";
import { useEffect, useId, useRef, useState } from "react";
import { cn } from "@/lib/utils";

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
  if (fb && fb.toLowerCase() !== key) {
    const fbKey = fb.toLowerCase();
    if (fbKey in PROVIDER_NAMES) return PROVIDER_NAMES[fbKey];
    return fb;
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

export function inferBrandKey(id: string): string {
  const s = id.trim().toLowerCase();
  if (s.includes("openai") || /(^|\/)(gpt|o1|o3|o4|chatgpt)/.test(s)) return "openai";
  if (s.includes("anthropic") || /(^|\/)claude/.test(s)) return "anthropic";
  if (s.includes("google") || s.includes("gemini") || s.includes("gemma")) return "google";
  if (s.includes("openrouter")) return "openrouter";
  if (s.includes("groq")) return "groq";
  if (s.includes("mistral") || s.includes("mixtral")) return "mistral";
  if (s.includes("xai") || s.includes("x-ai") || s.includes("grok")) return "xai";
  if (s.includes("deepseek")) return "deepseek";
  if (s.includes("ollama")) return "ollama";
  if (s.includes("huggingface") || s.includes("hugging-face") || s === "hf") return "huggingface";
  if (s.includes("nvidia")) return "nvidia";
  if (s.includes("moonshot") || s.includes("kimi")) return "moonshot";
  if (s.includes("dashscope") || s.includes("qwen")) return "dashscope";
  if (s.includes("meta") || s.includes("llama")) return "meta";
  if (s.includes("together")) return "together";
  if (s.includes("fireworks")) return "fireworks";
  if (s.includes("cerebras")) return "cerebras";
  if (s.includes("vllm")) return "vllm";
  return s;
}

/** Crisp monochrome/brand-harmonious inline SVG marks (16-18px) with monogram fallback. */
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
  const cls = cn("shrink-0 text-fg2", className);

  switch (brand) {
    case "openai":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <circle cx="9" cy="9" r="6.5" stroke="currentColor" strokeWidth="1.5" />
          <path d="M9 2.5v13M3.4 5.7l11.2 6.6M14.6 5.7L3.4 12.3" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" />
        </svg>
      );
    case "anthropic":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M6.2 14.5L9.8 3.5h1.8l3.6 11h-1.8l-.8-2.6H8.8l-.8 2.6H6.2Zm3.1-4.2h2.8l-1.4-4.4-1.4 4.4Z" fill="currentColor" />
          <path d="M2.8 14.5L6.4 3.5h1.6L4.4 14.5H2.8Z" fill="currentColor" opacity="0.7" />
        </svg>
      );
    case "google":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M9 2.2c.8 3.4 3.4 6 6.8 6.8-3.4.8-6 3.4-6.8 6.8-.8-3.4-3.4-6-6.8-6.8 3.4-.8 6-3.4 6.8-6.8Z" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />
        </svg>
      );
    case "openrouter":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <circle cx="4" cy="9" r="1.8" fill="currentColor" />
          <circle cx="14" cy="4.5" r="1.8" fill="currentColor" />
          <circle cx="14" cy="13.5" r="1.8" fill="currentColor" />
          <path d="M5.8 9H9.5l2.7-3.8M9.5 9l2.7 3.8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "groq":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <rect x="3" y="3" width="12" height="12" rx="3.5" stroke="currentColor" strokeWidth="1.5" />
          <path d="M9 6.5v5M6.5 9h5" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
        </svg>
      );
    case "mistral":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M3 4.5h3v3H3v-3Zm9 0h3v3h-3v-3ZM3 8h12v2.5H3V8Zm0 3h3v3H3v-3Zm4.5 0h3v3h-3v-3Zm4.5 0h3v3h-3v-3Z" fill="currentColor" />
        </svg>
      );
    case "xai":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M3.5 14.5L14.5 3.5M6.2 3.5l8.3 11M3.5 3.5l4.2 5.7" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
        </svg>
      );
    case "deepseek":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M3.5 10.2c1.2-3 4.2-4.7 7.6-4.2 2.1.3 3.4 1.5 3.9 3-.9 2.7-3.6 4.5-6.9 4.2-2.2-.2-3.9-1.3-4.6-3Z" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" />
          <circle cx="11.2" cy="8.8" r="1" fill="currentColor" />
        </svg>
      );
    case "ollama":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <rect x="4" y="5" width="10" height="9.5" rx="4.5" stroke="currentColor" strokeWidth="1.5" />
          <path d="M6 5.5V3.5M12 5.5V3.5" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          <circle cx="7.2" cy="9.5" r="0.9" fill="currentColor" />
          <circle cx="10.8" cy="9.5" r="0.9" fill="currentColor" />
        </svg>
      );
    case "huggingface":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <circle cx="9" cy="9" r="6.5" stroke="currentColor" strokeWidth="1.5" />
          <circle cx="6.8" cy="8" r="0.9" fill="currentColor" />
          <circle cx="11.2" cy="8" r="0.9" fill="currentColor" />
          <path d="M6.4 11c.7 1 1.6 1.5 2.6 1.5s1.9-.5 2.6-1.5" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" />
        </svg>
      );
    case "nvidia":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M3 9.2c1.8-3 4.3-4.4 7-4.4 2.3 0 4.2 1.2 5 3.1-1.3 2.7-3.6 4.3-6.5 4.3-1.8 0-3.2-.8-4.1-2.1" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          <circle cx="9.8" cy="8.9" r="1.4" stroke="currentColor" strokeWidth="1.4" />
        </svg>
      );
    case "meta":
      return (
        <svg width={size} height={size} viewBox="0 0 18 18" fill="none" className={cls} aria-hidden="true">
          <path d="M3.2 11.8c0-2.5 1.4-5.3 3-5.3 1.4 0 2.3 2 2.8 3 .5-1 1.4-3 2.8-3 1.6 0 3 2.8 3 5.3 0 1.3-.7 2-1.7 2-1.3 0-2.2-1.4-4.1-4.3-1.9 2.9-2.8 4.3-4.1 4.3-1 0-1.7-.7-1.7-2Z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
        </svg>
      );
    default: {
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
  }
}

export interface SelectOption {
  value: string;
  label: string;
  sublabel?: string;
  logoId?: string;
  badge?: string;
}

function CustomBrandSelect({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder,
  compact,
  className,
}: {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  ariaLabel: string;
  placeholder?: string;
  compact?: boolean;
  className?: string;
}) {
  const [open, setOpen] = useState(false);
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

  return (
    <div ref={rootRef} className={cn("relative", className)}>
      <button
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listboxId}
        aria-label={ariaLabel}
        title={active?.sublabel ?? active?.label ?? placeholder}
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "flex w-full items-center gap-2 border border-border bg-surface text-left text-fg outline-none transition-colors hover:border-borderstrong focus-visible:border-ring",
          compact
            ? "h-6 rounded-full bg-surface2 px-2 text-[11px]"
            : "h-9 rounded-lg px-2.5 text-sm",
        )}
      >
        {active?.logoId ? <ProviderLogo id={active.logoId} name={active.label} size={compact ? 13 : 16} /> : null}
        <span className="min-w-0 flex-1 truncate">{active?.label ?? placeholder ?? ariaLabel}</span>
        <ChevronDown className={cn("shrink-0 text-mutedfg transition-transform duration-150", compact ? "size-3" : "size-4", open && "rotate-180")} aria-hidden="true" />
      </button>

      {open ? (
        <ul
          id={listboxId}
          role="listbox"
          aria-label={ariaLabel}
          className={cn(
            "thin-scroll absolute left-0 z-50 max-h-60 w-full min-w-[210px] overflow-y-auto rounded-xl border border-border bg-surface p-1 shadow-xl",
            compact ? "bottom-full mb-1" : "top-full mt-1",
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
                    "flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left transition-colors hover:bg-surface2",
                    selected && "bg-sidebar/70 font-medium",
                  )}
                >
                  {opt.logoId ? <ProviderLogo id={opt.logoId} name={opt.label} size={16} /> : null}
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-sm text-fg">{opt.label}</span>
                    {opt.sublabel && opt.sublabel !== opt.label ? (
                      <span className="block truncate font-mono text-[11px] text-mutedfg">{opt.sublabel}</span>
                    ) : null}
                  </span>
                  {opt.badge ? (
                    <span className="shrink-0 rounded-full border border-border bg-surface2 px-1.5 py-px text-[10px] text-mutedfg">{opt.badge}</span>
                  ) : null}
                  {selected ? <Check className="size-3.5 shrink-0 text-fg" aria-hidden="true" /> : null}
                </button>
              </li>
            );
          })}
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
  providers: { id: string; name: string; configured?: boolean }[];
  value: string;
  onChange: (id: string) => void;
  ariaLabel: string;
  configuredLabel?: string;
  className?: string;
}) {
  const options: SelectOption[] = providers.map((p) => ({
    value: p.id,
    label: formatProviderName(p.id, p.name),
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

export function ModelSelect({
  models,
  value,
  onChange,
  ariaLabel,
  emptyLabel,
  providerId,
  compact,
  className,
}: {
  models: { id: string; name?: string }[];
  value: string;
  onChange: (id: string) => void;
  ariaLabel: string;
  emptyLabel: string;
  providerId?: string;
  compact?: boolean;
  className?: string;
}) {
  const list = value && !models.some((m) => m.id === value) ? [{ id: value, name: value }, ...models] : models;
  const options: SelectOption[] = [
    { value: "", label: emptyLabel },
    ...list.map((m) => ({
      value: m.id,
      label: formatModelName(m.id, m.name),
      sublabel: m.id,
      logoId: m.id.includes("/") ? m.id : (inferBrandKey(m.id) !== m.id.toLowerCase() ? m.id : providerId ?? m.id),
    })),
  ];
  return (
    <CustomBrandSelect
      value={value}
      options={options}
      onChange={onChange}
      ariaLabel={ariaLabel}
      placeholder={emptyLabel}
      compact={compact}
      className={className}
    />
  );
}
