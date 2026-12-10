import { useEffect, useMemo, useState } from "react";
import { ChevronRight, FolderSearch } from "lucide-react";
import { useApi } from "../../api/context";
import type { DayFiles } from "../../api/types";
import { formatSize, pluralize } from "../../lib/format";
import { bucketEnd, bucketLabel, type Flow } from "../../lib/history";
import { errText } from "../../lib/pcs";
import { Tick } from "../clean/parts";
import { ReviewSheet } from "../clean/ReviewSheet";

interface Props {
  deviceId: string;
  flow: Flow;
  bucket: "day" | "week" | "month";
  /** Where the bar's new files landed, each time they are (re)loaded: Where it went shows them. */
  onFolders: (folders: [string, number][]) => void;
  onProtect: (path: string) => Promise<void>;
}

type Load = { status: "loading" } | { status: "error"; message: string } | { status: "ready"; data: DayFiles };

const NO_CONTENTS: ReadonlyMap<string, string[]> = new Map();

/** The last one or two folders of a path: "C:\Users\me\Downloads\Installers" reads "Downloads › Installers". */
function folderHint(folder: string): string {
  const parts = folder.split("\\").filter(Boolean);
  return (parts.length > 2 ? parts.slice(-2) : parts).join(" › ");
}

/** When a file arrived: the time of day, with the weekday when the bar is a week. */
function arrived(ms: number, bucket: "day" | "week" | "month"): string {
  const d = new Date(ms);
  const time = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return bucket === "day" ? time : `${d.toLocaleDateString(undefined, { weekday: "short" })} ${time}`;
}

/** One bar of Day by day: its totals and its biggest new files (tick to remove). Where it went and Big files that
 * left, below, follow the same bar. */
export function DayPanel({ deviceId, flow, bucket, onFolders, onProtect }: Props) {
  const api = useApi();
  const [load, setLoad] = useState<Load>({ status: "loading" });
  const [ticked, setTicked] = useState<ReadonlySet<number>>(new Set());
  const [reload, setReload] = useState(0);
  const [reviewing, setReviewing] = useState<number[] | null>(null);
  const [note, setNote] = useState<string | null>(null);
  // Where it went answers most days; the file list opens on request
  const [showFiles, setShowFiles] = useState(false);
  const start = flow.start;
  const end = bucketEnd(start, bucket);

  useEffect(() => {
    let live = true;
    setLoad({ status: "loading" });
    setTicked(new Set());
    setNote(null);
    api.historyDay(deviceId, start, end).then(
      (data) => {
        if (!live) return;
        setLoad({ status: "ready", data });
        onFolders(data.folders);
      },
      (e: unknown) => live && setLoad({ status: "error", message: errText(e) }),
    );
    return () => {
      live = false;
    };
    // onFolders is a new function each render; the answer is asked again only for another bar or a reload
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, deviceId, start, end, reload]);

  const files = load.status === "ready" ? load.data.files : [];
  const picked = useMemo(() => files.filter((f) => ticked.has(f.id)), [files, ticked]);
  const pickedBytes = picked.reduce((a, f) => a + f.size, 0);

  const toggle = (id: number) =>
    setTicked((cur) => {
      const next = new Set(cur);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  return (
    <div className="dp" role="region" aria-label={`${bucketLabel(start, bucket)}, in detail`}>
      <h3 className="dp-title tnum">
        {bucketLabel(start, bucket)}: +{formatSize(flow.added)} in
        {flow.removed > 0 && `, −${formatSize(flow.removed)} out`}
      </h3>

      {load.status === "loading" && <p className="dp-note">Looking at that {bucket}…</p>}
      {load.status === "error" && (
        <p className="dp-note">
          Couldn't look at that {bucket}. {load.message}{" "}
          <button type="button" className="link-btn" onClick={() => setReload((n) => n + 1)}>
            Try again
          </button>
        </p>
      )}

      {load.status === "ready" && (
        <>
          <section className="dp-sec">
            <h4 className="dp-h">
              <button type="button" className="dp-fold" aria-expanded={showFiles} onClick={() => setShowFiles((s) => !s)}>
                <ChevronRight size={14} className="dp-fold-twist" />
                Biggest new files
                {files.length > 0 && <span className="dp-fold-count tnum">{files.length}</span>}
              </button>
            </h4>
            {!showFiles ? null : files.length === 0 ? (
              <p className="dp-note">No new files from this {bucket}.</p>
            ) : (
              <ul className="ov-list">
                {files.map((f) => (
                  <li key={f.id} className={`dp-file${ticked.has(f.id) ? " is-on" : ""}`}>
                    <label className="dp-pick" title={f.fullPath}>
                      <Tick checked={ticked.has(f.id)} onChange={() => toggle(f.id)} label={`Pick ${f.name}`} />
                      <span className="ov-row-main">
                        <span className="ov-row-name">{f.name}</span>
                        <span className="ov-row-path">{folderHint(f.folder)}</span>
                      </span>
                      <span className="ov-row-val">{formatSize(f.size)}</span>
                      <span className="dp-when tnum">{arrived(f.created || f.modified, bucket)}</span>
                    </label>
                    <button
                      type="button"
                      className="dp-reveal"
                      aria-label={`Show ${f.name} in Explorer`}
                      title="Show in Explorer"
                      onClick={() => api.revealPath(f.fullPath).then(() => setNote(null), () => setNote("Explorer could not show it."))}
                    >
                      <FolderSearch size={15} strokeWidth={1.75} />
                    </button>
                  </li>
                ))}
              </ul>
            )}
            {note && <p className="dp-note">{note}</p>}
          </section>

          {showFiles && files.length > 0 && (
            <div className="dp-foot">
              <button
                type="button"
                className="btn btn-primary"
                disabled={picked.length === 0}
                onClick={() => setReviewing(picked.map((f) => f.id))}
              >
                {picked.length === 0 ? "Review files" : `Review ${pluralize(picked.length, "file")} (${formatSize(pickedBytes)})`}
              </button>
            </div>
          )}
        </>
      )}

      {reviewing && (
        <ReviewSheet
          request={{ kind: "picked", ids: reviewing }}
          picked={null}
          contents={NO_CONTENTS}
          onProtect={onProtect}
          onClose={(_moved, committed) => {
            setReviewing(null);
            if (committed) setReload((n) => n + 1); // the day is asked again: what moved is gone from it
          }}
        />
      )}
    </div>
  );
}
