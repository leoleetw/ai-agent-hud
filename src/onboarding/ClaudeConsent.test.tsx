import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { ClaudeConsent } from "./ClaudeConsent";
import type { AppConfig } from "../domain/provider";

const { mockUpdateSettings, mockInstallClaudeCollector, mockRefreshBootstrap } = vi.hoisted(() => ({
  mockUpdateSettings: vi.fn().mockResolvedValue(undefined),
  mockInstallClaudeCollector: vi.fn().mockResolvedValue("installed"),
  mockRefreshBootstrap: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("../api/hud", () => ({
  updateSettings: mockUpdateSettings,
  installClaudeCollector: mockInstallClaudeCollector,
}));
vi.mock("../i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("../state/HudProvider", () => ({
  useHudContext: () => ({ refreshBootstrap: mockRefreshBootstrap }),
}));

function makeConfig(): AppConfig {
  return {
    schema_version: 1,
    refresh_interval_secs: 20,
    opacity_percent: 92,
    theme: "system",
    language: "system",
    always_on_top: true,
    first_run_state: "pending",
    claude_consent_state: "not_asked",
    provider_preferences: [],
  };
}

describe("ClaudeConsent", () => {
  afterEach(() => cleanup());
  it("renders consent UI", () => {
    render(<ClaudeConsent config={makeConfig()} />);
    expect(screen.getByTestId("claude-consent")).toBeInTheDocument();
    expect(screen.getByTestId("accept-button")).toBeInTheDocument();
    expect(screen.getByTestId("decline-button")).toBeInTheDocument();
  });

  it("decline calls updateSettings with declined state", async () => {
    const user = userEvent.setup();
    render(<ClaudeConsent config={makeConfig()} />);
    await user.click(screen.getByTestId("decline-button"));
    expect(mockUpdateSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        claude_consent_state: "declined",
        first_run_state: "completed",
      }),
    );
  });
});
