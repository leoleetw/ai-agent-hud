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

    const apply = (): void => {
      const width = Math.max(1, Math.ceil(root.offsetWidth));
      const height = Math.max(1, Math.ceil(root.offsetHeight));
      if (width === lastW && height === lastH) return;
      lastW = width;
      lastH = height;
      void win.setSize(new LogicalSize(width, height)).then(() => {
        if (!shown) {
          shown = true;
          void win.show().then(() => win.setFocus());
        }
      });
    };

    const observer = new ResizeObserver(() => apply());
    observer.observe(root);
    // Measure after the first paint so layout (and web fonts) have settled.
    requestAnimationFrame(apply);

    return () => observer.disconnect();
  }, []);
}
