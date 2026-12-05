import { useCallback, useEffect, useRef, useState } from "react";
import type { ResourcePage } from "./api/batchClient";
import { Button } from "./components";

export const fieldClass =
  "mt-1 block w-full rounded border border-border bg-surface px-3 py-2 text-sm text-text";

export function reason(cause: unknown) {
  return cause instanceof Error ? cause.message : "Request failed.";
}

export function date(seconds: number | null) {
  return seconds == null ? "—" : new Date(seconds * 1_000).toLocaleString();
}

export function fileSize(bytes: number) {
  if (bytes < 1_024) return `${bytes} B`;
  const units = bytes < 1_024 ** 2 ? "KiB" : "MiB";
  return `${(bytes / (units === "KiB" ? 1_024 : 1_024 ** 2)).toLocaleString(undefined, {
    maximumFractionDigits: 1,
  })} ${units}`;
}

export function ErrorMessage({ message }: { message: string }) {
  return message ? (
    <p role="alert" className="rounded border border-error/30 bg-error/5 p-3 text-sm text-error">
      {message}
    </p>
  ) : null;
}

export function PageFooter({
  shown,
  total,
  more,
  busy,
  onMore,
}: {
  shown: number;
  total: number;
  more: boolean;
  busy: boolean;
  onMore: () => void;
}) {
  return (
    <div className="mt-4 flex flex-wrap items-center justify-between gap-3 text-sm text-ink-muted">
      <span>
        {shown} of {total}
      </span>
      {more && (
        <Button variant="outline" loading={busy} onClick={onMore}>
          Load more
        </Button>
      )}
    </div>
  );
}

export function useResourcePages<T extends { id: string }>(
  read: (after: string | null, signal: AbortSignal) => Promise<ResourcePage<T>>
) {
  const active = useRef<AbortController | null>(null);
  const [page, setPage] = useState<ResourcePage<T> | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const load = useCallback(
    async (after: string | null = null) => {
      active.current?.abort();
      const request = new AbortController();
      active.current = request;
      setBusy(true);
      setError("");
      try {
        const next = await read(after, request.signal);
        if (request.signal.aborted) return;
        setPage((previous) => {
          if (!after || !previous) return next;
          const rows = new Map(previous.data.map((item) => [item.id, item]));
          for (const item of next.data) rows.set(item.id, item);
          return { ...next, data: [...rows.values()] };
        });
      } catch (cause) {
        if (!request.signal.aborted) setError(reason(cause));
      } finally {
        if (!request.signal.aborted) setBusy(false);
      }
    },
    [read]
  );

  useEffect(() => {
    setPage(null);
    void load();
    return () => active.current?.abort();
  }, [load]);

  const update = useCallback((item: T) => {
    setPage(
      (current) =>
        current && {
          ...current,
          data: current.data.map((row) => (row.id === item.id ? item : row)),
        }
    );
  }, []);

  return { page, busy, error, load, update };
}
