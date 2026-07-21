import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Settings } from "./Settings";
import type { AppConfig, ProviderSnapshot } from "../domain/provider";

const { mockUseHudContext, mockUpdateSettings } = vi.hoisted(() => ({
  mockUseHudContext: vi.fn(),
  mockUpdateSettings: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("../state/HudProvider", () => ({ useHudContext: mockUseHudContext }));
vi.mock("../api/hud", () => ({ updateSettings: mockUpdateSettings }));
vi.mock("../i18n", () => ({ default: { t: (key: string) => key } }));

function makeReadyState() {
  const config: AppConfig = {
    schema_version: 1,
    refresh_interval_secs: 20,
    opacity_percent: 80,
    theme: "system",
    language: "system",
    always_on_top: false,
    first_run_state: "completed",
    claude_consent_state: "accepted",
    provider_preferences: [],
  };
  const snapshots: Record<string, ProviderSnapshot> = {
    claude: {
      provider_id: "claude",
      display_name: "Claude",
      detected: true,
      enabled: true,
      version: null,
      status: "ready",
      limits: [],
      observed_at: null,
      collected_at: null,
      diagnostic_code: null,
    },
  };
  return { hudState: { phase: "ready" as const, config, snapshots, claudeIntegration: { installed: false } } };
}

afterEach(() => cleanup());

beforeEach(() => {
  mockUpdateSettings.mockResolvedValue(undefined);
});

describe("Settings", () => {
  it("renders settings form in ready state", () => {
    mockUseHudContext.mockReturnValue(makeReadyState());
    const onClose = vi.fn();
    render(<Settings onClose={onClose} />);
    expect(screen.getByTestId("settings")).toBeInTheDocument();
    expect(screen.getByTestId("opacity-input")).toBeInTheDocument();
    expect(screen.getByTestId("save-button")).toBeInTheDocument();
  });

  it("save calls updateSettings and then onClose", async () => {
    mockUseHudContext.mockReturnValue(makeReadyState());
    const onClose = vi.fn();
    const user = userEvent.setup();
    render(<Settings onClose={onClose} />);
    await user.click(screen.getByTestId("save-button"));
    expect(mockUpdateSettings).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
  });
});
