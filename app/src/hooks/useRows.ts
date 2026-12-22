import { useCallback, useRef, useState } from "react";
import { useApi } from "../api/context";
import type { ResultRow } from "../api/types";

export const PAGE = 200;
/** A page that fails to load is asked for again this many times, a little later each time, then left until the next scroll. */
const RETRIES = 3;
const RETRY_MS = 500;

/**
 * Page cache of result rows keyed by searchId. Rows load in pages of 200 as `ensure` is called.
 * `onStale` runs when the service can no longer serve this result set (its rows were renumbered).
 */
export function useRows(searchId: number | null, onStale?: () => void) {
  const api = useApi();
  const pages = useRef(new Map<number, ResultRow[]>());
  const pending = useRef(new Set<number>());
  const current = useRef<number | null>(searchId);
  const [, bump] = useState(0);
  const staleRef = useRef(onStale);
  staleRef.current = onStale;

  const load = useCallback(
    (id: number, key: number, tries: number) => {
      api
        .fetchRows(id, key * PAGE, PAGE)
        .then((rows) => {
          if (current.current !== id) return; // another search owns the cache now
          pending.current.delete(key);
          pages.current.set(key, rows);
          bump((n) => n + 1);
        })
        .catch((err) => {
          if (current.current !== id) return;
          if (String(err).includes("results changed")) {
            pending.current.delete(key);
            staleRef.current?.();
          } else if (tries < RETRIES) {
            // a page that failed once must not stay a skeleton: nothing else would ask for it again
            setTimeout(() => current.current === id && load(id, key, tries + 1), RETRY_MS * (tries + 1));
          } else pending.current.delete(key);
        });
    },
    [api],
  );

  const ensure = useCallback(
    (first: number, last: number) => {
      const id = current.current;
      if (id === null) return;
      for (let p = Math.floor(first / PAGE); p <= Math.floor(last / PAGE); p++) {
        if (pages.current.has(p) || pending.current.has(p)) continue;
        pending.current.add(p);
        load(id, p, 0);
      }
    },
    [load],
  );

  /** The rows at these places, loading the pages that aren't held yet (for a selection bigger than what was scrolled to). */
  const rowsAt = useCallback(
    async (indices: number[]): Promise<ResultRow[]> => {
      const id = current.current;
      if (id === null) return [];
      const got = new Map<number, ResultRow[]>();
      const missing = [...new Set(indices.map((i) => Math.floor(i / PAGE)))].filter((p) => !pages.current.has(p));
      for (let i = 0; i < missing.length; i += 8) {
        await Promise.all(missing.slice(i, i + 8).map(async (p) => void got.set(p, await api.fetchRows(id, p * PAGE, PAGE))));
      }
      const at = (i: number) => (pages.current.get(Math.floor(i / PAGE)) ?? got.get(Math.floor(i / PAGE)))?.[i % PAGE];
      return indices.map(at).filter((r): r is ResultRow => !!r);
    },
    [api],
  );

  // New search: drop the cache and fetch afresh.
  const lastId = useRef<number | null>(null);
  if (lastId.current !== searchId) {
    lastId.current = searchId;
    current.current = searchId;
    pages.current = new Map();
    pending.current = new Set();
  }

  const getRow = useCallback((i: number): ResultRow | undefined => pages.current.get(Math.floor(i / PAGE))?.[i % PAGE], []);
  return { getRow, ensure, rowsAt };
}
