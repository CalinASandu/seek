import { useMemo, useState } from "react";
import { ChevronRight, File, Folder, Gamepad2, Sparkles } from "lucide-react";
import { useApi } from "../../api/context";
import type { AppRow, ExtraRow, GameRow, KindRow, LeftoverRow, Level, Suggestions } from "../../api/types";
import type { CleanController } from "../../hooks/useCleanup";
import { fileName, freeableSize, isProtectedPath, lockText } from "../../lib/clean";
import { formatInt, formatModified, formatRelative, formatSize, pluralize } from "../../lib/format";
import { useStore } from "../../lib/store";
import { ConfidenceMeter, ReasonList } from "./ConfidenceMeter";
import { Collapse, LockNote, MidPath, Placeholder, SelBar, Shielded, SkeletonRows, Tick } from "./parts";
import type { SheetSpec } from "./CleanView";

interface Props {
  ctl: CleanController;
  onReview: (spec: SheetSpec) => void;
  onUninstall: (app: AppRow) => void;
  notify: (message: string, ms?: number) => void;
}

export const FOR_GOOD = "Deleted for good, not to the Recycle Bin";

/** A game's row in the Apps list, enough for the uninstall flow. */
export function gameApp(g: GameRow): AppRow {
  return {
    id: g.appId,
    name: g.name,
    publisher: "Steam",
    version: "",
    size: g.size,
    installDate: null,
    icon: null,
    folder: g.folder,
    folderGuessed: false,
    canUninstall: true,
    note: null,
    running: false,
  };
}

export function SuggestionsTab({ ctl, onReview, onUninstall, notify }: Props) {
  const status = useStore(ctl.sugg, (s) => s.status);
  const data = useStore(ctl.sugg, (s) => s.data);
  const error = useStore(ctl.sugg, (s) => s.error);
  const [ticked, setTicked] = useState<ReadonlySet<number>>(new Set());
  const [tickedKinds, setTickedKinds] = useState<ReadonlySet<string>>(new Set());
  const prot = useStore(ctl.protect, (p) => p);
  // Every file row you could remove: not protected and not probably still in use (the totals' rule).
  const pickable = useMemo(
    () => (data ? [...data.detected, ...data.forgotten].filter((r) => r.level !== "probablyInUse" && !isProtectedPath(r.path, prot)) : []),
    [data, prot],
  );

  const toggle = (id: number) => setTicked((s) => flipped(s, id));
  const clear = () => {
    setTicked(new Set());
    setTickedKinds(new Set());
  };
  const reload = () => ctl.loadSuggestions();

  if (status === "error" && !data) {
    return (
      <div className="clean-panel-inner">
        <div className="clean-scroll">
          <Placeholder icon={<Sparkles size={26} />} title="Couldn't look for suggestions">
            {error}
          </Placeholder>
        </div>
      </div>
    );
  }
  if (!data) {
    return (
      <div className="clean-panel-inner">
        <div className="clean-scroll">
          <div className="clean-wait">
            <SkeletonRows count={5} />
          </div>
        </div>
      </div>
    );
  }

  const creep = data.creep.filter((k) => k.size > 0);
  const items = creep.reduce((n, k) => n + k.ids.length, 0) + pickable.length;
  const bytes = creep.reduce((n, k) => n + k.size, 0) + freeableSize(pickable);
  const empty = creep.length + data.detected.length + data.forgotten.length + data.games.length === 0;
  return (
    <div className="clean-panel-inner">
      <div className="clean-scroll">
        {empty && (
          <Placeholder icon={<Sparkles size={26} />} title="Nothing to suggest right now">
            Seek found nothing that builds up, looks like a cache, or looks forgotten.
          </Placeholder>
        )}
        {items > 0 && (
          <div className="cl-toolbar">
            <span className="cl-toolbar-note tnum">
              {pluralize(items, "item")} you could remove, {formatSize(bytes)}. Nothing goes until you review it.
            </span>
            <button
              className="link-btn"
              onClick={() => {
                setTicked(new Set(pickable.map((r) => r.id)));
                setTickedKinds(new Set(creep.map((k) => k.kind)));
              }}
            >
              Select all
            </button>
          </div>
        )}
        {creep.length > 0 && (
          <Section title="Builds up by itself" rows={creep} note={`Windows and your apps make these on their own and make them again when they need them. ${FOR_GOOD}.`}>
            {creep.map((k) => (
              <KindLine key={k.kind} row={k} ctl={ctl} notify={notify} ticked={tickedKinds.has(k.kind)} onToggle={() => setTickedKinds((s) => flipped(s, k.kind))} onReview={() => onReview({ request: { kind: "suggestions", ids: k.ids }, picked: null, contents: new Map(), after: reload })} />
            ))}
          </Section>
        )}
        {data.detected.length > 0 && (
          <Section title="Looks like a cache" rows={data.detected} note={`Folders named like caches or logs that no known kind covers. Look inside before you remove one. ${FOR_GOOD}.`}>
            {data.detected.map((r) => (
              <SugLine key={r.id} row={r} ctl={ctl} ticked={ticked.has(r.id)} onToggle={() => toggle(r.id)} />
            ))}
          </Section>
        )}
        {data.games.length + data.forgotten.length > 0 && (
          <Section title="You may have forgotten" rows={[...data.games, ...data.forgotten]} note="Games you haven't played in months, old installers and big files nobody opened in a long time.">
            {data.games.map((g) => (
              <GameLine key={g.appId} game={g} onUninstall={() => onUninstall(gameApp(g))} />
            ))}
            {data.forgotten.map((r) => (
              <SugLine key={r.id} row={r} ctl={ctl} ticked={ticked.has(r.id)} onToggle={() => toggle(r.id)} />
            ))}
          </Section>
        )}
        {data.windowsExtras.length > 0 && <Extras rows={data.windowsExtras} notify={notify} />}
      </div>
      <PickBar data={data} ticked={ticked} tickedKinds={tickedKinds} onClear={clear} onReview={onReview} reload={reload} />
    </div>
  );
}

function Section({ title, rows, note, children }: { title: string; rows: { size: number; level?: Level }[]; note: string; children: React.ReactNode }) {
  const bytes = freeableSize(rows);
  const id = `sg-${title.replace(/\W+/g, "-").toLowerCase()}`;
  return (
    <section className="sg-section" aria-labelledby={id}>
      <h3 className="sg-title">
        <span id={id}>{title}</span>
        <span className="sg-title-size tnum">{formatSize(bytes)}</span>
      </h3>
      <p className="sg-note">{note}</p>
      <ul className="cl-list" aria-label={title}>
        {children}
      </ul>
    </section>
  );
}

/** One catalog kind: what it is, how much, its Auto-clean switch and a review of all its items. */
function KindLine({ row, ctl, notify, ticked, onToggle, onReview }: { row: KindRow; ctl: CleanController; notify: Props["notify"]; ticked: boolean; onToggle: () => void; onReview: () => void }) {
  const [open, setOpen] = useState(false);
  const auto = useStore(ctl.auto, (a) => a);
  const on = !!auto?.kinds.includes(row.kind);
  const flip = () => {
    if (!auto) return;
    const kinds = on ? auto.kinds.filter((k) => k !== row.kind) : [...auto.kinds, row.kind];
    ctl.setAuto(kinds, auto.emptyAfterDays).catch((e: unknown) => notify(`Auto-clean couldn't be saved. ${e instanceof Error ? e.message : String(e)}`, 5000));
  };
  const label = `sg-auto-${row.kind}`;
  return (
    <li className="cl-row sg-row" data-key={row.kind}>
      <div className="cl-row-inner">
        <div className="sg-line">
          <Tick checked={ticked} label={`Select ${row.name}`} onChange={onToggle} />
          <button className="cl-head sg-head" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
            <ChevronRight size={14} className="chev" aria-hidden="true" />
            <span className="cl-main">
              <span className="cl-name">
                <span className="cl-name-text">{row.name}</span>
                {row.needsAdmin && <Shielded />}
              </span>
              <span className="sg-about">{row.about}</span>
            </span>
          </button>
          <span className="lf-size tnum">{formatSize(row.size)}</span>
          {row.autoAllowed ? (
            <span className="sg-auto">
              <span className="sg-auto-label" id={label}>
                Auto-clean
              </span>
              <button role="switch" aria-checked={on} aria-labelledby={label} title={`Auto-clean ${row.name.toLowerCase()}`} disabled={!auto} className={`switch${on ? " is-on" : ""}`} onClick={flip}>
                <span />
              </button>
            </span>
          ) : (
            <span className="sg-auto sg-auto-off" title="Windows-level files are only removed after you review them.">
              Review only
            </span>
          )}
          <button className="btn btn-small" aria-label={`Review ${row.name}`} onClick={onReview}>
            Review…
          </button>
        </div>
        <Collapse open={open}>
          <ul className="sg-items">
            {row.items.slice(0, 10).map((e) => (
              <li key={e.path} title={e.path}>
                <span className="sg-item-name">{fileName(e.path)}</span>
                <span className="tnum">{formatSize(e.size)}</span>
              </li>
            ))}
            {row.items.length > 10 && <li className="is-more">and {formatInt(row.items.length - 10)} more</li>}
          </ul>
        </Collapse>
      </div>
    </li>
  );
}

/** A detected cache folder or a forgotten file: picked by hand, never by Seek. */
function SugLine({ row, ctl, ticked, onToggle }: { row: LeftoverRow; ctl: CleanController; ticked: boolean; onToggle: () => void }) {
  const [open, setOpen] = useState(false);
  const locked = useStore(ctl.protect, (p) => isProtectedPath(row.path, p));
  const isFile = /\.[^\\.]{1,8}$/.test(fileName(row.path));
  const Icon = isFile ? File : Folder;
  return (
    <li className="cl-row lf-row" data-key={row.path}>
      <div className="cl-row-inner">
        <div className="lf-line">
          {locked ? (
            <span className="lf-lock" title={lockText("protected")}>
              <LockNote text={lockText("protected")} label={false} />
            </span>
          ) : (
            <Tick checked={ticked} label={`Select ${row.path}`} onChange={onToggle} />
          )}
          <button className="cl-head lf-head" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
            <ChevronRight size={14} className="chev" aria-hidden="true" />
            <Icon size={18} strokeWidth={1.75} className={`ficon ${isFile ? "ficon-file" : "ficon-folder"}`} aria-hidden="true" />
            <span className="cl-main">
              <span className="cl-name">
                <span className="cl-name-text">{fileName(row.path)}</span>
              </span>
              <MidPath path={row.parent} className="cl-sub" />
            </span>
          </button>
          {locked ? <span className="lf-protected">Protected</span> : <ConfidenceMeter level={row.level} reasons={row.reasons} quiet={open} suggestion />}
          <span className="lf-size tnum">{formatSize(row.size)}</span>
          <span className="lf-changed tnum">{formatModified(row.modified)}</span>
        </div>
        <Collapse open={open}>
          <div className="sg-detail">
            <h4>Why Seek suggests it</h4>
            <ReasonList reasons={row.reasons} />
            <p className="lf-path">
              <MidPath path={row.path} />
            </p>
          </div>
        </Collapse>
      </div>
    </li>
  );
}

function GameLine({ game, onUninstall }: { game: GameRow; onUninstall: () => void }) {
  const played = game.lastPlayedMs === null ? "Not played since it was installed" : `Last played ${formatRelative(game.lastPlayedMs)}`;
  return (
    <li className="cl-row sg-row" data-key={game.appId}>
      <div className="cl-row-inner">
        <div className="sg-line">
          <span className="sg-game-icon" aria-hidden="true">
            <Gamepad2 size={18} strokeWidth={1.75} />
          </span>
          <span className="cl-main">
            <span className="cl-name">
              <span className="cl-name-text">{game.name}</span>
            </span>
            <span className="sg-about">{played}. Steam can download it again.</span>
          </span>
          <span className="lf-size tnum">{formatSize(game.size)}</span>
          <button className="btn btn-small" aria-label={`Uninstall ${game.name}`} onClick={onUninstall}>
            Uninstall…
          </button>
        </div>
      </div>
    </li>
  );
}

function Extras({ rows, notify }: { rows: ExtraRow[]; notify: Props["notify"] }) {
  const api = useApi();
  const open = () => api.openStorageSettings().catch((e: unknown) => notify(e instanceof Error ? e.message : String(e), 5000));
  return (
    <section className="sg-section" aria-labelledby="sg-windows">
      <h3 className="sg-title">
        <span id="sg-windows">Windows can clean these itself</span>
      </h3>
      <p className="sg-note">Seek doesn't remove these. Windows' own Storage settings can.</p>
      <ul className="sg-extras" aria-label="Windows can clean these itself">
        {rows.map((x) => (
          <li key={x.name}>
            <span className="cl-main">
              <span className="cl-name-text">{x.name}</span>
              <span className="sg-about">{x.about}</span>
            </span>
            <span className="lf-size tnum">{x.size === null ? "Size not known" : formatSize(x.size)}</span>
          </li>
        ))}
      </ul>
      <button className="btn sg-storage" onClick={() => void open()}>
        Open Storage settings
      </button>
    </section>
  );
}

function PickBar({
  data,
  ticked,
  tickedKinds,
  onClear,
  onReview,
  reload,
}: {
  data: Suggestions;
  ticked: ReadonlySet<number>;
  tickedKinds: ReadonlySet<string>;
  onClear: () => void;
  onReview: (s: SheetSpec) => void;
  reload: () => void;
}) {
  const picked = useMemo(
    () => [
      ...data.creep.filter((k) => k.size > 0 && tickedKinds.has(k.kind)).map((k) => ({ ids: k.ids, size: k.size })),
      ...[...data.detected, ...data.forgotten].filter((r) => ticked.has(r.id)).map((r) => ({ ids: [r.id], size: r.size })),
    ],
    [data, ticked, tickedKinds],
  );
  if (picked.length === 0) return null;
  const ids = picked.flatMap((p) => p.ids);
  const bytes = picked.reduce((s, r) => s + r.size, 0);
  return (
    <SelBar>
      <span className="sel-text tnum">
        {pluralize(ids.length, "item")}, {formatSize(bytes)}
      </span>
      <button className="link-btn" onClick={onClear}>
        Clear
      </button>
      <button
        className="btn btn-primary"
        onClick={() =>
          onReview({
            request: { kind: "suggestions", ids },
            picked: null,
            contents: new Map(),
            clear: onClear,
            after: reload,
          })
        }
      >
        Review…
      </button>
    </SelBar>
  );
}

/** `s` with `v` added, or taken out if it was there. */
function flipped<T>(s: ReadonlySet<T>, v: T): ReadonlySet<T> {
  const next = new Set(s);
  if (next.has(v)) next.delete(v);
  else next.add(v);
  return next;
}
