import { browserStorage, saveChange, type ChangeResult } from "./host-mutations";

/** Runs an automation now, retrying the same operation identity after an uncertain reply. */
export function runAutomationNow(
  hostId: string,
  automationId: string,
  transport: typeof fetch = fetch,
  storage?: Storage,
): Promise<ChangeResult> {
  return saveChange(
    hostId,
    `/v1/host/automations/${encodeURIComponent(automationId)}/run`,
    {},
    transport,
    storage ?? browserStorage(),
  );
}

/** Runs one automation and folds the receipt into a palette/banner-friendly result. */
export async function runHostAutomation(
  hostId: string,
  automationId: string,
  transport: typeof fetch = fetch,
  storage?: Storage,
): Promise<{ readonly kind: "started" | "failed"; readonly message: string }> {
  const result = await runAutomationNow(hostId, automationId, transport, storage);
  return result.kind === "saved"
    ? { kind: "started", message: "Started the automation." }
    : { kind: "failed", message: result.message };
}
