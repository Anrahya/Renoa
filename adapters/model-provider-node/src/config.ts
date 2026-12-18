import { isAbsolute } from "node:path";

import { isProviderId, PROVIDER_IDS, type ProviderId, type ReasoningLevel } from "./contract.js";

export interface BridgeConfig {
  readonly action: "catalog" | "describe" | "stream";
  readonly provider: ProviderId;
  readonly authStorePath: string;
  readonly modelId?: string;
  readonly modelSpec?: unknown;
  readonly reasoningLevel?: ReasoningLevel;
  readonly maxOutputTokens?: number;
  readonly allowLoopback: boolean;
  readonly sessionId?: string;
}

export interface RawBridgeFields {
  readonly action: string | undefined;
  readonly provider: string | undefined;
  readonly authStorePath: string | undefined;
  readonly modelId?: string | undefined;
  readonly modelSpec?: string | undefined;
  readonly reasoningLevel?: string | undefined;
  readonly maxOutputTokens?: string | number | undefined;
  readonly sessionId?: string | undefined;
}

export function loadBridgeConfig(environment: NodeJS.ProcessEnv): BridgeConfig {
  return parseBridgeConfig(
    {
      action: environment.RENOA_MODEL_ACTION,
      provider: environment.RENOA_MODEL_PROVIDER,
      authStorePath: environment.RENOA_MODEL_AUTH_STORE,
      modelId: environment.RENOA_MODEL,
      modelSpec: environment.RENOA_MODEL_SPEC,
      reasoningLevel: environment.RENOA_MODEL_REASONING,
      maxOutputTokens: environment.RENOA_MODEL_MAX_OUTPUT_TOKENS,
      sessionId: environment.RENOA_MODEL_SESSION_ID,
    },
    environment.RENOA_MODEL_ALLOW_LOOPBACK === "1",
  );
}

export function parseBridgeConfig(fields: RawBridgeFields, allowLoopback: boolean): BridgeConfig {
  const action = requiredAction(fields.action);
  const provider = requiredProvider(fields.provider);
  const base = {
    action,
    provider,
    authStorePath: absolute(fields.authStorePath, "RENOA_MODEL_AUTH_STORE"),
    allowLoopback,
  };
  if (action === "catalog") {
    return base;
  }
  const modelId = required(fields.modelId, "RENOA_MODEL");
  const modelSpec = optionalJson(fields.modelSpec, "RENOA_MODEL_SPEC");
  const reasoningLevel = optionalReasoning(fields.reasoningLevel);
  const sessionId = optionalSessionId(fields.sessionId);
  return {
    ...base,
    modelId,
    ...(modelSpec === undefined ? {} : { modelSpec }),
    ...(reasoningLevel === undefined ? {} : { reasoningLevel }),
    ...(action === "stream"
      ? {
          maxOutputTokens: positiveInteger(fields.maxOutputTokens, "RENOA_MODEL_MAX_OUTPUT_TOKENS"),
          ...(sessionId === undefined ? {} : { sessionId }),
        }
      : {}),
  };
}

function optionalSessionId(value: string | undefined): string | undefined {
  if (value !== undefined && !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value)) {
    throw new Error("RENOA_MODEL_SESSION_ID must be a canonical UUID");
  }
  return value;
}

export function loadAuthStorePath(environment: NodeJS.ProcessEnv): string {
  return absolute(environment.RENOA_MODEL_AUTH_STORE, "RENOA_MODEL_AUTH_STORE");
}

function requiredAction(value: string | undefined): BridgeConfig["action"] {
  if (value === "catalog" || value === "describe" || value === "stream") {
    return value;
  }
  throw new Error("RENOA_MODEL_ACTION must be catalog, describe, or stream");
}

function requiredProvider(value: string | undefined): ProviderId {
  if (isProviderId(value)) {
    return value;
  }
  throw new Error(`RENOA_MODEL_PROVIDER must be one of ${PROVIDER_IDS.join(", ")}`);
}

function optionalJson(value: string | undefined, name: string): unknown {
  if (value === undefined) {
    return undefined;
  }
  try {
    return JSON.parse(value) as unknown;
  } catch {
    throw new Error(`${name} must be valid JSON`);
  }
}

function optionalReasoning(value: string | undefined): ReasoningLevel | undefined {
  if (value === undefined) {
    return undefined;
  }
  if (["off", "minimal", "low", "medium", "high", "xhigh", "max"].includes(value)) {
    return value as ReasoningLevel;
  }
  throw new Error("RENOA_MODEL_REASONING is invalid");
}

function positiveInteger(value: string | number | undefined, name: string): number {
  const parsed = typeof value === "number" ? value : Number(value);
  if (!Number.isSafeInteger(parsed) || parsed <= 0) {
    throw new Error(`${name} must be a positive safe integer`);
  }
  return parsed;
}

function absolute(value: string | undefined, name: string): string {
  const resolved = required(value, name);
  if (!isAbsolute(resolved)) {
    throw new Error(`${name} must be absolute`);
  }
  return resolved;
}

function required(value: string | undefined, name: string): string {
  if (value === undefined || value === "") {
    throw new Error(`${name} is required`);
  }
  return value;
}
