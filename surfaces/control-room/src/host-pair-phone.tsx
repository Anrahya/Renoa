import { useCallback, useEffect, useRef, useState } from "react";
import { ArrowClockwise, Check, Copy, QrCode, WarningCircle } from "@phosphor-icons/react";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "@/components/ui/sheet";

export interface QrMatrix {
  readonly size: number;
  readonly rows: readonly string[];
}

export interface DevicePairingResponse {
  readonly uri: string;
  readonly expiresAtMs: number;
  readonly qr: QrMatrix;
}

export function qrModulesToPath(qr: QrMatrix, quietZone = 4): string {
  const parts: string[] = [];
  for (let y = 0; y < qr.rows.length; y++) {
    const row = qr.rows[y] ?? "";
    for (let x = 0; x < row.length; x++) {
      if (row[x] === "1") {
        parts.push(`M${x + quietZone} ${y + quietZone}h1v1h-1z`);
      }
    }
  }
  return parts.join("");
}

function formatRemaining(ms: number): string {
  const totalSeconds = Math.max(0, Math.ceil(ms / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds.toString().padStart(2, "0")}`;
}

export function PairPhoneSheet({ open, onOpenChange }: { readonly open: boolean; readonly onOpenChange: (open: boolean) => void }) {
  const [pairing, setPairing] = useState<DevicePairingResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const activeRequest = useRef<{ id: number; controller: AbortController } | null>(null);
  const nextRequestId = useRef(0);

  const cancelActive = useCallback(() => {
    activeRequest.current?.controller.abort();
    activeRequest.current = null;
  }, []);

  const generate = useCallback(async () => {
    cancelActive();
    const requestId = ++nextRequestId.current;
    const controller = new AbortController();
    activeRequest.current = { id: requestId, controller };
    setBusy(true);
    setError(null);
    setCopied(false);
    try {
      const response = await fetch("/v1/identity/device-pairings", {
        method: "POST",
        credentials: "same-origin",
        cache: "no-store",
        signal: controller.signal,
      });
      const body = await response.json().catch(() => null);
      if (activeRequest.current?.id !== requestId) return;
      if (!response.ok) {
        const message = typeof body?.message === "string" ? body.message : `Could not create a pairing QR code (${response.status}).`;
        throw new Error(message);
      }
      if (
        typeof body?.uri !== "string" ||
        typeof body?.expiresAtMs !== "number" ||
        typeof body?.qr?.size !== "number" ||
        !Array.isArray(body?.qr?.rows)
      ) {
        throw new Error("Coordinator returned an invalid pairing response.");
      }
      setPairing(body as DevicePairingResponse);
      setNowMs(Date.now());
    } catch (caught) {
      if (controller.signal.aborted || activeRequest.current?.id !== requestId) return;
      setPairing(null);
      setError(caught instanceof Error ? caught.message : "Could not create a pairing QR code.");
    } finally {
      if (activeRequest.current?.id === requestId) {
        activeRequest.current = null;
        setBusy(false);
      }
    }
  }, [cancelActive]);

  useEffect(() => {
    if (open) {
      void generate();
      return () => {
        cancelActive();
      };
    }
    // Abort any in-flight mint and drop the single-use pairing URI from memory on close.
    cancelActive();
    setBusy(false);
    setPairing(null);
    setError(null);
    setCopied(false);
    return undefined;
  }, [open, generate, cancelActive]);

  useEffect(() => {
    if (!open || pairing === null) return;
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [open, pairing]);

  const remainingMs = pairing === null ? 0 : pairing.expiresAtMs - nowMs;
  const expired = pairing !== null && remainingMs <= 0;
  const quietZone = 4;
  const viewSize = pairing === null ? 0 : pairing.qr.size + quietZone * 2;

  async function copyLink() {
    if (pairing === null) return;
    try {
      await navigator.clipboard.writeText(pairing.uri);
      setCopied(true);
    } catch {
      setError("Could not copy the pairing link to your clipboard.");
    }
  }

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side="right" className="w-full sm:max-w-md">
        <SheetHeader>
          <SheetTitle className="flex items-center gap-2"><QrCode size={18} />Pair a phone</SheetTitle>
          <SheetDescription>Scan with the Renoa app or your phone&apos;s camera. Each code works once for 5 minutes.</SheetDescription>
        </SheetHeader>
        <div className="flex flex-col items-center gap-4 px-4 pb-6">
          {error !== null && (
            <Alert variant="destructive" className="w-full">
              <WarningCircle size={16} />
              <AlertDescription>{error}</AlertDescription>
            </Alert>
          )}
          {busy && pairing === null && (
            <div className="flex h-64 w-64 items-center justify-center rounded-xl border bg-muted/30 text-sm text-muted-foreground">
              Generating QR code…
            </div>
          )}
          {pairing !== null && (
            <>
              <div className={`rounded-2xl bg-white p-3 shadow-sm ${expired ? "opacity-35" : ""}`}>
                <svg
                  role="img"
                  aria-label="Renoa phone pairing QR code"
                  viewBox={`0 0 ${viewSize} ${viewSize}`}
                  className="h-60 w-60"
                  shapeRendering="crispEdges"
                >
                  <rect width={viewSize} height={viewSize} fill="#ffffff" />
                  <path d={qrModulesToPath(pairing.qr, quietZone)} fill="#000000" />
                </svg>
              </div>
              <p className="text-xs text-muted-foreground">
                {expired ? "This QR code expired. Generate a new one to pair." : `Expires in ${formatRemaining(remainingMs)}`}
              </p>
            </>
          )}
          <div className="flex w-full gap-2">
            <Button variant="outline" className="flex-1" disabled={busy || pairing === null || expired} onClick={() => void copyLink()}>
              {copied ? <Check data-icon="inline-start" /> : <Copy data-icon="inline-start" />}
              {copied ? "Copied link" : "Copy link"}
            </Button>
            <Button variant="outline" disabled={busy} onClick={() => void generate()}>
              <ArrowClockwise data-icon="inline-start" />New code
            </Button>
          </div>
        </div>
      </SheetContent>
    </Sheet>
  );
}
