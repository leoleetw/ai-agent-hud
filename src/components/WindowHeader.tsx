import React from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";

export function WindowHeader(): React.ReactElement {
  return (
    <header className="flex items-center h-6 px-1">
      <div data-tauri-drag-region className="flex-1 select-none cursor-grab" />
      <div className="flex items-center gap-0.5">
        <button
          aria-label="Minimize"
          className="flex h-4 w-4 items-center justify-center rounded text-xs opacity-50 hover:opacity-100 focus:opacity-100"
          onClick={() => void getCurrentWindow().minimize()}
        >
          &#x2013;
        </button>
        <button
          aria-label="Close"
          className="flex h-4 w-4 items-center justify-center rounded text-xs opacity-50 hover:opacity-100 focus:opacity-100"
          onClick={() => void getCurrentWindow().hide()}
        >
          ✕
        </button>
      </div>
    </header>
  );
}
