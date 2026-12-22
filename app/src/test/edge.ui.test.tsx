// Odd inputs through the UI: a failing call, a selection bigger than what is loaded, a page that fails once.
import { act, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { ReactNode } from "react";
import { App } from "../App";
import { ApiContext } from "../api/context";
import { createMockApi } from "../api/mock";
import type { ResultRow, SeekApi } from "../api/types";
import { Mover } from "../components/overview/Mover";
import { ResultsTable } from "../components/ResultsTable";
import { useDevices } from "../hooks/useDevices";
import { useRows } from "../hooks/useRows";
import type { Device, SeekEvent, Status } from "../api/types";

const row = (i: number): ResultRow => ({
  name: `file${i}.txt`,
  folder: "C:\\data",
  fullPath: `C:\\data\\file${i}.txt`,
  size: i,
  modified: 1_700_000_000_000,
  created: 0,
  isDir: false,
  attrs: 0,
  deviceId: "dev-c",
  deviceName: "C:",
  online: true,
});

const wrap = (api: SeekApi) => ({ children }: { children: ReactNode }) => <ApiContext.Provider value={api}>{children}</ApiContext.Provider>;

describe("Overview with one drive that can't give its history", () => {
  beforeAll(() => {
    Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 900 });
  });
  it("still shows every drive, and the others' history", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const drives = (await base.listDevices()).filter((d) => d.kind !== "network");
    const broken = drives.find((d) => d.id === "dev-c")!;
    const api: SeekApi = {
      ...base,
      historyGet: (id, from) => (id === broken.id ? Promise.reject(new Error("history file is damaged")) : base.historyGet(id, from)),
    };
    render(<App api={api} />);
    await waitFor(() => expect(document.querySelectorAll(".ov-tab").length).toBeGreaterThan(1));
    const names = [...document.querySelectorAll(".ov-tab-name")].map((e) => e.textContent);
    expect(names).toContain(broken.displayName);
    expect(document.body.textContent).not.toMatch(/NaN|undefined|Infinity/);
  });
});

describe("Selecting more rows than are loaded", () => {
  it("copies the path of every selected row, not only the pages that happened to be on screen", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const total = 1000;
    const base = createMockApi();
    const api: SeekApi = {
      ...base,
      fetchRows: async (_id, offset, limit) => Array.from({ length: Math.max(0, Math.min(limit, total - offset)) }, (_, k) => row(offset + k)),
    };
    const notify = vi.fn();
    render(
      <ApiContext.Provider value={api}>
        <ResultsTable searchId={1} total={total} query="" sort="name" descending={false} onSort={() => {}} notify={notify} />
      </ApiContext.Provider>,
    );
    const grid = await screen.findByRole("grid");
    await screen.findByText("file0.txt");
    fireEvent.keyDown(grid, { key: "a", ctrlKey: true });
    fireEvent.keyDown(grid, { key: "c", ctrlKey: true });
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    const text = (writeText.mock.calls[0] as unknown as [string])[0];
    expect(text.split("\n")).toHaveLength(total);
    expect(text.split("\n")[total - 1]).toBe(`C:\\data\\file${total - 1}.txt`);
    expect(notify).toHaveBeenCalledWith(`${total} paths copied`);
  });
});

describe("A page of rows that fails to load", () => {
  afterEach(() => vi.useRealTimers());
  it("is asked for again, instead of staying a grey skeleton until the user scrolls away and back", async () => {
    vi.useFakeTimers();
    let calls = 0;
    const api: SeekApi = {
      ...createMockApi(),
      fetchRows: async (_id, offset) => {
        if (++calls === 1) throw new Error("pipe closed");
        return [row(offset)];
      },
    };
    const { result } = renderHook(() => useRows(7), { wrapper: wrap(api) });
    act(() => result.current.ensure(0, 0));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5000);
    });
    expect(calls).toBe(2);
    expect(result.current.getRow(0)?.name).toBe("file0.txt");
  });

  it("stops asking after a few tries", async () => {
    vi.useFakeTimers();
    let calls = 0;
    const api: SeekApi = {
      ...createMockApi(),
      fetchRows: async () => {
        calls++;
        throw new Error("pipe closed");
      },
    };
    const { result } = renderHook(() => useRows(7), { wrapper: wrap(api) });
    act(() => result.current.ensure(0, 0));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(60_000);
    });
    expect(calls).toBe(4);
  });
});

describe("Where it went, after files were moved out of a folder", () => {
  it("looks inside the folder again when its number changed, instead of showing the answer from before", async () => {
    let size = 3 * 1024;
    const api: SeekApi = {
      ...createMockApi(),
      historyInside: async () => [[`C:\\Users\\me\\Downloads\\Big`, size]],
    };
    const props = { deviceId: "dev-edge-inside", path: "C:\\Users\\me\\Downloads", color: "red", from: 0, to: DAY_MS, startOpen: true, onOpenFolder: () => {} };
    const ui = (delta: number) => (
      <ApiContext.Provider value={api}>
        <Mover {...props} delta={delta} />
      </ApiContext.Provider>
    );
    const { rerender } = render(ui(100));
    expect(await screen.findByText("+3 KB")).toBeInTheDocument();
    size = 1024; // the files were moved to the Recycle Bin: the day is read again
    rerender(ui(40));
    expect(await screen.findByText("+1 KB")).toBeInTheDocument();
  });
});
const DAY_MS = 86_400_000;

describe("Two device refreshes that answer out of order", () => {
  it("keeps the newer list when the older answer arrives last", async () => {
    const base = createMockApi();
    const [d0] = await base.listDevices();
    const old: Device = { ...d0!, displayName: "Old name" };
    const fresh: Device = { ...d0!, displayName: "New name" };
    const status = await base.status();
    const answers: ((d: Device[]) => void)[] = [];
    let listener: (e: SeekEvent) => void = () => {};
    const api: SeekApi = {
      ...base,
      listDevices: () => new Promise<Device[]>((res) => answers.push(res)),
      status: async (): Promise<Status> => status,
      onEvent: (cb) => {
        listener = cb;
        return () => {};
      },
    };
    const { result } = renderHook(() => useDevices(), { wrapper: wrap(api) });
    await waitFor(() => expect(answers.length).toBe(1)); // the first load
    await act(async () => answers[0]!([old]));
    act(() => listener({ type: "devicesChanged" })); // asks #2 (the old name)
    act(() => listener({ type: "devicesChanged" })); // asks #3 (after the rename)
    await waitFor(() => expect(answers.length).toBe(3));
    await act(async () => answers[2]!([fresh]));
    await act(async () => answers[1]!([old])); // the older question answers last
    expect(result.current.devices[0]?.displayName).toBe("New name");
  });
});
