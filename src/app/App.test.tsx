import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import App from "./App";

const { mockUseHudContext } = vi.hoisted(() => ({
  mockUseHudContext: vi.fn(),
}));

vi.mock("../state/HudProvider", () => ({ useHudContext: mockUseHudContext }));
vi.mock("../components/Widget", () => ({ Widget: () => <div data-testid="widget-stub" /> }));
vi.mock("../settings/Settings", () => ({ Settings: () => <div data-testid="settings-stub" /> }));
vi.mock("../onboarding/ClaudeConsent", () => ({ ClaudeConsent: () => <div data-testid="consent-stub" /> }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

describe("App", () => {
  beforeEach(() => {
    mockUseHudContext.mockReset();
  });

  it("renders Widget when phase is loading", () => {
    mockUseHudContext.mockReturnValue({ hudState: { phase: "loading" } });
    render(<App />);
    expect(screen.getByTestId("widget-stub")).toBeInTheDocument();
  });

  it("renders ClaudeConsent when consent is not_asked", () => {
    mockUseHudContext.mockReturnValue({
      hudState: {
        phase: "ready",
        config: { claude_consent_state: "not_asked" },
        snapshots: {},
        claudeIntegration: { installed: false },
      },
    });
    render(<App />);
    expect(screen.getByTestId("consent-stub")).toBeInTheDocument();
  });
});
