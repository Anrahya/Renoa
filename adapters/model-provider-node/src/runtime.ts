import type { ProviderId, ReasoningLevel } from "./contract.js";
import {
  SqliteCredentialStore,
  type Credential,
  type CredentialStoreOptions,
} from "./credentials.js";
import {
  findCatalogModel,
  loadPinnedCatalog,
  modelBindingId,
  resolveReasoningLevel,
  toWireCatalog,
  validateModelSpec,
  type CatalogEntry,
} from "./catalog.js";
import {
  loadOpenCodeCatalog,
  type OpenCodeCatalogOptions,
} from "./opencode-catalog.js";
import {
  loadOpenRouterCatalog,
  type OpenRouterCatalogOptions,
} from "./openrouter-catalog.js";
import { fromOauth, oauthCredential, xaiOAuth } from "./providers/xai.js";
import {
  normalizeContext,
  type Api,
  type Context,
  type Model,
  type SimpleStreamOptions,
} from "@earendil-works/pi-ai";
import { streamSimple as streamAnthropic } from "@earendil-works/pi-ai/api/anthropic-messages";
import { streamSimple as streamOpenAiChat } from "@earendil-works/pi-ai/api/openai-completions";
import { streamSimple as streamOpenAiResponses } from "@earendil-works/pi-ai/api/openai-responses";
import { streamSimple as streamVertex } from "@earendil-works/pi-ai/api/google-vertex";
import { vertexRouteEnv } from "./providers/google-vertex.js";
import { withOpenRouterRouting } from "./providers/openrouter.js";

const OAUTH_SKEW_MS = 5 * 60 * 1000;

export interface RuntimeOptions {
  readonly provider: ProviderId;
  readonly modelId: string;
  readonly authStorePath: string;
  readonly modelSpec?: unknown;
  readonly reasoningLevel?: ReasoningLevel;
  readonly allowLoopback?: boolean;
  readonly credentialStore?: CredentialStoreOptions;
}

export interface LoadedRuntime {
  readonly provider: ProviderId;
  readonly model: Model<Api>;
  readonly modelBindingId: string;
  readonly modelSpec: string;
  readonly reasoningLevel: ReasoningLevel;
  readonly credentials: SqliteCredentialStore;
  close(): void;
}

export interface CatalogLoadOptions {
  readonly credentialStore?: CredentialStoreOptions;
  readonly openCode?: OpenCodeCatalogOptions;
  readonly openRouter?: OpenRouterCatalogOptions;
}

export async function loadCatalog(
  provider: ProviderId,
  authStorePath: string,
  options: CatalogLoadOptions = {},
) {
  const credentials = new SqliteCredentialStore(authStorePath, options.credentialStore);
  try {
    // A provider with no stored credential offers nothing, so it cannot fail
    // discovery for the providers that have one.
    if (credentials.read(provider) === undefined) {
      return [];
    }
    requireCredential(credentials, provider);
  } finally {
    credentials.close();
  }
  const pinned = loadPinnedCatalog(provider);
  const catalog =
    provider === "opencode-go"
      ? await loadOpenCodeCatalog(authStorePath, pinned, options.openCode)
      : provider === "openrouter"
        ? await loadOpenRouterCatalog(authStorePath, pinned, options.openRouter)
        : pinned;
  return toWireCatalog(catalog);
}

export function loadRuntime(options: RuntimeOptions): LoadedRuntime {
  const credentials = new SqliteCredentialStore(options.authStorePath, options.credentialStore);
  try {
    requireCredential(credentials, options.provider);
    const bound = resolveModel(options);
    const reasoningLevel = resolveReasoningLevel(bound, options.reasoningLevel);
    return {
      provider: options.provider,
      model:
        options.provider === "openrouter" ? withOpenRouterRouting(bound, options.authStorePath) : bound,
      modelBindingId: modelBindingId(bound),
      modelSpec: JSON.stringify(bound),
      reasoningLevel,
      credentials,
      close: () => credentials.close(),
    };
  } catch (error) {
    credentials.close();
    throw error;
  }
}

export async function resolveApiKey(
  runtime: LoadedRuntime,
  signal: AbortSignal,
): Promise<string> {
  const credential = requireCredential(runtime.credentials, runtime.provider);
  if (credential.type === "api_key") {
    if (typeof credential.key !== "string" || credential.key.length === 0) {
      throw new Error(`${runtime.provider} credentials are not configured`);
    }
    return credential.key;
  }
  if (credential.expires > Date.now() + OAUTH_SKEW_MS) {
    return credential.access;
  }
  const refreshed = await refreshOauth(runtime, credential, signal);
  return refreshed.access;
}

export async function refreshOauth(
  runtime: LoadedRuntime,
  current: Extract<Credential, { type: "oauth" }>,
  signal: AbortSignal,
): Promise<Extract<Credential, { type: "oauth" }>> {
  if (runtime.provider !== "xai") {
    throw new Error(`${runtime.provider} does not support OAuth refresh`);
  }
  const next = await runtime.credentials.refreshOauth(runtime.provider, async (snapshot) => {
    const refreshed = await xaiOAuth.refresh(oauthCredential(snapshot), signal);
    return fromOauth(refreshed);
  });
  if (next === undefined || next.type !== "oauth") {
    throw new Error("xAI OAuth refresh did not produce a stored credential");
  }
  // If another process won the compare-and-store race, use whatever is stored.
  if (next.access === current.access && next.expires <= Date.now()) {
    throw new Error("xAI OAuth refresh did not replace the expired access token");
  }
  return next;
}

export function dispatchStream(
  model: Model<Api>,
  context: Context,
  options: SimpleStreamOptions,
) {
  const transcript = normalizeContext(context);
  switch (model.api) {
    case "openai-completions":
      return streamOpenAiChat(model as Model<"openai-completions">, transcript, options);
    case "openai-responses":
      return streamOpenAiResponses(model as Model<"openai-responses">, transcript, options);
    case "anthropic-messages":
      return streamAnthropic(model as Model<"anthropic-messages">, transcript, options);
    case "google-vertex":
      return streamVertex(model as Model<"google-vertex">, transcript, options);
    default:
      throw new Error(`${model.provider}/${model.id} uses the unsupported ${model.api} API`);
  }
}

function resolveModel(options: RuntimeOptions): Model<Api> {
  if (options.modelSpec !== undefined) {
    return validateModelSpec(options.modelSpec, options.provider, options.modelId, {
      ...(options.allowLoopback === true ? { allowLoopback: true } : {}),
    });
  }
  const found: CatalogEntry | undefined = findCatalogModel(options.provider, options.modelId);
  if (found === undefined) {
    const available = loadPinnedCatalog(options.provider)
      .map((entry) => entry.id)
      .join(", ");
    throw new Error(
      `unknown ${options.provider} model ${options.modelId}; available models: ${available}`,
    );
  }
  return found.model;
}

function requireCredential(
  store: SqliteCredentialStore,
  provider: ProviderId,
): Credential {
  const credential = store.read(provider);
  if (credential === undefined) {
    throw new Error(`${provider} credentials are not configured`);
  }
  if (provider === "anthropic" && credential.type !== "api_key") {
    throw new Error("Anthropic requires an API key");
  }
  if (provider === "anthropic" && credential.type === "api_key" && isAnthropicOAuthToken(credential.key ?? "")) {
    throw new Error(ANTHROPIC_OAUTH_REFUSAL);
  }
  if (provider === "xai" && credential.type !== "oauth") {
    throw new Error("xAI requires OAuth credentials");
  }
  if (provider === "opencode-go" && credential.type !== "api_key") {
    throw new Error("OpenCode Go requires an API key");
  }
  if (provider === "deepseek" && credential.type !== "api_key") {
    throw new Error("DeepSeek requires an API key");
  }
  if (provider === "openrouter" && credential.type !== "api_key") {
    throw new Error("OpenRouter requires an API key");
  }
  if (provider === "google-vertex") {
    if (credential.type !== "api_key") {
      throw new Error("Google Vertex AI requires an API key");
    }
    vertexRouteEnv(credential);
  }
  if (provider === "qwen-token-plan-individual" && credential.type !== "api_key") {
    throw new Error("Qwen Token Plan Individual requires an API key");
  }
  if (provider === "meta" && credential.type !== "api_key") {
    throw new Error("Meta requires an API key");
  }
  if (provider === "command-code" && credential.type !== "api_key") {
    throw new Error("Command Code requires an API key");
  }
  return credential;
}

/**
 * Pi treats any Anthropic key containing `sk-ant-oat` as a Claude subscription
 * token and sends it as Claude Code. Renoa sends only API keys as itself.
 */
export const ANTHROPIC_OAUTH_REFUSAL =
  "Anthropic needs an API key from the Claude Console, not a subscription token (sk-ant-oat)";

export function isAnthropicOAuthToken(key: string): boolean {
  return key.includes("sk-ant-oat");
}
