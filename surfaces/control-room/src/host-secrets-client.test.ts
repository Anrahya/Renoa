import { describe, expect, it, vi } from "vitest";
import {
  createNetworkSecret, deleteNetworkSecret, fetchNetworkSecrets, parseAllowedHosts, parseDeleteNetworkSecret,
  parseEnvLine, parseNetworkSecretMeta, parseNetworkSecrets, validateNetworkSecretDraft,
  RESERVED_ENV_VARS, type CreateNetworkSecretInput, type NetworkSecretMeta,
} from "./host-secrets-client";

const ID = "00000000-0000-4000-8000-000000000100";
const OPERATION = "00000000-0000-4000-8000-000000000200";

function meta(overrides: Partial<NetworkSecretMeta> = {}): NetworkSecretMeta {
  return {
    id: ID, name: "Payments", allowed_hosts: ["api.example.com", "*.example.com"],
    auth_format: { kind: "header", header_name: "x-api-key" }, placeholder_env_var: "MY_API_KEY",
    created_at_ms: 10, updated_at_ms: 10, ...overrides,
  };
}

describe("network secrets client parsers", () => {
  it("parses strict metadata for every auth format and rejects malformed bodies", () => {
    const formats = [
      { kind: "bearer" }, { kind: "header", header_name: "x-api-key" }, { kind: "basic" }, { kind: "query", query_param: "api_key" },
    ] as const;
    for (const auth_format of formats) {
      expect(parseNetworkSecretMeta({ ...meta(), auth_format }).auth_format).toEqual(auth_format);
    }
    expect(parseNetworkSecrets({ secrets: [meta()] })).toEqual([meta()]);
    expect(parseDeleteNetworkSecret({ id: ID, deleted: true })).toEqual({ id: ID, deleted: true });
    expect(() => parseNetworkSecrets({ secrets: "nope" })).toThrow(/incompatible/);
    expect(() => parseNetworkSecretMeta({ ...meta(), id: "not-a-uuid" })).toThrow(/incompatible/);
    expect(() => parseNetworkSecretMeta({ ...meta(), auth_format: { kind: "header" } })).toThrow(/auth format/);
    expect(() => parseNetworkSecretMeta({ ...meta(), secret_value: "leaked" })).not.toThrow();
    expect(() => parseDeleteNetworkSecret({ id: ID, deleted: "yes" })).toThrow(/incompatible/);
  });

  it("reads the list and sends create and bodyless delete requests to the exact Host paths", async () => {
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValueOnce(Response.json({ secrets: [meta()] }))
      .mockResolvedValueOnce(Response.json(meta()))
      .mockResolvedValueOnce(Response.json({ id: ID, deleted: true }));
    expect(await fetchNetworkSecrets(transport)).toEqual([meta()]);
    const input: CreateNetworkSecretInput = {
      operation_id: OPERATION, name: "Payments", secret_value: "real-secret",
      allowed_hosts: ["api.example.com"], auth_format: { kind: "bearer" }, placeholder_env_var: "MY_API_KEY",
    };
    expect(await createNetworkSecret(input, transport)).toEqual(meta());
    expect(await deleteNetworkSecret(ID, transport)).toEqual({ id: ID, deleted: true });
    expect(transport.mock.calls.map((call) => call[0])).toEqual([
      "/v1/host/secrets", "/v1/host/secrets", `/v1/host/secrets/${ID}`,
    ]);
    const createInit = transport.mock.calls[1]?.[1];
    expect(createInit).toMatchObject({ method: "POST", headers: { "Content-Type": "application/json" } });
    expect(JSON.parse(String(createInit?.body))).toEqual(input);
    const deleteInit = transport.mock.calls[2]?.[1];
    expect(deleteInit).toMatchObject({ method: "DELETE" });
    expect(deleteInit?.body).toBeUndefined();
    expect(deleteInit?.headers).toBeUndefined();
    expect(String(deleteInit?.headers ?? "")).not.toContain("Content-Type");
  });

  it("refuses a delete receipt that names a different secret", async () => {
    const other = "00000000-0000-4000-8000-000000000999";
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValue(Response.json({ id: other, deleted: true }));
    await expect(deleteNetworkSecret(ID, transport)).rejects.toThrow(
      "The Host returned a delete receipt for a different secret.",
    );
  });

  it("surfaces the Host's refusal message and code", async () => {
    const transport = vi.fn<typeof fetch>()
      .mockResolvedValue(Response.json({ code: "placeholder_env_var_conflict", message: "That placeholder is taken." }, { status: 409 }));
    await expect(fetchNetworkSecrets(transport)).rejects.toMatchObject({
      name: "HostSecretsError", status: 409, code: "placeholder_env_var_conflict", message: "That placeholder is taken.",
    });
  });
});

describe("parseEnvLine and host validation", () => {
  it("parses a single env line without dropping extra entries", () => {
    expect(parseEnvLine("  # comment\n  export SERVICE_KEY=abc=123  \n")).toEqual({
      placeholder_env_var: "SERVICE_KEY", secret_value: "abc=123", name: "Service Key",
    });
    expect(parseEnvLine('KEY="quoted value"').secret_value).toBe("quoted value");
    expect(parseEnvLine("KEY='single quoted'").secret_value).toBe("single quoted");
    expect(parseEnvLine("KEY=keep-equals-inside").secret_value).toBe("keep-equals-inside");
    expect(() => parseEnvLine("A=1\nB=2")).toThrow("Paste a single KEY=VALUE line.");
    expect(() => parseEnvLine("# just a comment")).toThrow("Paste a single KEY=VALUE line.");
    expect(() => parseEnvLine("NOT AN ENTRY")).toThrow("Paste a single KEY=VALUE line.");
    for (const unbalanced of ['KEY="abc\'', 'KEY="abc', 'KEY="', "KEY='abc\"", "KEY='abc", "KEY='"]) {
      expect(() => parseEnvLine(unbalanced), unbalanced).toThrow("Check the quotes around the secret value.");
    }
  });

  it("normalizes valid host rules and fails closed on everything else", () => {
    expect(parseAllowedHosts(" Api.Example.COM , *.Example.com ")).toEqual(["api.example.com", "*.example.com"]);
    expect(parseAllowedHosts("127.0.0.1, ::1")).toEqual(["127.0.0.1", "::1"]);
    expect(parseAllowedHosts("2001:DB8::1")).toEqual(["2001:db8::1"]);
    expect(parseAllowedHosts("")).toEqual([]);
    for (const bad of [
      "https://api.example.com", "http://api.example.com", "api.example.com:443", "api.example.com/path",
      "*", "*.com", "*.127.0.0.1", "*.*.example.com", "api example.com", "api..example.com",
      "-api.example.com", "api.example.com.", "api.example.com\u0000", "éxample.com",
      "a.example.com, ,b.example.com", "a.example.com,",
    ]) {
      expect(() => parseAllowedHosts(bad), bad).toThrow();
    }
  });

  it("validates names, secrets, reserved env vars, forbidden headers, and the empty host list", () => {
    const valid = {
      name: "Payments", secret_value: "real-secret", allowed_hosts: "api.example.com, *.example.com",
      auth_format: { kind: "header", header_name: "X-Api-Key" } as const, placeholder_env_var: "MY_API_KEY",
    };
    expect(validateNetworkSecretDraft(valid)).toEqual({
      name: "Payments", secret_value: "real-secret", allowed_hosts: ["api.example.com", "*.example.com"],
      auth_format: { kind: "header", header_name: "x-api-key" }, placeholder_env_var: "MY_API_KEY",
    });
    expect(() => validateNetworkSecretDraft({ ...valid, allowed_hosts: "" })).toThrow(/between 1 and 32/);
    expect(() => validateNetworkSecretDraft({ ...valid, name: " " })).toThrow(/Name/);
    expect(() => validateNetworkSecretDraft({ ...valid, name: "a".repeat(121) })).toThrow(/Name/);
    expect(() => validateNetworkSecretDraft({ ...valid, secret_value: "" })).toThrow(/Secret value/);
    expect(() => validateNetworkSecretDraft({ ...valid, secret_value: "line\nbreak" })).toThrow(/Secret value/);
    expect(() => validateNetworkSecretDraft({ ...valid, secret_value: "a".repeat(16_385) })).toThrow(/Secret value/);
    expect(() => validateNetworkSecretDraft({ ...valid, secret_value: "€".repeat(5462) })).toThrow(/Secret value/);
    expect(validateNetworkSecretDraft({ ...valid, secret_value: "€".repeat(5461) }).secret_value)
      .toBe("€".repeat(5461));
    for (const placeholder of ["PATH", ...RESERVED_ENV_VARS.slice(0, 5), "RENOA_FOO", "lowercase", "1BAD"]) {
      expect(() => validateNetworkSecretDraft({ ...valid, placeholder_env_var: placeholder }), placeholder).toThrow(/Placeholder/);
    }
    for (const header of ["host", "Cookie", "transfer-encoding", "bad header"]) {
      expect(() => validateNetworkSecretDraft({ ...valid, auth_format: { kind: "header", header_name: header } }), header).toThrow(/Header/);
    }
    expect(() => validateNetworkSecretDraft({ ...valid, auth_format: { kind: "query", query_param: "bad=value" } })).toThrow(/Query/);
    expect(validateNetworkSecretDraft({ ...valid, auth_format: { kind: "query", query_param: "api_key" } }).auth_format)
      .toEqual({ kind: "query", query_param: "api_key" });
    expect(validateNetworkSecretDraft({ ...valid, auth_format: { kind: "bearer" } }).auth_format).toEqual({ kind: "bearer" });
    expect(validateNetworkSecretDraft({ ...valid, auth_format: { kind: "basic" } }).auth_format).toEqual({ kind: "basic" });
  });
});
