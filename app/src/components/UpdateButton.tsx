import type { AppUpdate } from "../hooks/useUpdate";

/** Offers a newer Seek; shows nothing when there is none. */
export function UpdateButton({ update }: { update: AppUpdate }) {
  const { version, progress, error, install } = update;
  if (!version) return null;
  const busy = progress !== null;
  const label = !busy
    ? error
      ? "Update failed · Try again"
      : `Seek ${version} is available · Restart to update`
    : progress < 100
      ? `Downloading Seek ${version}… ${progress}%`
      : "Waiting for Windows…";
  return (
    <button
      type="button"
      className="status-refresh update-btn tnum"
      aria-live="off"
      disabled={busy}
      onClick={install}
      title={error ?? (busy ? undefined : "Windows asks for permission once, then Seek opens again")}
    >
      {label}
    </button>
  );
}
