import { useEffect } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { LogicalSize } from "@tauri-apps/api/dpi";

/**
 * Keeps the OS window sized to the rendered content and reveals it once.
 *
 * The window is created hidden with no fixed size (see tauri.conf.json). Without
 * this hook the OS gives it a large default frame, leaving a big transparent
 * dead-zone around the small widget content — which on Windows also swallows
 * mouse input. We measure #root and shrink the window to hug it, then show and
 * focus the window after the first frame to avoid a WebView2 black flash and to
 * ensure it comes to the foreground without needing a tray click.
 */
export function useWindowChrome(): void {
  useEffect(() => {
    const root = document.getElementById("root");
    if (!root) return;

    const win = getCurrentWindow();
    let shown = false;
    let lastW = 0;
    let lastH = 0;
    let dragging = false;
    let resizing = false;
    let applyQueued = false;

    const apply = (): void => {
      // The initial loading row is intentionally shorter than the real HUD.
      // Keep the native window hidden until bootstrap has rendered real content
      // so that height can never become stuck at the loading measurement.
      if (root.querySelector('[data-testid="widget-loading"]')) return;
      if (dragging || resizing) {
        applyQueued = true;
        return;
      }
      const width = Math.max(1, Math.ceil(root.offsetWidth));
      const height = Math.max(1, Math.ceil(root.offsetHeight));
      if (width === lastW && height === lastH) return;
      resizing = true;
      void win.setSize(new LogicalSize(width, height))
        .then(() => {
          // Record the size only after the native operation succeeds. Windows
          // may reject/ignore resizing while its move loop is active.
          lastW = width;
          lastH = height;
          if (!shown) {
            shown = true;
            void win.show().then(() => win.setFocus());
          }
        })
        .catch(() => {
          applyQueued = true;
        })
        .finally(() => {
          resizing = false;
          if (applyQueued && !dragging) {
            applyQueued = false;
            requestAnimationFrame(apply);
          }
        });
    };

    const handleDragStart = (): void => {
      dragging = true;
    };
    const handleDragEnd = (): void => {
      dragging = false;
      // Force a native resize even when the desired DOM dimensions equal the
      // last attempted dimensions from immediately before the drag.
      lastW = 0;
      lastH = 0;
      applyQueued = false;
      requestAnimationFrame(apply);
    };

    const observer = new ResizeObserver(() => apply());
    observer.observe(root);
    document.addEventListener("hud-window-drag-start", handleDragStart);
    document.addEventListener("hud-window-drag-end", handleDragEnd);
    // Measure after the first paint so layout (and web fonts) have settled.
    requestAnimationFrame(apply);

    return () => {
      observer.disconnect();
      document.removeEventListener("hud-window-drag-start", handleDragStart);
      document.removeEventListener("hud-window-drag-end", handleDragEnd);
    };
  }, []);
}
