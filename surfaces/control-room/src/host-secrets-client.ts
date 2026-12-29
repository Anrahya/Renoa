export type NetworkSecretAuthFormat =
  | { readonly kind: "bearer" }
  | { readonly kind: "header"; readonly header_name: string }
  | { readonly kind: "basic" }
  | { readonly kind: "query"; readonly query_param: string };

export interface NetworkSecretMeta {
  readonly id: string;
  readonly name: string;
  readonly allowed_hosts: readonly string[];
  readonly auth_format: NetworkSecretAuthFormat;
  readonly placeholder_env_var: string;
  readonly created_at_ms: number;
  readonly updated_at_ms: number;
}

export interface CreateNetworkSecretInput {
  readonly operation_id: string;
  readonly name: string;
  readonly secret_value: string;
  readonly allowed_hosts: readonly string[];
  readonly auth_format: NetworkSecretAuthFormat;
  readonly placeholder_env_var: string;
}

export interface DeleteNetworkSecretResult {
  readonly id: string;
  readonly deleted: boolean;
}

export interface NetworkSecretDraft {
  readonly name: string;
  readonly secret_value: string;
  readonly allowed_hosts: string | readonly string[];
  readonly auth_format: NetworkSecretAuthFormat;
  readonly placeholder_env_var: string;
}

export interface ParsedEnvLine {
  readonly placeholder_env_var: string;
  readonly secret_value: string;
  readonly name: string;
}

export const MAX_SECRET_NAME_CHARS = 120;
export const MAX_SECRET_BYTES = 16_384;
export const MAX_ALLOWED_HOSTS = 32;

export const RESERVED_ENV_VARS: readonly string[] = [
  "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TERM", "PWD", "OLDPWD", "TMPDIR",
  "LD_PRELOAD", "LD_LIBRARY_PATH", "LD_AUDIT", "DYLD_INSERT_LIBRARIES", "DYLD_LIBRARY_PATH",
  "BASH_ENV", "ENV", "IFS", "CDPATH", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
  "SSL_CERT_FILE", "SSL_CERT_DIR", "NODE_EXTRA_CA_CERTS", "REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE",
  "GIT_SSH_COMMAND", "RUSTFLAGS", "CARGO_HOME",
];

export const FORBIDDEN_HEADERS: readonly string[] = [
  "host", "content-length", "transfer-encoding", "connection", "proxy-authorization",
  "proxy-authenticate", "te", "trailer", "upgrade", "cookie",
];

type ObjectValue = Record<string, unknown>;
const object = (value: unknown): value is ObjectValue => typeof value === "object" && value !== null && !Array.isArray(value);
const text = (value: unknown): value is string => typeof value === "string";
const uuid = (value: unknown): value is string => typeof value === "string" && /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i.test(value);

function parseAuthFormat(value: unknown): NetworkSecretAuthFormat {
  if (!object(value) || typeof value.kind !== "string") throw new Error("The Host returned an incompatible secret auth format.");
  if (value.kind === "bearer") return { kind: "bearer" };
  if (value.kind === "basic") return { kind: "basic" };
  if (value.kind === "header" && text(value.header_name) && value.header_name !== "") return { kind: "header", header_name: value.header_name };
  if (value.kind === "query" && text(value.query_param) && value.query_param !== "") return { kind: "query", query_param: value.query_param };
  throw new Error("The Host returned an incompatible secret auth format.");
}

export function parseNetworkSecretMeta(value: unknown): NetworkSecretMeta {
  if (
    !object(value) || !uuid(value.id) || !text(value.name) ||
    !Array.isArray(value.allowed_hosts) || !value.allowed_hosts.every(text) ||
    !text(value.placeholder_env_var) || !Number.isSafeInteger(value.created_at_ms) ||
    !Number.isSafeInteger(value.updated_at_ms)
  ) throw new Error("The Host returned an incompatible network secret.");
  return {
    id: value.id,
    name: value.name,
    allowed_hosts: value.allowed_hosts as string[],
    auth_format: parseAuthFormat(value.auth_format),
    placeholder_env_var: value.placeholder_env_var,
    created_at_ms: value.created_at_ms as number,
    updated_at_ms: value.updated_at_ms as number,
  };
}

export function parseNetworkSecrets(value: unknown): NetworkSecretMeta[] {
  if (!object(value) || !Array.isArray(value.secrets)) throw new Error("The Host returned an incompatible network secret list.");
  return value.secrets.map(parseNetworkSecretMeta);
}

export function parseDeleteNetworkSecret(value: unknown): DeleteNetworkSecretResult {
  if (!object(value) || !uuid(value.id) || typeof value.deleted !== "boolean") {
    throw new Error("The Host returned an incompatible network secret deletion.");
  }
  return { id: value.id, deleted: value.deleted };
}

/** Parses one `.env` KEY=VALUE line without retaining or mangling the secret value. */
export function parseEnvLine(input: string): ParsedEnvLine {
  const lines = input.split(/\r?\n/).map((line) => line.trim()).filter((line) => line !== "" && !line.startsWith("#"));
  if (lines.length !== 1) throw new Error("Paste a single KEY=VALUE line.");
  let entry = lines[0]!;
  if (/^export\s+/.test(entry)) entry = entry.replace(/^export\s+/, "");
  const separator = entry.indexOf("=");
  if (separator <= 0) throw new Error("Paste a single KEY=VALUE line.");
  const key = entry.slice(0, separator).trim();
  if (key === "") throw new Error("Paste a single KEY=VALUE line.");
  let secret = entry.slice(separator + 1).trim();
  if (secret.startsWith('"') || secret.startsWith("'")) {
    const quote = secret.charAt(0);
    if (secret.length < 2 || !secret.endsWith(quote)) {
      throw new Error("Check the quotes around the secret value.");
    }
    secret = secret.slice(1, -1);
  }
  const placeholder = key.toUpperCase();
  return { placeholder_env_var: placeholder, secret_value: secret, name: envVarName(placeholder) };
}

function envVarName(key: string): string {
  const words = key.toLowerCase().split(/[_\-.\s]+/).filter(Boolean);
  return words.map((word) => word.charAt(0).toUpperCase() + word.slice(1)).join(" ");
}

function parseIPv4(input: string): string | null {
  const parts = input.split(".");
  if (parts.length !== 4) return null;
  const octets: number[] = [];
  for (const part of parts) {
    if (!/^(0|[1-9]\d{0,2})$/.test(part)) return null;
    const value = Number(part);
    if (value > 255) return null;
    octets.push(value);
  }
  return octets.join(".");
}

function parseIPv6(input: string): string | null {
  if (input === "" || input.includes("%")) return null;
  let address = input;
  const lastColon = address.lastIndexOf(":");
  if (lastColon !== -1 && address.slice(lastColon + 1).includes(".")) {
    const ipv4 = parseIPv4(address.slice(lastColon + 1));
    if (ipv4 === null) return null;
    const octets = ipv4.split(".").map(Number);
    const high = ((octets[0]! << 8) | octets[1]!).toString(16);
    const low = ((octets[2]! << 8) | octets[3]!).toString(16);
    address = `${address.slice(0, lastColon + 1)}${high}:${low}`;
  }
  if (address.includes(".")) return null;
  const compressed = address.indexOf("::");
  if (compressed !== address.lastIndexOf("::")) return null;
  const head = compressed === -1 ? address.split(":") : address.slice(0, compressed) === "" ? [] : address.slice(0, compressed).split(":");
  const tail = compressed === -1 ? [] : address.slice(compressed + 2) === "" ? [] : address.slice(compressed + 2).split(":");
  if (compressed === -1 ? head.length !== 8 : head.length + tail.length >= 8) return null;
  if (![...head, ...tail].every((group) => /^[\da-f]{1,4}$/i.test(group))) return null;
  const leading = head.map((group) => Number.parseInt(group, 16));
  const trailing = tail.map((group) => Number.parseInt(group, 16));
  const missing = 8 - leading.length - trailing.length;
  const groups = [...leading, ...Array.from({ length: missing }, () => 0), ...trailing];
  let bestStart = -1;
  let bestLength = 0;
  for (let index = 0; index < groups.length;) {
    if (groups[index] !== 0) { index++; continue; }
    let end = index;
    while (end < groups.length && groups[end] === 0) end++;
    if (end - index > bestLength) { bestStart = index; bestLength = end - index; }
    index = end;
  }
  if (bestLength < 2) return groups.map((group) => group.toString(16)).join(":");
  const left = groups.slice(0, bestStart).map((group) => group.toString(16)).join(":");
  const right = groups.slice(bestStart + bestLength).map((group) => group.toString(16)).join(":");
  return `${left}::${right}`;
}

function parseIpLiteral(value: string): string | null {
  if (value.includes(":")) return parseIPv6(value);
  if (/^[\d.]+$/.test(value)) return parseIPv4(value);
  return null;
}

function isDnsHostname(host: string): boolean {
  if (host === "" || host.length > 253 || host.startsWith(".") || host.endsWith(".") || host.includes("..")) return false;
  return host.split(".").every((label) =>
    label !== "" && label.length <= 63 && /^[a-z0-9-]+$/.test(label) && !label.startsWith("-") && !label.endsWith("-"));
}

export function normalizeHostRule(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === "") throw new Error("Allowed host entries must be non-empty.");
  if ([...trimmed].some((character) => { const code = character.charCodeAt(0); return code < 0x21 || code > 0x7e; })) {
    throw new Error("Allowed host contains whitespace, control, or non-ASCII characters.");
  }
  const lower = trimmed.toLowerCase();
  const ip = parseIpLiteral(lower);
  if (ip !== null) return ip;
  if (lower.startsWith("*.")) {
    const rest = lower.slice(2);
    if (rest.includes("*") || parseIpLiteral(rest) !== null || !isDnsHostname(rest) || rest.split(".").length < 2) {
      throw new Error("Wildcard allowed host must be `*.<domain>` with at least two domain labels and no IP wildcards.");
    }
    return `*.${rest}`;
  }
  if (lower.includes("*") || !isDnsHostname(lower)) {
    throw new Error("Allowed host must be an exact hostname, an exact IP literal, or a single-label wildcard `*.example.com`.");
  }
  return lower;
}

export function parseAllowedHosts(raw: string | readonly string[]): string[] {
  const entries = typeof raw === "string"
    ? (raw.trim() === "" ? [] : raw.split(",").map((entry) => entry.trim()))
    : raw.map((entry) => entry.trim());
  return entries.map(normalizeHostRule);
}

function isHeaderToken(name: string): boolean {
  return name !== "" && [...name].every((character) => {
    const byte = character.charCodeAt(0);
    return (byte >= 0x30 && byte <= 0x39) || (byte >= 0x41 && byte <= 0x5a) || (byte >= 0x61 && byte <= 0x7a) ||
      "!#$%&'*+-.^_`|~".includes(character);
  });
}

function isQueryParam(name: string): boolean {
  return name !== "" && [...name].every((character) => {
    const byte = character.charCodeAt(0);
    return byte >= 0x21 && byte <= 0x7e && !"&=#?".includes(character);
  });
}

function normalizeAuthFormat(format: NetworkSecretAuthFormat): NetworkSecretAuthFormat {
  if (format.kind === "header") {
    const lower = format.header_name.toLowerCase();
    if (!isHeaderToken(lower) || FORBIDDEN_HEADERS.includes(lower)) {
      throw new Error("Header name must be a valid HTTP header name and not a forbidden framing, proxy, or cookie header.");
    }
    return { kind: "header", header_name: lower };
  }
  if (format.kind === "query") {
    if (!isQueryParam(format.query_param)) {
      throw new Error("Query parameter must be non-empty ASCII without &, =, #, ?, whitespace, or control characters.");
    }
    return { kind: "query", query_param: format.query_param };
  }
  return format;
}

export function validateNetworkSecretDraft(draft: NetworkSecretDraft): {
  readonly name: string;
  readonly secret_value: string;
  readonly allowed_hosts: string[];
  readonly auth_format: NetworkSecretAuthFormat;
  readonly placeholder_env_var: string;
} {
  const name = draft.name.trim();
  if (name === "" || [...name].length > MAX_SECRET_NAME_CHARS || /\p{Cc}/u.test(name)) {
    throw new Error("Name must be trimmed, non-empty, at most 120 characters, and contain no control characters.");
  }
  if (draft.secret_value === "" || new TextEncoder().encode(draft.secret_value).length > MAX_SECRET_BYTES || /[\r\n\0]/.test(draft.secret_value)) {
    throw new Error("Secret value must be non-empty, at most 16384 bytes, and contain no CR, LF, or NUL characters.");
  }
  const allowed = parseAllowedHosts(draft.allowed_hosts);
  if (allowed.length < 1 || allowed.length > MAX_ALLOWED_HOSTS) {
    throw new Error("Allowed hosts must contain between 1 and 32 host rules; empty is refused.");
  }
  const authFormat = normalizeAuthFormat(draft.auth_format);
  const placeholder = draft.placeholder_env_var;
  if (!/^[A-Z_][A-Z0-9_]{0,127}$/.test(placeholder)) {
    throw new Error("Placeholder env var must match ^[A-Z_][A-Z0-9_]{0,127}$.");
  }
  if (placeholder.startsWith("RENOA_") || RESERVED_ENV_VARS.includes(placeholder)) {
    throw new Error("Placeholder env var is reserved for the Host, OS, or proxy configuration.");
  }
  return { name, secret_value: draft.secret_value, allowed_hosts: allowed, auth_format: authFormat, placeholder_env_var: placeholder };
}

export class HostSecretsError extends Error {
  readonly status: number;
  readonly code: string | null;
  constructor(message: string, status: number, code: string | null) {
    super(message);
    this.name = "HostSecretsError";
    this.status = status;
    this.code = code;
  }
}

function messageFrom(value: unknown, fallback: string): string {
  return object(value) && text(value.message) && value.message !== "" ? value.message : fallback;
}

function codeFrom(value: unknown): string | null {
  return object(value) && text(value.code) ? value.code : null;
}

async function request<T>(
  path: string,
  init: RequestInit,
  parse: (value: unknown) => T,
  transport: typeof fetch,
  signal?: AbortSignal,
  fallback?: string,
): Promise<T> {
  const controller = new AbortController();
  const timeout = setTimeout(() => controller.abort(), 20_000);
  const forwardAbort = () => controller.abort(signal?.reason);
  if (signal?.aborted) controller.abort(signal.reason);
  else signal?.addEventListener("abort", forwardAbort, { once: true });
  try {
    const response = await transport(path, {
      credentials: "same-origin", cache: "no-store", signal: controller.signal, ...init,
    });
    if (!response.ok) {
      const body: unknown = await response.json().catch(() => null);
      throw new HostSecretsError(
        messageFrom(body, fallback ?? `The Host could not complete this request (${response.status}).`),
        response.status,
        codeFrom(body),
      );
    }
    return parse(await response.json());
  } catch (error) {
    if (error instanceof Error && error.name === "AbortError" && !signal?.aborted) {
      throw new Error("The Host took too long to answer. Retry in a moment.");
    }
    throw error;
  } finally {
    clearTimeout(timeout);
    signal?.removeEventListener("abort", forwardAbort);
  }
}

export function fetchNetworkSecrets(transport: typeof fetch = fetch, signal?: AbortSignal): Promise<NetworkSecretMeta[]> {
  return request("/v1/host/secrets", {}, parseNetworkSecrets, transport, signal);
}

export function createNetworkSecret(
  input: CreateNetworkSecretInput,
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<NetworkSecretMeta> {
  if (!uuid(input.operation_id)) throw new Error("A Network Secret request needs a UUID operation_id.");
  return request("/v1/host/secrets", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      operation_id: input.operation_id,
      name: input.name,
      secret_value: input.secret_value,
      allowed_hosts: input.allowed_hosts,
      auth_format: input.auth_format,
      placeholder_env_var: input.placeholder_env_var,
    }),
  }, parseNetworkSecretMeta, transport, signal);
}

export async function deleteNetworkSecret(
  id: string,
  transport: typeof fetch = fetch,
  signal?: AbortSignal,
): Promise<DeleteNetworkSecretResult> {
  if (!uuid(id)) throw new Error("A Network Secret id is a UUID.");
  // The Host rejects any DELETE body, and an empty JSON body still carries Content-Type; send neither.
  const result = await request(`/v1/host/secrets/${encodeURIComponent(id)}`, { method: "DELETE" }, parseDeleteNetworkSecret, transport, signal);
  if (result.id.toLowerCase() !== id.toLowerCase()) {
    throw new Error("The Host returned a delete receipt for a different secret.");
  }
  return result;
}
