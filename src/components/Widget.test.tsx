import { beforeEach, describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import type { AppConfig, ProviderSnapshot } from "../domain/provider";
import { Widget } from "./Widget";

const { mockUseHudContext } = vi.hoisted(() => ({
  mockUseHudContext: vi.fn(),
}));

vi.mock("../state/HudProvider", () => ({ useHudContext: mockUseHudContext }));
vi.mock("./WindowHeader", () => ({ WindowHeader: () => <div data-testid="window-header" /> }));
vi.mock("./ProviderRow", () => ({
  ProviderRow: ({ snapshot }: { snapshot: { provider_id: string; display_name: string } }) => (
    <div data-testid="provider-row">{snapshot.display_name}</div>
  ),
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

function makeSnapshot(id: string): ProviderSnapshot {
  return {
    provider_id: id,
    display_name: id,
    detected: true,
    enabled: true,
    version: null,
    status: "ready",
    limits: [],
    observed_at: null,
    collected_at: null,
    diagnostic_code: null,
  };
}

describe("Widget", () => {
  beforeEach(() => {
    mockUseHudContext.mockReset();
  });

  it("shows loading state", () => {
    mockUseHudContext.mockReturnValue({ hudState: { phase: "loading" } });
    render(<Widget />);
    expect(screen.getByTestId("widget-loading")).toBeInTheDocument();
  });

  it("shows error message in error state", () => {
    mockUseHudContext.mockReturnValue({ hudState: { phase: "error", message: "backend failed" } });
    render(<Widget />);
    expect(screen.getByTestId("widget-error")).toHaveTextContent("backend failed");
  });

  it("renders enabled providers in ready state", () => {
    const snapshots = {
      claude: makeSnapshot("claude"),
      codex: makeSnapshot("codex"),
    };
    mockUseHudContext.mockReturnValue({
      hudState: {
        phase: "ready",
        snapshots,
        config: makeConfig(),
        claudeIntegration: { installed: false },
      },
    });
    render(<Widget />);
    expect(screen.getAllByTestId("provider-row")).toHaveLength(2);
  });
});
