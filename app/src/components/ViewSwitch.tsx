import { Segmented } from "./Segmented";

export type View = "overview" | "search" | "space" | "clean";

const VIEWS: { id: View; label: string; hint: string }[] = [
  { id: "overview", label: "Overview", hint: "How your drives fill up over time (Ctrl+Shift+O)" },
  { id: "search", label: "Search", hint: "Find files by name (Ctrl+F)" },
  { id: "space", label: "Space", hint: "See what fills each drive (Ctrl+Shift+S)" },
  { id: "clean", label: "Decimator", hint: "Cleans up files (Ctrl+Shift+D)" },
];

/** The title bar's switch between the views. */
export function ViewSwitch({ view, onChange }: { view: View; onChange: (v: View) => void }) {
  return <Segmented items={VIEWS} value={view} onChange={onChange} label="View" kind="radio" className="view-switch" />;
}
