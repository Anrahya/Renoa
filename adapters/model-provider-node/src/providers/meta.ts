/**
 * Meta's Model API endpoint, as Pi `packages/ai/src/providers/meta.ts` (v1.8.0)
 * configures it.
 */
export const META_BASE_URL = "https://api.meta.ai/v1";

/**
 * Muse Ember 1.1, which Pi 1.8.0 does not yet list in
 * `packages/ai/src/providers/data/meta.json`. Mirrors Pi's `muse-ember-1.0`
 * Responses entry shape (`earendil-works/pi` commit
 * `867444aa64f64a5dd69efe74a620530fa5fd37ea`, MIT license) with Meta's
 * published Muse Ember 1.1 limits and flat post-promotion pricing. Remove this
 * entry once the pinned Pi package lists `muse-ember-1.1`: `withEntry` lets
 * Pi's own entry take its place automatically.
 */
export const MUSE_EMBER_1_1 = {
  id: "muse-ember-1.1",
  name: "Muse Ember 1.1",
  api: "openai-responses",
  provider: "meta",
  baseUrl: META_BASE_URL,
  reasoning: true,
  input: ["text", "image"],
  cost: { input: 0.07, output: 0.35, cacheRead: 0.002, cacheWrite: 0 },
  contextWindow: 1_048_576,
  maxTokens: 524_288,
  thinkingLevelMap: {
    off: null,
    minimal: "minimal",
    low: "low",
    medium: "medium",
    high: "high",
    xhigh: "xhigh",
    max: "max",
  },
  type: "chat",
} as const;
