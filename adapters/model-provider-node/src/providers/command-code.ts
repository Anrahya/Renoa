/**
 * Command Code Provider API endpoint and pinned DeepSeek V4.1 Flash entry,
 * verified 2027-01-01 against https://api.commandcode.ai/provider/v1/models
 * and live /provider/v1/chat/completions probes.
 */
export const COMMAND_CODE_BASE_URL = "https://api.commandcode.ai/provider/v1";

export const COMMAND_CODE_MODELS = {
  "chat:deepseek/deepseek-v4.1-flash": {
    id: "deepseek/deepseek-v4.1-flash",
    name: "DeepSeek V4.1 Flash",
    api: "openai-completions",
    baseUrl: COMMAND_CODE_BASE_URL,
    provider: "command-code",
    reasoning: true,
    thinkingLevelMap: {
      minimal: null,
      low: "low",
      medium: null,
      high: "high",
      max: "max",
    },
    input: ["text", "image"],
    cost: {
      input: 0.15,
      output: 0.6,
      cacheRead: 0.003,
      cacheWrite: 0,
    },
    contextWindow: 1_000_000,
    maxTokens: 128_000,
    compat: {
      supportsStore: false,
      supportsStrictMode: true,
      maxTokensField: "max_tokens",
      requiresReasoningContentOnAssistantMessages: true,
      thinkingFormat: "deepseek",
    },
    type: "chat",
  },
} as const;
