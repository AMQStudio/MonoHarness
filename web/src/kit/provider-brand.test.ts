import { describe, expect, it } from "vitest";
import { inferBrandKey } from "./ProviderBrand";

describe("inferBrandKey", () => {
  it.each([
    // Aliases that carry the vendor as leading tokens.
    ["z-ai-glm-5.3-free", "zai"],
    ["openai-gpt-4o", "openai"],
    ["meta-llama-3.3-70b", "meta"],
    ["google-gemini-2.5-pro", "gemini"],
    ["x-ai-grok-4", "xai"],
    ["mistralai-mixtral-8x7b", "mistral"],
    ["moonshotai-kimi-k2", "moonshot"],
    ["free-glm-5.3", "zai"],
    // Upstream ids and bare model names.
    ["z-ai/glm-5.3:free", "zai"],
    ["anthropic.claude-sonnet-4", "anthropic"],
    ["gpt4o", "openai"],
    ["o3-mini", "openai"],
    ["qwen3-coder", "dashscope"],
    ["llama3.1-8b", "meta"],
    ["command-r-plus", "cohere"],
    // Provider ids.
    ["z.ai", "zai"],
    ["zai", "zai"],
    ["lm-studio", "lmstudio"],
    ["llama-cpp", "llamacpp"],
    ["hugging-face", "huggingface"],
    ["aws-bedrock", "bedrock"],
    ["azure-openai", "azure"],
    ["mono", "mono"],
    ["mono-relay", "mono"],
    ["  Z-AI-GLM-5.3  ", "zai"],
  ])("maps %s to %s", (id, brand) => {
    expect(inferBrandKey(id)).toBe(brand);
  });

  it.each([
    "metadata-extractor",
    "relaxai-7b",
    "groqish-1",
    "commander-7b",
    "altogether-small",
    "hologoogleplex",
    "monolith-7b",
    "my-custom-provider",
  ])("keeps %s, which only contains or resembles a brand name", (id) => {
    expect(inferBrandKey(id)).toBe(id);
  });
});
