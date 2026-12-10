/// <reference types="vite/client" />
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { isTauri } from "./api";
import "@fontsource-variable/inter/opsz.css";
import "./styles/tokens.css";
import "./styles/app.css";
import "./styles/space.css";
import "./styles/clean.css";
import "./styles/overview.css";

if (isTauri()) document.documentElement.classList.add("mica");

// In the installed app the window is not a web page: no browser menu (Back, Refresh, Print) on right-click, and no
// reload or print keys, which would restart the whole window. Text fields and selected text keep Cut, Copy, Paste.
if (isTauri() && import.meta.env.PROD) {
  document.addEventListener("contextmenu", (e) => {
    const t = e.target as HTMLElement | null;
    const editable = t?.closest("input, textarea, [contenteditable='true']");
    if (!editable && !window.getSelection()?.toString()) e.preventDefault();
  });
  document.addEventListener("keydown", (e) => {
    const k = e.key.toLowerCase();
    if (e.key === "F5" || ((e.ctrlKey || e.metaKey) && (k === "r" || k === "p"))) e.preventDefault();
  });
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
