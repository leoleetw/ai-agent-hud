import { afterEach, describe, expect, it } from "vitest";
import { renderHook } from "@testing-library/react";
import type { AppConfig, Theme } from "../domain/provider";
import { useAppearance } from "./useAppearance";

function makeConfig(theme: Theme, opacityPercent = 67): AppConfig {
  return {
    schema_version: 1,
    refresh_interval_secs: 20,
    opacity_percent: opacityPercent,
    theme,
    language: "system",
    always_on_top: true,
    first_run_state: "pending",
    claude_consent_state: "not_asked",
    provider_preferences: [],
  };
}

afterEach(() => {
  delete document.documentElement.dataset.theme;
  document.documentElement.style.removeProperty("--widget-opacity");
});

describe("useAppearance", () => {
  it.each<Theme>(["system", "light", "dark", "oled"])(
    "sets the document theme to %s",
    (theme) => {
      const { unmount } = renderHook(() => useAppearance(makeConfig(theme)));

      expect(document.documentElement.dataset.theme).toBe(theme);

      unmount();
    },
  );

  it("converts opacity percent to the widget opacity CSS property", () => {
    const { unmount } = renderHook(() =>
      useAppearance(makeConfig("system", 67)),
    );

    expect(
      document.documentElement.style.getPropertyValue("--widget-opacity"),
    ).toBe("0.67");

    unmount();
  });

  it("updates theme and opacity when config changes", () => {
    const { rerender, unmount } = renderHook(
      ({ config }: { config: AppConfig }) => useAppearance(config),
      { initialProps: { config: makeConfig("dark", 92) } },
    );

    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(
      document.documentElement.style.getPropertyValue("--widget-opacity"),
    ).toBe("0.92");

    rerender({ config: makeConfig("oled", 45) });

    expect(document.documentElement.dataset.theme).toBe("oled");
    expect(
      document.documentElement.style.getPropertyValue("--widget-opacity"),
    ).toBe("0.45");

    unmount();
  });

  it("leaves the current appearance unchanged when config becomes undefined", () => {
    const { rerender } = renderHook(
      ({ config }: { config: AppConfig | undefined }) => useAppearance(config),
      {
        initialProps: {
          config: makeConfig("dark", 67) as AppConfig | undefined,
        },
      },
    );

    rerender({ config: undefined });

    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(
      document.documentElement.style.getPropertyValue("--widget-opacity"),
    ).toBe("0.67");
  });
});
