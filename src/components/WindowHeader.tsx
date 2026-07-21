import React from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { showSettings } from "../api/hud";
import i18n from "../i18n";

const buttonClass =
  "flex h-5 w-5 items-center justify-center rounded p-0 text-xs leading-none";

export function WindowHeader(): React.ReactElement {
  // Explicit startDragging on mousedown: the data-tauri-drag-region attribute
  // proved unreliable here, so we drive the drag directly (uses the
  // core:window:allow-start-dragging permission).
  const handleDragStart = (event: React.MouseEvent): void => {
    if (event.button !== 0) return;
    void getCurrentWindow().startDragging();
  };

  return (
    <header className="flex items-center h-6 px-1">
      <div
        onMouseDown={handleDragStart}
        className="flex-1 self-stretch select-none cursor-grab"
      />
      <div className="flex items-center gap-0.5">
        <button
          aria-label={i18n.t("settings.title")}
          title={i18n.t("settings.title")}
          data-testid="settings-button"
          className={buttonClass}
          onClick={() => void showSettings()}
        >
          &#9881;
        </button>
        <button
          aria-label="Minimize"
          className={buttonClass}
          onClick={() => void getCurrentWindow().minimize()}
        >
          &#x2013;
        </button>
        <button
          aria-label="Close"
          className={buttonClass}
          onClick={() => void getCurrentWindow().hide()}
        >
          ✕
        </button>
      </div>
    </header>
  );
}
