import React from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { setControlsLocked, showSettings } from "../api/hud";
import i18n from "../i18n";

const buttonClass =
  "flex h-5 w-5 items-center justify-center rounded p-0 text-xs leading-none";

export function WindowHeader(): React.ReactElement {
  const [locked, setLocked] = React.useState(false);
  React.useEffect(() => {
    let unlisten: (() => void) | undefined;
    void listen("controls-unlocked", () => setLocked(false)).then((dispose) => {
      unlisten = dispose;
    });
    return () => unlisten?.();
  }, []);
  // A click-through window can retain the browser's previous :hover state.
  // Mark the document so transient overlays (notably reset-time details) are
  // forcibly hidden as soon as controls are locked.
  React.useEffect(() => {
    document.documentElement.classList.toggle("controls-locked", locked);
    return () => document.documentElement.classList.remove("controls-locked");
  }, [locked]);
  // Explicit startDragging on mousedown: the data-tauri-drag-region attribute
  // proved unreliable here, so we drive the drag directly (uses the
  // core:window:allow-start-dragging permission).
  const handleDragStart = (event: React.MouseEvent): void => {
    if (locked || event.button !== 0) return;
    document.dispatchEvent(new Event("hud-window-drag-start"));
    void getCurrentWindow().startDragging().finally(() => {
      document.dispatchEvent(new Event("hud-window-drag-end"));
    });
  };

  // In locked mode the entire window is click-through, so the pin cannot be
  // clicked from inside the HUD. The tray's "Unlock controls" action emits
  // controls-unlocked and restores this header.
  if (locked) return <></>;

  return (
    <header className="flex items-center h-6 px-1.5">
      <div
        onMouseDown={handleDragStart}
        className={`flex flex-1 items-center gap-1.5 self-stretch select-none ${locked ? "cursor-default" : "cursor-grab"}`}
      >
        <span className="brand-dot h-2 w-2 rounded-full" />
        <span className="text-[10px] font-medium tracking-wide text-[var(--widget-text-dim)]">
          AI Agent HUD
        </span>
      </div>
      <div className="flex items-center gap-0.5">
        <button
          aria-label={locked ? "Unlock controls" : "Lock controls"}
          title={locked ? "Unlock controls" : "Lock controls"}
          data-testid="lock-button"
          aria-pressed={locked}
          className={buttonClass}
          onClick={() => {
            setLocked((value) => {
              const next = !value;
              void setControlsLocked(next);
              return next;
            });
          }}
        >
          {locked ? "📌" : "📍"}
        </button>
        <button
          aria-label={i18n.t("settings.title")}
          title={i18n.t("settings.title")}
          data-testid="settings-button"
          className={buttonClass}
          onClick={() => { if (!locked) void showSettings(); }}
        >
          &#9881;
        </button>
        <button
          aria-label="Minimize"
          className={buttonClass}
          onClick={() => { if (!locked) void getCurrentWindow().minimize(); }}
        >
          &#x2013;
        </button>
        <button
          aria-label="Close"
          className={buttonClass}
          onClick={() => { if (!locked) void getCurrentWindow().hide(); }}
        >
          ✕
        </button>
      </div>
    </header>
  );
}
