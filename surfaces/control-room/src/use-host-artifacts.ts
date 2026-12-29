import { useCallback, useEffect, useRef, useState } from "react";
import {
  fetchHostApps,
  fetchHostSites,
  stopHostApp,
  unpublishHostSite,
  type HostLiveApp,
  type HostSite,
} from "./host-artifacts-client";

export interface HostArtifactsController {
  readonly sites: readonly HostSite[] | null;
  readonly apps: readonly HostLiveApp[] | null;
  readonly loading: boolean;
  readonly busy: boolean;
  readonly error: string | null;
  readonly notice: string | null;
  readonly refresh: () => void;
  readonly unpublish: (name: string) => Promise<void>;
  readonly stopApp: (name: string) => Promise<void>;
}

function message(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}

function aborted(failure: unknown): boolean {
  return failure instanceof Error && failure.name === "AbortError";
}

/** Reads the Host's published sites and live apps, and mutates them with explicit feedback. */
export function useHostArtifacts(enabled: boolean): HostArtifactsController {
  const [sites, setSites] = useState<readonly HostSite[] | null>(null);
  const [apps, setApps] = useState<readonly HostLiveApp[] | null>(null);
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const activeLoad = useRef<AbortController | null>(null);
  const mounted = useRef(true);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      activeLoad.current?.abort();
      activeLoad.current = null;
    };
  }, []);

  const load = useCallback(async () => {
    activeLoad.current?.abort();
    const controller = new AbortController();
    activeLoad.current = controller;
    if (!mounted.current) return;
    setLoading(true);
    setError(null);
    try {
      const [nextSites, nextApps] = await Promise.all([
        fetchHostSites(fetch, controller.signal),
        fetchHostApps(fetch, controller.signal),
      ]);
      if (mounted.current && activeLoad.current === controller) {
        setSites(nextSites);
        setApps(nextApps);
      }
    } catch (failure) {
      if (mounted.current && activeLoad.current === controller && !aborted(failure)) {
        setError(message(failure));
      }
    } finally {
      if (mounted.current && activeLoad.current === controller) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (!enabled) {
      activeLoad.current?.abort();
      activeLoad.current = null;
      setLoading(false);
      return;
    }
    void load();
    return () => {
      activeLoad.current?.abort();
      activeLoad.current = null;
    };
  }, [enabled, load]);

  const refresh = useCallback(() => {
    if (enabled) void load();
  }, [enabled, load]);

  const unpublish = useCallback(async (name: string) => {
    if (!mounted.current) return;
    setBusy(true);
    setNotice(null);
    setError(null);
    try {
      const result = await unpublishHostSite(name);
      if (!mounted.current) return;
      setNotice(result.unpublished ? `Unpublished ${name}.` : `${name} was already unpublished.`);
      await load();
    } catch (failure) {
      if (mounted.current) setError(message(failure));
    } finally {
      if (mounted.current) setBusy(false);
    }
  }, [load]);

  const stopApp = useCallback(async (name: string) => {
    if (!mounted.current) return;
    setBusy(true);
    setNotice(null);
    setError(null);
    try {
      const stopped = await stopHostApp(name);
      if (!mounted.current) return;
      setNotice(`Stopped ${stopped.name}.`);
      await load();
    } catch (failure) {
      if (mounted.current) setError(message(failure));
    } finally {
      if (mounted.current) setBusy(false);
    }
  }, [load]);

  return { sites, apps, loading, busy, error, notice, refresh, unpublish, stopApp };
}
