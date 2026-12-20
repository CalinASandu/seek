import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { createMockApi } from "../api/mock";
import type { SeekApi } from "../api/types";

const makeApi = (over: Partial<SeekApi> = {}, state: "connected" | "error" = "connected"): SeekApi => ({
  ...createMockApi({ rowCount: 100, latency: [0, 0], state }),
  ...over,
});

describe("updates", () => {
  it("shows nothing when Seek is up to date, and nothing when the check fails", async () => {
    const updateCheck = vi.fn().mockRejectedValue(new Error("offline"));
    for (const api of [makeApi(), makeApi({ updateCheck })]) {
      const { unmount } = render(<App api={api} />);
      await screen.findByText("Ready");
      expect(screen.queryByText(/is available|Update failed/)).toBeNull();
      unmount();
    }
    expect(updateCheck).toHaveBeenCalled();
  });

  it("installs only on click, shows the download, and can be tried again after a failure", async () => {
    let fail: (e: Error) => void = () => undefined;
    const updateInstall = vi.fn((onProgress: (p: number) => void) => {
      onProgress(40);
      return new Promise<void>((_, reject) => (fail = reject));
    });
    render(<App api={makeApi({ updateCheck: async () => "9.9.9", updateInstall })} />);
    const offer = await screen.findByRole("button", { name: "Seek 9.9.9 is available · Restart to update" });
    expect(updateInstall).not.toHaveBeenCalled();
    fireEvent.click(offer);
    expect(await screen.findByRole("button", { name: "Downloading Seek 9.9.9… 40%" })).toBeDisabled();
    fail(new Error("declined"));
    const again = await screen.findByRole("button", { name: "Update failed · Try again" });
    expect(again).toHaveAttribute("title", "declined");
    fireEvent.click(again);
    await waitFor(() => expect(updateInstall).toHaveBeenCalledTimes(2));
  });

  it("is offered even when the service isn't responding", async () => {
    render(<App api={makeApi({ updateCheck: async () => "9.9.9" }, "error")} />);
    expect(await screen.findByRole("button", { name: /Seek 9\.9\.9 is available/ })).toBeEnabled();
  });
});
