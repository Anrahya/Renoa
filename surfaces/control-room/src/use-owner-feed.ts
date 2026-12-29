import { useCallback, useEffect, useRef, useState } from "react";
import {
  answerFeedAsk,
  dismissOwnerFeedItem,
  fetchOwnerFeed,
  markOwnerFeedSeen,
  newestFeedSequence,
  type FeedItem,
  type OwnerFeedPage,
} from "./host-owner-feed";
import { submitOwnerTaskText } from "./host-task-submit";

export interface OwnerFeedController {
  readonly page: OwnerFeedPage | null;
  readonly loading: boolean;
  readonly error: string | null;
  readonly busyId: string | null;
  readonly reload: () => Promise<void>;
  readonly markSeen: () => Promise<void>;
  readonly dismiss: (item: FeedItem) => Promise<void>;
  readonly answer: (item: FeedItem, text: string) => Promise<string>;
  readonly clearError: () => void;
}

export function useOwnerFeed(options: {
  readonly hostId: string;
  readonly enabled: boolean;
  readonly refreshKey?: number | null;
  readonly transport?: typeof fetch;
}): OwnerFeedController {
  const { hostId, enabled, refreshKey = null, transport = fetch } = options;
  const [page, setPage] = useState<OwnerFeedPage | null>(null);
  const [loading, setLoading] = useState(enabled);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  const generation = useRef(0);

  const reload = useCallback(async () => {
    if (!enabled) return;
    const current = ++generation.current;
    setLoading(true);
    setError(null);
    try {
      const next = await fetchOwnerFeed(transport);
      if (current === generation.current) setPage(next);
    } catch (failure) {
      if (current === generation.current) setError(message(failure));
    } finally {
      if (current === generation.current) setLoading(false);
    }
  }, [enabled, transport]);

  useEffect(() => {
    if (!enabled) {
      setLoading(false);
      return;
    }
    void reload();
    return () => { generation.current += 1; };
  }, [enabled, hostId, refreshKey, reload]);

  const markSeen = useCallback(async () => {
    if (page === null) return;
    setBusyId("seen");
    setError(null);
    try {
      const through = newestFeedSequence(page);
      const seen = await markOwnerFeedSeen(through, transport);
      setPage((current) => current === null ? current : {
        ...current, seen_through: seen.seen_through, unread: seen.unread,
      });
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusyId(null);
    }
  }, [page, transport]);

  const dismiss = useCallback(async (item: FeedItem) => {
    setBusyId(item.id);
    setError(null);
    try {
      const updated = await dismissOwnerFeedItem(item.id, transport);
      setPage((current) => current === null ? current : {
        ...current,
        items: current.items.map((existing) => existing.id === updated.id ? updated : existing),
      });
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusyId(null);
    }
  }, [transport]);

  const answer = useCallback(async (item: FeedItem, text: string) => {
    setBusyId(item.id);
    setError(null);
    try {
      const commandId = await answerFeedAsk(item, text, (taskId, reply, submitOptions) =>
        submitOwnerTaskText(taskId, reply, submitOptions, transport), hostId);
      await reload();
      return commandId;
    } catch (failure) {
      setError(message(failure));
      throw failure;
    } finally {
      setBusyId(null);
    }
  }, [hostId, reload, transport]);

  const clearError = useCallback(() => setError(null), []);

  return { page, loading, error, busyId, reload, markSeen, dismiss, answer, clearError };
}

function message(failure: unknown): string {
  return failure instanceof Error ? failure.message : String(failure);
}
