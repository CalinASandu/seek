import { useEffect, useState } from "react";
import { ChevronRight, FolderOpen } from "lucide-react";
import { useApi } from "../../api/context";
import { formatSize, lastName, shortParent } from "../../lib/format";
import { DAY } from "../../lib/history";

function Spark({ values, color }: { values: number[]; color: string }) {
  if (values.length < 2) return <svg className="ov-spark" width={64} height={20} aria-hidden />;
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  const d = values
    .map((v, i) => `${i ? "L" : "M"}${((i / (values.length - 1)) * 62 + 1).toFixed(1)},${(18 - ((v - min) / span) * 16).toFixed(1)}`)
    .join("");
  return (
    <svg className="ov-spark" width={64} height={20} aria-hidden style={{ color }}>
      <path d={d} />
    </svg>
  );
}

const insideCache = new Map<string, Promise<[string, number][]>>();

/**
 * A folder that changed. One that grew opens to the deeper folders where its new files actually landed, counted
 * over the same window as its own number: [from, to), or from `from` up to now without `to`.
 */
export function Mover(props: {
  deviceId: string;
  path: string;
  delta: number;
  /** The folder's size over the range, for a sparkline; none in a day or week. */
  trail?: number[];
  color: string;
  from: number;
  to?: number;
  startOpen: boolean;
  onOpenFolder: (deviceId: string, path: string) => void;
}) {
  const { deviceId, path, delta, trail, color, from, to, startOpen, onOpenFolder } = props;
  const api = useApi();
  const grew = delta > 0;
  const [open, setOpen] = useState(grew && startOpen);
  const [spots, setSpots] = useState<[string, number][] | null>(null);
  const n = lastName(path);

  useEffect(() => {
    if (!open) return;
    let live = true;
    // a day's precision is plenty for an open range, and it lets the answer be reused while the view stays open
    const start = to === undefined ? Math.floor(from / DAY) * DAY : from;
    // `delta` is in the key: when files left the folder its number changes and the answer from before is stale
    const key = `${deviceId}|${path}|${start}|${to ?? ""}|${delta}`;
    let p = insideCache.get(key);
    if (!p) {
      p = api.historyInside(deviceId, path, start, to).catch(() => {
        insideCache.delete(key); // a failed answer is asked again next time
        return [];
      });
      insideCache.set(key, p);
    }
    void p.then((s) => live && setSpots(s));
    return () => {
      live = false;
    };
  }, [open, api, deviceId, path, from, to, delta]);

  const value = (
    <span className={`ov-row-val ${grew ? "ov-up" : "ov-down"}`}>
      {grew ? "+" : "−"}
      {formatSize(Math.abs(delta))}
    </span>
  );
  const spark = trail && <Spark values={trail} color={color} />;
  if (!grew) {
    return (
      <li>
        <button type="button" className="ov-row" onClick={() => onOpenFolder(deviceId, path)} title={`Open ${path} in Space`}>
          <span className="ov-row-main">
            <span className="ov-row-name">{n.name}</span>
            <span className="ov-row-path">{shortParent(n.parent)}</span>
          </span>
          {spark}
          {value}
        </button>
      </li>
    );
  }
  return (
    <li className={open ? "ov-mover is-open" : "ov-mover"}>
      <button type="button" className="ov-row" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <span className="ov-row-main">
          <span className="ov-row-name">{n.name}</span>
          <span className="ov-row-path">{shortParent(n.parent)}</span>
        </span>
        {spark}
        {value}
        <ChevronRight size={14} className="ov-row-go ov-row-twist" />
      </button>
      {open && (
        <ul className="ov-inside">
          {spots === null && <li className="ov-inside-note">Looking inside…</li>}
          {spots?.length === 0 && (
            <li className="ov-inside-note">
              {to === undefined ? "No new files in here. Files already in it grew." : "The new files are right in this folder, not in one below it."}
            </li>
          )}
          {spots?.map(([p, bytes]) => {
            const rel = p.slice(path.length).replace(/^\\+/, "").split("\\");
            const name = rel[rel.length - 1] ?? p;
            const via = rel.slice(0, -1).join(" › ");
            return (
              <li key={p}>
                <button type="button" className="ov-row ov-spot" onClick={() => onOpenFolder(deviceId, p)} title={`Open ${p} in Space`}>
                  <FolderOpen size={14} strokeWidth={1.75} className="ov-row-icon" />
                  <span className="ov-row-main">
                    <span className="ov-row-name">{name}</span>
                    {via && <span className="ov-row-path">{via}</span>}
                  </span>
                  <span className="ov-row-val">+{formatSize(bytes)}</span>
                </button>
              </li>
            );
          })}
          <li>
            <button type="button" className="ov-inside-open" onClick={() => onOpenFolder(deviceId, path)}>
              Open {n.name} in Space
            </button>
          </li>
        </ul>
      )}
    </li>
  );
}
