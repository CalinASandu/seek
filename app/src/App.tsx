import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createApi } from "./api";
import { ApiContext, useApi } from "./api/context";
import type { SeekApi, ServiceState, SortKey } from "./api/types";
import { AddShareDialog } from "./components/AddShareDialog";
import { LinkPcDialog } from "./components/LinkPcDialog";
import { EmptyNone, EmptyStart } from "./components/EmptyState";
import { FilterChips } from "./components/FilterChips";
import { ResultsTable } from "./components/ResultsTable";
import { SearchBar } from "./components/SearchBar";
import { ServiceSetup } from "./components/ServiceSetup";
import { SettingsPanel } from "./components/SettingsPanel";
import { CleanView, type CleanTab } from "./components/clean/CleanView";
import { OverviewView } from "./components/overview/OverviewView";
import { SpaceView, type Tab } from "./components/space/SpaceView";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { TitleBar } from "./components/TitleBar";
import { UpdateButton } from "./components/UpdateButton";
import { ViewSwitch, type View } from "./components/ViewSwitch";
import { useCleanup } from "./hooks/useCleanup";
import { useDevices } from "./hooks/useDevices";
import { useHotkeys } from "./hooks/useHotkeys";
import { useMouseNav } from "./hooks/useMouseNav";
import { useSearch } from "./hooks/useSearch";
import { useSettings } from "./hooks/useSettings";
import { useUpdate } from "./hooks/useUpdate";
import { useSpaceNav } from "./hooks/useSpaceNav";
import { errText, remotePcNames } from "./lib/pcs";
import { composeQuery, filterOn, folderFilter, toggleFilter, type Filter, type SearchInput } from "./lib/query";

const SORT_KEYS: SortKey[] = ["name", "path", "size", "modified", "device"];
const COLLAPSE_KEY = "seek.sidebarCollapsed";
const VIEW_KEY = "seek.view";
const NO_SEGS: string[] = [];

/** Seek opens on the Overview; a reload of the same window keeps the view it was on (session storage). */
function readView(): View {
  try {
    const v = sessionStorage.getItem(VIEW_KEY);
    return v === "search" || v === "space" || v === "clean" ? v : "overview";
  } catch {
    return "overview";
  }
}

function readCollapsed(): boolean {
  try {
    return localStorage.getItem(COLLAPSE_KEY) === "1";
  } catch {
    return false;
  }
}

export function App({ api }: { api?: SeekApi }) {
  const instance = useMemo(() => api ?? createApi(), [api]);
  return (
    <ApiContext.Provider value={instance}>
      <Shell />
    </ApiContext.Provider>
  );
}

function Shell() {
  const api = useApi();
  const [service, setService] = useState<ServiceState>("connecting");
  const [input, setInput] = useState<SearchInput>({ text: "", filters: [] });
  const [sort, setSort] = useState<SortKey>("name");
  const [descending, setDescending] = useState(false);
  const [collapsed, setCollapsed] = useState(readCollapsed);
  const [view, setViewState] = useState<View>(readView);
  const [spaceTab, setSpaceTab] = useState<Tab>("contents");
  const nav = useSpaceNav();
  // Decimator: the drive picked in the sidebar narrows Duplicates to it
  const [cleanDevice, setCleanDevice] = useState<string | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [showShare, setShowShare] = useState(false);
  const [showLink, setShowLink] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const scrollerRef = useRef<HTMLDivElement>(null);
  const toastTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  // Set by "Search in this folder": the back button returns to Space.
  const backToSpace = useRef(false);

  const { devices, status, progress, peers, hub, refresh } = useDevices();
  const remotePc = useMemo(() => remotePcNames(devices, peers), [devices, peers]);
  const appUpdate = useUpdate(api);
  const { settings, problem: settingsProblem, update } = useSettings();
  // Both save first and only then change the list the rows are judged by, so a failed save never shows as protected.
  // Each adds or removes relative to the list when its turn in the save queue comes, so quick choices all survive.
  const protectPath = useCallback(
    (path: string): Promise<void> =>
      update(
        (s) => (s.protectedPaths.some((p) => p.toLowerCase() === path.toLowerCase()) ? {} : { protectedPaths: [...s.protectedPaths, path] }),
        { saveFirst: true },
      ),
    [update],
  );
  const unprotectPath = useCallback(
    (entry: string): Promise<void> => update((s) => ({ protectedPaths: s.protectedPaths.filter((p) => p !== entry) }), { saveFirst: true }),
    [update],
  );
  const scanDeviceIds = useMemo(
    () => devices.filter((d) => !remotePc.has(d.id) && d.state !== "offline").map((d) => d.id),
    [devices, remotePc],
  );
  // The Overview keeps history for this PC's own drives: not other PCs' copies, not network shares.
  const historyDrives = useMemo(
    () => devices.filter((d) => !remotePc.has(d.id) && d.kind !== "network" && d.totalBytes > 0),
    [devices, remotePc],
  );
  const [cleanTab, setCleanTab] = useState<{ tab: CleanTab } | undefined>(undefined);
  // One Decimator controller for the window: the Overview's Smart suggestions row reads its list.
  const cleanCtl = useCleanup(api, view === "clean");
  const [cleanOpened, setCleanOpened] = useState(view === "clean");
  useEffect(() => {
    if (view === "clean") setCleanOpened(true);
  }, [view]);
  const query = useMemo(() => composeQuery(input), [input]);
  const search = useSearch(query, sort, descending);

  useEffect(() => {
    let live = true;
    api.serviceState().then((s) => live && setService(s)).catch(() => live && setService("error"));
    const off = api.onEvent((e) => e.type === "serviceState" && setService(e.state));
    return () => {
      live = false;
      off();
    };
  }, [api]);

  const notify = useCallback((message: string, ms = 1800) => {
    setToast(message);
    clearTimeout(toastTimer.current);
    toastTimer.current = setTimeout(() => setToast(null), ms);
  }, []);

  const onSort = useCallback(
    (key: SortKey) => {
      if (key === sort) setDescending((d) => !d);
      else {
        setSort(key);
        setDescending(false);
      }
    },
    [sort],
  );

  const focusSearch = () => {
    inputRef.current?.focus();
    inputRef.current?.select();
  };

  const setView = useCallback((v: View) => {
    backToSpace.current = false;
    setViewState(v);
    try {
      sessionStorage.setItem(VIEW_KEY, v);
    } catch {
      /* ignore */
    }
  }, []);

  const goBack = useCallback(() => {
    if (document.querySelector('[role="dialog"]')) return;
    if (view === "space") nav.step(-1);
    else if (backToSpace.current) setView("space");
  }, [nav.step, setView, view]);
  const goForward = useCallback(() => {
    if (view === "space" && !document.querySelector('[role="dialog"]')) nav.step(1);
  }, [nav.step, view]);
  useMouseNav(goBack, goForward);

  const hotkeys = useMemo(() => {
    const map: Record<string, () => void> = {
      "ctrl+f": () => {
        setView("search");
        setTimeout(focusSearch);
      },
      f5: search.refresh,
      "ctrl+shift+s": () => (document.querySelector('[role="dialog"]') ? false : setView(view === "space" ? "search" : "space")),
      "ctrl+shift+d": () => (document.querySelector('[role="dialog"]') ? false : setView(view === "clean" ? "search" : "clean")),
      "ctrl+shift+o": () => (document.querySelector('[role="dialog"]') ? false : setView("overview")),
      "alt+arrowleft": goBack,
      "alt+arrowright": goForward,
    };
    if (view === "search") SORT_KEYS.forEach((k, i) => (map[`ctrl+${i + 1}`] = () => onSort(k)));
    return map;
  }, [goBack, goForward, onSort, search.refresh, setView, view]);
  useHotkeys(hotkeys);

  const toggleCollapsed = () => {
    setCollapsed((c) => {
      try {
        localStorage.setItem(COLLAPSE_KEY, c ? "0" : "1");
      } catch {
        /* ignore */
      }
      return !c;
    });
  };

  const setText = (text: string) => setInput((s) => ({ ...s, text }));

  const applyFilter = (filter: Filter, exclusive?: string[]) => {
    setInput((s) => toggleFilter(s, filter, exclusive));
    inputRef.current?.focus();
  };

  const focusGrid = () => scrollerRef.current?.focus();

  if (service !== "connected") {
    return (
      <div className="app app-bare">
        <TitleBar />
        <main className="main-bare">
          <ServiceSetup state={service} />
          {/* also here: a newer version may be what fixes the service */}
          <UpdateButton update={appUpdate} />
        </main>
      </div>
    );
  }

  const hasQuery = query.trim() !== "";
  // Space view: the chosen drive, else the first one of this PC that is online.
  const spaceDrive =
    devices.find((d) => d.id === nav.spot.device) ??
    devices.find((d) => !remotePc.has(d.id) && d.state !== "offline") ??
    devices[0];

  const searchIn = (folder: string) => {
    setInput({ text: "", filters: [folderFilter(folder)] });
    setView("search");
    backToSpace.current = true;
    setTimeout(() => inputRef.current?.focus());
  };

  const isFilterOn = (token: string) => filterOn(input, token);
  // Errors are positioned in the composed query; the box shows only the typed end of it.
  const typedError = search.error && {
    ...search.error,
    position: Math.max(0, search.error.position - (query.length - input.text.length)),
  };

  return (
    <div className={`app${collapsed ? " is-collapsed" : ""}`}>
      <TitleBar center={<ViewSwitch view={view} onChange={setView} />} />
      <Sidebar
        devices={devices}
        progress={progress}
        peers={peers}
        hub={hub}
        isFilterOn={isFilterOn}
        collapsed={collapsed}
        onCollapse={toggleCollapsed}
        selectedDevice={view === "space" ? (spaceDrive?.id ?? null) : view === "clean" ? cleanDevice : undefined}
        onSelectDevice={(d) =>
          view === "clean" ? setCleanDevice((cur) => (cur === d.id ? null : d.id)) : d.id !== spaceDrive?.id && nav.openDrive(d.id)
        }
        onToggleDevice={(f) => applyFilter(f)}
        onAddShare={() => setShowShare(true)}
        onLinkPc={() => setShowLink(true)}
        onOpenSettings={() => setShowSettings(true)}
        onChanged={() => void refresh()}
        notify={notify}
      />
      {cleanOpened && (
        <CleanView
          active={view === "clean"}
          deviceId={cleanDevice}
          deviceName={devices.find((d) => d.id === cleanDevice)?.displayName ?? null}
          scanDeviceIds={scanDeviceIds}
          protectedPaths={settings.protectedPaths}
          onProtect={protectPath}
          onUnprotect={unprotectPath}
          notify={notify}
          openTab={cleanTab}
          ctl={cleanCtl}
        />
      )}
      {view === "clean" ? null : view === "overview" ? (
        <main className="main">
          <OverviewView
            drives={historyDrives}
            onOpenFolder={(device, path) => {
              const mount = devices.find((d) => d.id === device)?.lastMountPoint ?? "";
              const rest = path.toLowerCase().startsWith(mount.toLowerCase()) ? path.slice(mount.length) : path;
              nav.go(device, rest.split("\\").filter(Boolean));
              setView("space");
            }}
            onOpenClean={(tab) => {
              setCleanTab({ tab });
              setView("clean");
            }}
            onProtect={protectPath}
            clean={cleanCtl}
          />
        </main>
      ) : view === "space" ? (
        <main className="main">
          {spaceDrive ? (
            <SpaceView
              device={spaceDrive}
              segs={nav.spot.device === spaceDrive.id ? nav.spot.segs : NO_SEGS}
              tab={spaceTab}
              onTab={setSpaceTab}
              onGo={nav.go}
              onReplace={nav.replace}
              remotePc={remotePc.get(spaceDrive.id)}
              scanned={progress[spaceDrive.id]}
              notify={notify}
              onSearchIn={searchIn}
            />
          ) : (
            <div className="space-empty">
              <p className="space-empty-title">No drives yet</p>
            </div>
          )}
        </main>
      ) : (
      <main className="main">
        <div className="main-head">
          <SearchBar value={input.text} onChange={setText} error={typedError} inputRef={inputRef} onArrowDown={focusGrid} />
          <FilterChips filters={input.filters} isOn={isFilterOn} onToggle={applyFilter} />
        </div>
        <div className="main-body">
          {!hasQuery ? (
            <EmptyStart
              totalEntries={status?.totalEntries ?? 0}
              devices={devices.length}
              onPick={(q) => {
                setText(q);
                inputRef.current?.focus();
              }}
            />
          ) : search.active && search.total === 0 && !search.error ? (
            <EmptyNone query={input.text.trim() || input.filters.map((f) => f.label).join(", ")} />
          ) : search.active ? (
            <ResultsTable
              searchId={search.searchId}
              total={search.total}
              query={query}
              sort={sort}
              descending={descending}
              onSort={onSort}
              notify={notify}
              scrollerRef={scrollerRef}
              onStale={search.refresh}
              remotePc={remotePc}
            />
          ) : null}
        </div>
      </main>
      )}
      <StatusBar
        total={view === "search" && hasQuery && search.active ? search.total : null}
        elapsedMs={search.elapsedMs}
        loading={search.loading}
        stale={view === "search" && hasQuery && search.active && search.stale}
        onRefresh={search.refresh}
        status={status}
        devices={devices}
        progress={progress}
        peers={peers}
        hub={hub}
        update={<UpdateButton update={appUpdate} />}
      />

      {toast && (
        <div className="toast" role="status">
          {toast}
        </div>
      )}
      {showShare && <AddShareDialog onClose={() => setShowShare(false)} onAdded={(n) => notify(`Added ${n}`)} />}
      {showSettings && (
        <SettingsPanel
          settings={settings}
          version={status?.serviceVersion}
          peers={peers}
          hub={hub}
          problem={settingsProblem}
          onChange={(patch) => void update(patch).catch((e: unknown) => notify(errText(e)))}
          onSharing={(on) => void api.setSharing(on).catch((e: unknown) => notify(errText(e)))}
          onLinkPc={() => setShowLink(true)}
          onUnlinkHub={(done) =>
            void api.unlinkHub().then(
              () => done && notify(done),
              (e: unknown) => notify(errText(e)),
            )
          }
          onClose={() => setShowSettings(false)}
        />
      )}
      {showLink && <LinkPcDialog peers={peers} onClose={() => setShowLink(false)} onLinked={(n) => notify(`Linked with ${n}`)} />}
    </div>
  );
}
