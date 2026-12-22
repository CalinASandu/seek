import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { createMockApi } from "../api/mock";
import type { CleanEvent, SeekApi, Suggestions } from "../api/types";
import { suggestionsTotal } from "../lib/clean";
import { formatSize } from "../lib/format";

function makeApi(over: Partial<SeekApi> = {}): SeekApi {
  return { ...createMockApi({ rowCount: 200, latency: [0, 0], state: "connected" }), ...over };
}

async function openSuggestions(api: SeekApi) {
  const user = userEvent.setup();
  render(<App api={api} />);
  await user.click(await screen.findByRole("radio", { name: "Decimator" }));
  await screen.findByRole("region", { name: "Builds up by itself" });
  return user;
}

describe("Suggestions", () => {
  it("opens first and shows the sections in order, with the shared total in the head", async () => {
    const api = makeApi();
    await openSuggestions(api);
    expect(screen.getByRole("tab", { name: "Suggestions" })).toHaveAttribute("aria-selected", "true");
    const titles = screen.getAllByRole("region").map((r) => r.getAttribute("aria-labelledby"));
    expect(titles).toEqual(["sg-builds-up-by-itself", "sg-looks-like-a-cache", "sg-you-may-have-forgotten", "sg-windows"]);
    const data = await api.cleanSuggestions();
    expect(screen.getByText(formatSize(suggestionsTotal(data)), { selector: ".clean-figure" })).toBeInTheDocument();
    // nothing is picked for the user
    expect(screen.queryAllByRole("checkbox", { checked: true })).toHaveLength(0);
    expect(document.body.textContent).not.toMatch(/NaN|undefined/);
  });

  it("turning a switch saves auto-clean for that kind", async () => {
    const base = makeApi();
    const autocleanSet = vi.fn(base.autocleanSet);
    const user = await openSuggestions({ ...base, autocleanSet });
    const shader = within(screen.getByRole("region", { name: "Builds up by itself" }))
      .getAllByRole("switch")
      .find((s) => s.getAttribute("title") === "Auto-clean graphics shader caches")!;
    expect(shader).toHaveAttribute("aria-checked", "false");
    await user.click(shader);
    await waitFor(() => expect(autocleanSet).toHaveBeenCalledWith(expect.arrayContaining(["shader-caches"]), 14));
    await waitFor(() => expect(shader).toHaveAttribute("aria-checked", "true"));
  });

  it("an admin kind has no switch and its review says it is deleted for good", async () => {
    const user = await openSuggestions(makeApi());
    const region = screen.getByRole("region", { name: "Builds up by itself" });
    const row = within(region).getByText("Windows Update downloads").closest("li")!;
    expect(within(row).queryByRole("switch")).toBeNull();
    expect(within(region).getByText(/Deleted for good, not to the Recycle Bin/)).toBeInTheDocument();
    await user.click(within(row).getByRole("button", { name: "Review Windows Update downloads" }));
    const dialog = await screen.findByRole("dialog", { name: /Delete .* for good\?/ });
    expect(within(dialog).getAllByText("Deleted for good, not to the Recycle Bin").length).toBeGreaterThan(0);
    expect(within(dialog).getByRole("button", { name: /^Delete / })).toBeInTheDocument();
  });

  it("a cache is deleted for good: its review says so and asks for no admin", async () => {
    const user = await openSuggestions(makeApi());
    const region = screen.getByRole("region", { name: "Looks like a cache" });
    expect(within(region).getByText(/Deleted for good, not to the Recycle Bin/)).toBeInTheDocument();
    const row = within(region).getAllByRole("listitem")[0]!;
    await user.click(within(row).getByRole("checkbox"));
    await user.click(screen.getByRole("button", { name: "Review…" }));
    const dialog = await screen.findByRole("dialog", { name: /Delete 1 item for good\?/ });
    expect(within(dialog).getByText(/Apps and Windows make these again/)).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Delete 1 item" })).toBeInTheDocument();
  });

  it("a cache a program holds open is partly deleted, and the result says what stayed and who holds it", async () => {
    const base = makeApi();
    const kept = "12 files (40 MB) stayed: Blender MCP (mcp-for-blender.exe) is using them. Close it and remove the rest again.";
    const cleanCommit: SeekApi["cleanCommit"] = async (token, ids) => {
      const r = await base.cleanCommit(token, ids);
      return { ...r, items: r.items.map((i) => ({ ...i, outcome: { kind: "deleted" as const, kept } })) };
    };
    const user = await openSuggestions({ ...base, cleanCommit });
    const row = within(screen.getByRole("region", { name: "Looks like a cache" })).getAllByRole("listitem")[0]!;
    await user.click(within(row).getByRole("checkbox"));
    await user.click(screen.getByRole("button", { name: "Review…" }));
    const dialog = await screen.findByRole("dialog", { name: /Delete 1 item for good\?/ });
    await user.click(within(dialog).getByRole("button", { name: "Delete 1 item" }));
    const list = await within(dialog).findByRole("list", { name: "Left in place" });
    expect(within(list).getByText(kept)).toBeInTheDocument();
  });

  it("removing shows a progress bar with what is going now, and a duplicate scan ignores it", async () => {
    const base = makeApi();
    let send: ((e: CleanEvent) => void) | null = null;
    let finish: (() => void) | null = null;
    const onCleanEvent: SeekApi["onCleanEvent"] = (cb) => {
      const off = base.onCleanEvent(cb);
      const prev = send;
      send = (e) => (prev?.(e), cb(e));
      return off;
    };
    const cleanCommit: SeekApi["cleanCommit"] = async (token, ids) => {
      await new Promise<void>((r) => (finish = r));
      return base.cleanCommit(token, ids);
    };
    const user = await openSuggestions({ ...base, onCleanEvent, cleanCommit });
    const row = within(screen.getByRole("region", { name: "Looks like a cache" })).getAllByRole("listitem")[0]!;
    await user.click(within(row).getByRole("checkbox"));
    await user.click(screen.getByRole("button", { name: "Review…" }));
    const dialog = await screen.findByRole("dialog", { name: /Delete 1 item for good\?/ });
    await user.click(within(dialog).getByRole("button", { name: "Delete 1 item" }));
    act(() => send!({ type: "removing", done: 0, total: 1, doneBytes: 12 * 1024 ** 3, totalBytes: 30 * 1024 ** 3, current: "C:\\Users\\me\\AppData\\Local\\uv\\cache" }));
    const bar = await within(dialog).findByRole("progressbar", { name: "Removing" });
    expect(bar).toHaveAttribute("aria-valuenow", "40");
    expect(within(dialog).getByText("12 GB of 30 GB")).toBeInTheDocument();
    expect(bar.parentElement!.textContent).toContain("cache");
    expect(screen.queryByText("Scan finished")).toBeNull();
    act(() => finish!());
    await waitFor(() => expect(within(dialog).queryByRole("progressbar")).toBeNull());
  });

  it("a game opens the uninstall flow, not a folder review", async () => {
    const base = makeApi();
    const cleanPrepare = vi.fn(base.cleanPrepare);
    const user = await openSuggestions({ ...base, cleanPrepare });
    await user.click(screen.getByRole("button", { name: "Uninstall Cyberpunk 2077" }));
    expect(await screen.findByRole("dialog", { name: /Cyberpunk 2077/ })).toBeInTheDocument();
    expect(cleanPrepare).not.toHaveBeenCalled();
  });

  it("a kind with 0 bytes is not shown", async () => {
    const base = makeApi();
    const cleanSuggestions = async (): Promise<Suggestions> => {
      const s = await base.cleanSuggestions();
      return { ...s, creep: s.creep.map((k) => (k.kind === "temp" ? { ...k, size: 0, items: [], ids: [] } : k)) };
    };
    await openSuggestions({ ...base, cleanSuggestions });
    const region = screen.getByRole("region", { name: "Builds up by itself" });
    expect(within(region).queryByText("Temporary files")).toBeNull();
    expect(within(region).getByText("Browser caches")).toBeInTheDocument();
  });

  it("picked forgotten files go to one review by their suggestion ids", async () => {
    const base = makeApi();
    const cleanPrepare = vi.fn(base.cleanPrepare);
    const user = await openSuggestions({ ...base, cleanPrepare });
    await user.click(screen.getByRole("checkbox", { name: /Select C:\\Users\\Calin\\Downloads\\Win11/ }));
    await user.click(screen.getByRole("button", { name: "Review…" }));
    const dialog = await screen.findByRole("dialog", { name: /Move 1 .* to the Recycle Bin\?/ });
    expect(cleanPrepare).toHaveBeenCalledWith({ kind: "suggestions", ids: [expect.any(Number)] });
    expect(within(dialog).getAllByText(/Win11_23H2/).length).toBeGreaterThan(0);
  });
});

describe("Smart suggestions in the Overview and Settings", () => {
  it("the Overview row shows the same total as the tab and opens it", async () => {
    sessionStorage.clear();
    const api = createMockApi();
    const user = userEvent.setup();
    render(<App api={api} />);
    const total = formatSize(suggestionsTotal(await api.cleanSuggestions()));
    const row = await screen.findByRole("button", { name: /Smart suggestions/ }, { timeout: 4000 });
    await waitFor(() => expect(row).toHaveTextContent(total));
    // the mock's auto-clean moved 2.1 GB three days ago, still in the bin, and emptied 1.4 GB
    await waitFor(() => expect(row).toHaveTextContent("Auto-clean cleaned 3.5 GB this month, 2.1 GB in the Recycle Bin, emptied after 14 days"));
    await user.click(row);
    expect(await screen.findByRole("tab", { name: "Suggestions" })).toHaveAttribute("aria-selected", "true");
    await waitFor(() => expect(screen.getByText(total, { selector: ".clean-figure" })).toBeInTheDocument());
  });

  it("the bin part shows only while auto-clean items are in the bin", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const cleanHistory = async () => (await base.cleanHistory()).map((e) => (e.run ? { ...e, deleted: true } : e));
    render(<App api={{ ...base, cleanHistory }} />);
    const row = await screen.findByRole("button", { name: /Smart suggestions/ }, { timeout: 4000 });
    await waitFor(() => expect(row).toHaveTextContent("Auto-clean cleaned 3.5 GB this month"));
    expect(row).not.toHaveTextContent("Recycle Bin");
  });

  it("Settings lists the switches and says auto-clean needs Seek running only when it doesn't start with Windows", async () => {
    const base = makeApi();
    const autocleanSet = vi.fn(base.autocleanSet);
    const user = userEvent.setup();
    render(<App api={{ ...base, autocleanSet }} />);
    await user.click(await screen.findByRole("button", { name: "Settings" }));
    const panel = await screen.findByRole("dialog", { name: "Settings" });
    const auto = await within(panel).findByRole("region", { name: "Auto-clean" }).catch(() => within(panel).getByText("Auto-clean").closest("section")!);
    expect(within(auto).getByRole("switch", { name: "Temporary files" })).toHaveAttribute("aria-checked", "true");
    expect(within(auto).queryByText("Auto-clean only runs while Seek runs.")).toBeNull();
    expect(within(auto).getByText(/deleted for good, not moved to the Recycle Bin/)).toBeInTheDocument();
    expect(within(auto).queryByLabelText(/Empty from the Recycle Bin/)).toBeNull();
    await user.click(within(auto).getByRole("switch", { name: "App caches" }));
    await waitFor(() => expect(autocleanSet).toHaveBeenCalledWith(["temp", "browser-caches", "app-caches"], 14));
    await user.click(within(panel).getByRole("switch", { name: "Start with Windows" }));
    expect(await within(auto).findByText("Auto-clean only runs while Seek runs.")).toBeInTheDocument();
    await user.click(within(auto).getByRole("button", { name: "Start with Windows" }));
    await waitFor(() => expect(within(auto).queryByText("Auto-clean only runs while Seek runs.")).toBeNull());
  });
});

describe("One suggestions listing for the window", () => {
  it("visiting the Overview doesn't build the list again, so the tab's Review still works", async () => {
    sessionStorage.clear();
    const base = createMockApi();
    const cleanSuggestions = vi.fn(base.cleanSuggestions);
    const cleanPrepare = vi.fn(base.cleanPrepare);
    const user = userEvent.setup();
    render(<App api={{ ...base, cleanSuggestions, cleanPrepare }} />);
    await screen.findByRole("button", { name: /Smart suggestions/ }, { timeout: 4000 });
    await user.click(screen.getByRole("radio", { name: "Decimator" }));
    await screen.findByRole("region", { name: "Builds up by itself" });
    await user.click(screen.getByRole("radio", { name: "Overview" }));
    await screen.findByRole("button", { name: /Smart suggestions/ }, { timeout: 4000 });
    await user.click(screen.getByRole("radio", { name: "Decimator" }));
    await user.click(await screen.findByRole("button", { name: "Review Browser caches" }));
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(cleanSuggestions).toHaveBeenCalledTimes(1);
  });
});

describe("Sizes agree", () => {
  it("a section's size leaves out what is probably still in use, as the total does", async () => {
    const base = makeApi();
    const cleanSuggestions = async (): Promise<Suggestions> => {
      const s = await base.cleanSuggestions();
      return { ...s, detected: s.detected.map((r, i) => (i === 1 ? { ...r, level: "probablyInUse" as const } : r)) };
    };
    await openSuggestions({ ...base, cleanSuggestions });
    const data = await cleanSuggestions();
    const head = document.getElementById("sg-looks-like-a-cache")!.parentElement!;
    expect(head).toHaveTextContent(formatSize(data.detected[0]!.size));
  });
});

describe("Select all", () => {
  it("ticks every kind and file you could remove at once, never one probably still in use, and reviews them together", async () => {
    const base = makeApi();
    const cleanSuggestions = async (): Promise<Suggestions> => {
      const s = await base.cleanSuggestions();
      return { ...s, detected: s.detected.map((r, i) => (i === 1 ? { ...r, level: "probablyInUse" as const } : r)) };
    };
    const cleanPrepare = vi.fn(base.cleanPrepare);
    const user = await openSuggestions({ ...base, cleanSuggestions, cleanPrepare });
    const data = await cleanSuggestions();
    const want = [...data.detected, ...data.forgotten].filter((r) => r.level !== "probablyInUse");
    const kinds = data.creep.filter((k) => k.size > 0);
    const total = kinds.reduce((s, k) => s + k.size, 0) + want.reduce((s, r) => s + r.size, 0);
    expect(screen.getByText(new RegExp(`you could remove, ${formatSize(total).replace(".", "\\.")}\\.`))).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Select all" }));
    expect(screen.getAllByRole("checkbox", { checked: true })).toHaveLength(kinds.length + want.length);
    expect(screen.getByRole("checkbox", { name: `Select ${kinds[0]!.name}` })).toBeChecked();
    expect(screen.getByRole("checkbox", { name: `Select ${data.detected[1]!.path}` })).not.toBeChecked();
    await user.click(screen.getByRole("button", { name: "Review…" }));
    await screen.findByRole("dialog");
    expect(cleanPrepare).toHaveBeenCalledWith({ kind: "suggestions", ids: [...kinds.flatMap((k) => k.ids), ...want.map((r) => r.id)] });
  });
});
