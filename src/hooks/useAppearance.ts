import { useEffect } from "react";
import type { AppConfig } from "../domain/provider";

export function useAppearance(config: AppConfig | undefined): void {
  useEffect(() => {
    if (config === undefined) {
      return;
    }

    const root = document.documentElement;
    root.dataset.theme = config.theme;
    root.style.setProperty(
      "--widget-opacity",
      String(config.opacity_percent / 100),
    );
  }, [config]);
}
