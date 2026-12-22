import { useCallback, useEffect, useState } from "react";
import type { SeekApi } from "../api/types";
import { errText } from "../lib/pcs";

const DAY = 24 * 60 * 60_000;
/** After a check that failed (offline, usually). */
const RETRY = 30 * 60_000;

export interface AppUpdate {
  /** The newer version, or null. */
  version: string | null;
  /** Percent downloaded while it installs, else null. */
  progress: number | null;
  error: string | null;
  install: () => void;
}

/** Looks for a newer Seek when the window starts and once a day. Installs only when asked. */
export function useUpdate(api: SeekApi): AppUpdate {
  const [version, setVersion] = useState<string | null>(null);
  const [progress, setProgress] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const check = async () => {
      let next = DAY;
      try {
        const v = await api.updateCheck();
        if (live) setVersion(v);
      } catch {
        next = RETRY;
      }
      if (live) timer = setTimeout(() => void check(), next);
    };
    void check();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [api]);

  const install = useCallback(() => {
    setError(null);
    setProgress(0);
    // On success Seek closes, so this only comes back with a failure.
    api
      .updateInstall(setProgress)
      .catch((e: unknown) => setError(errText(e)))
      .finally(() => setProgress(null));
  }, [api]);

  return { version, progress, error, install };
}
