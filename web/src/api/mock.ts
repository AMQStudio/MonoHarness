import type {
  Approval, Artifact, AttachmentInfo, ChatEvent, Delegation, MarketplaceEntry,
  PluginInfo, ProviderInfo, Session, Soul, StatusResponse, UiMessage,
} from "./types";

/** In-memory mock backend for VITE_MOCK_API=1 standalone preview/tests. */
let counter = 100;
const nextId = (p: string) => `${p}-${++counter}`;

export const mockSouls: Soul[] = [
  { id: "soul", name: "Mono", instructions: "You are Mono, the default soul.", is_default: true, model: "meta/muse-ember-1.1:free", effort: "medium" },
  { id: "sushi", name: "Sushi", instructions: "Thoughtful food companion.", is_default: false },
];

export const mockSessions: Session[] = [
  { place: "cli:terminal", soul_id: "soul", title: "Welcome" },
  { place: "web:sushi-1", soul_id: "sushi", title: "Dinner ideas" },
];

export const mockMessages: Record<string, UiMessage[]> = {
  "cli:terminal": [
    { id: "m1", role: "user", text: "Hello Mono" },
    { id: "m2", role: "assistant", text: "Hello. How can I help today?", reasoning: "Greet the operator warmly." },
  ],
  "web:sushi-1": [{ id: "m3", role: "assistant", text: "Shall we plan dinner?" }],
};

export const mockProviders: ProviderInfo[] = [
  "OpenRouter", "OpenAI", "Anthropic", "Google Gemini", "Groq", "Mistral", "Cohere",
  "Together AI", "Fireworks AI", "DeepSeek", "xAI", "Perplexity", "Azure OpenAI",
  "AWS Bedrock", "Vertex AI", "Ollama", "LM Studio", "Hugging Face", "Replicate",
  "SiliconFlow", "Novita AI", "Cloudflare Workers AI", "GitHub Models", "NVIDIA NIM",
  "Voyage AI", "Modal",
].map((name, i) => ({
  id: name.toLowerCase().replace(/[^a-z0-9]+/g, "-"),
  name,
  configured: i === 0,
  models: [{ id: "meta/muse-ember-1.1:free", name: "Muse Ember 1.1 (free)" }, { id: "default", name: "Default" }],
}));

export const mockPlugins: PluginInfo[] = [
  { id: "plugin-workspace", name: "Workspace", status: "running", enabled: true, version: "0.1.0", config_toml: "# workspace\ndefault_quota_bytes = 524288000\n" },
  { id: "plugin-whatsapp", name: "WhatsApp", status: "stopped", enabled: true, version: "0.1.0", config_toml: "# whatsapp\n" },
];

export const mockMarketplace: MarketplaceEntry[] = [
  { id: "mono-telegram", name: "Telegram", description: "Telegram bridge", repo: "AMQStudio/mono-telegram" },
  { id: "mono-web-search", name: "Web Search", description: "Search capability", repo: "AMQStudio/mono-web-search" },
  { id: "mono-mcp-bridge", name: "MCP Bridge", description: "MCP client bridge", repo: "AMQStudio/mono-mcp-bridge" },
];

export const mockApprovals: Approval[] = [
  {
    id: "ap-1",
    soul_id: "soul",
    soul_name: "Mono",
    action: "workspace.write",
    summary: "Write notes.md",
    human_prompt: "May I write the project summary to notes.md?",
    risk_tier: "R2",
    h_act: "H_act:workspace.write:notes.md",
    payload: { path: "notes.md", content: "# Project summary\n\nMonoHarness approvals are now human-first." },
    status: "pending",
    created_at: "2026-12-14T09:00:00Z",
  },
];

export const mockDelegations: Delegation[] = [
  { id: "d1", from_soul: "Mono", to_soul: "Sushi", status: "completed", result_summary: "Suggested three dinner ideas.", created_at: "2026-12-14T09:00:00Z" },
];

export const mockArtifacts: Artifact[] = [
  { id: "art-1", title: "Welcome page", kind: "html", content: "<!doctype html><html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello</h1><p>Artifact preview</p></body></html>", current_version: 1, versions: [{ version: 1, content: "<!doctype html><html><body><h1>v1</h1></body></html>" }, { version: 2, content: "<!doctype html><html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello</h1><p>Artifact preview</p></body></html>" }] },
];

export const mockConfig: Record<string, unknown> = {
  theme: "system", locale: "auto", model: "meta/muse-ember-1.1:free", effort: "medium",
  timezone: "Asia/Jakarta", hitl_r0: "allow", hitl_r1: "allow", hitl_r2: "ask", hitl_r3: "ask",
  quiet_hours: "", chain_brake_max_depth: 3, memory_events: 128, memory_facts: 42,
};

export function mockStatus(): StatusResponse {
  const needs = typeof localStorage !== "undefined" && localStorage.getItem("mono_mock_needs_setup") === "1";
  return { version: "0.1.0", csrf_token: "mock-csrf", default_soul_id: "soul", needs_setup: needs, gateway_online: true, pending_approvals: mockApprovals.filter((a) => a.status === "pending").length };
}

export function mockUpload(file: File): AttachmentInfo {
  return { handle: nextId("att"), filename: file.name, mime_type: file.type || "application/octet-stream", size_bytes: file.size, kind: file.type.startsWith("image/") ? "image" : "file" };
}

export async function* mockStreamChat(text: string, signal?: AbortSignal): AsyncGenerator<ChatEvent> {
  const tick = () => new Promise<void>((r) => setTimeout(r, 5));
  const wantsHtml = /html|artifact|page/i.test(text);
  const wantsTool = /tool|receipt|run/i.test(text);
  yield { type: "reasoning", text: "Thinking through the request step by step." };
  await tick(); if (signal?.aborted) return;
  if (wantsTool) {
    yield { type: "tool_call", tool_call: { id: nextId("tc"), name: "workspace.read", args: { path: "notes.md" } } };
    await tick(); if (signal?.aborted) return;
    yield { type: "tool_result", tool_call: { id: "tc-last", name: "workspace.read", args: { path: "notes.md" }, result: "Read 3 lines from notes.md", status: "ok" } };
  }
  const body = wantsHtml
    ? "Here is a small page you can open as an artifact:\n\n```html\n<!doctype html>\n<html><body style=\"font-family:sans-serif;padding:24px\"><h1>Hello from Mono</h1><p>Rendered safely in a sandbox.</p></body></html>\n```\n"
    : `You said: ${text}\n\nThis is a **mock** streaming reply from the standalone frontend preview.`;
  for (const chunk of body.match(/[\s\S]{1,24}/g) ?? []) {
    yield { type: "delta", text: chunk };
    await tick();
    if (signal?.aborted) return;
  }
  yield { type: "done" };
}
