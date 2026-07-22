import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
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
    provider_preferences: [
      { provider_id: "claude", enabled: true, collapsed: true },
    ],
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
  return {
    hudState: {
      phase: "ready" as const,
      config,
      snapshots,
      claudeIntegration: { installed: false },
    },
  };
}

afterEach(() => cleanup());

beforeEach(() => {
  mockUpdateSettings.mockClear();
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

  it("shows supported controls without language or collapsed controls", () => {
    mockUseHudContext.mockReturnValue(makeReadyState());

    const { container } = render(<Settings onClose={vi.fn()} />);

    expect(screen.getByTestId("settings")).toHaveClass("settings-shell");
    expect(
      screen.getByRole("heading", { name: "settings.appearance" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "settings.behavior" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "settings.providers.title" }),
    ).toBeInTheDocument();
    expect(container.querySelector(".settings-header")).toBeInTheDocument();
    expect(container.querySelector(".settings-close")).toBeInTheDocument();
    expect(container.querySelector(".settings-content")).toBeInTheDocument();
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(container.querySelectorAll(".settings-section")).toHaveLength(3);
    expect(container.querySelectorAll(".settings-card")).toHaveLength(3);
    expect(container.querySelector(".settings-field")).toBeInTheDocument();
    expect(container.querySelector(".settings-opacity")).toBeInTheDocument();
    expect(container.querySelector(".settings-range-wrap")).toBeInTheDocument();
    expect(container.querySelector(".settings-provider")).toBeInTheDocument();
    expect(container.querySelector(".settings-actions")).toBeInTheDocument();
    expect(screen.getByLabelText("settings.theme.label")).toBeInTheDocument();
    expect(screen.getByTestId("opacity-input")).toHaveAttribute(
      "type",
      "range",
    );
    expect(screen.getByTestId("opacity-input")).toHaveAttribute(
      "aria-label",
      "settings.opacity.label",
    );
    expect(screen.getByTestId("opacity-input")).toHaveAttribute("min", "20");
    expect(screen.getByTestId("opacity-input")).toHaveAttribute("max", "100");
    expect(screen.getByLabelText("settings.polling.label")).toBeInTheDocument();
    expect(screen.getByLabelText("settings.always_on_top")).toBeInTheDocument();
    expect(screen.getByTestId("show-context-usage")).toBeChecked();
    expect(screen.getByTestId("show-current-model")).toBeChecked();
    expect(screen.getByTestId("provider-enabled-claude")).toBeInTheDocument();
    expect(
      screen.getByRole("checkbox", { name: /Claude/ }),
    ).toBeInTheDocument();
    expect(
      screen.queryByLabelText("settings.language.label"),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByText("settings.providers.collapsed"),
    ).not.toBeInTheDocument();
  });

  it("updates the displayed opacity percentage as the slider changes", () => {
    mockUseHudContext.mockReturnValue(makeReadyState());

    render(<Settings onClose={vi.fn()} />);
    fireEvent.change(screen.getByTestId("opacity-input"), {
      target: { value: "65" },
    });

    expect(screen.getByTestId("opacity-value")).toHaveTextContent("65%");
  });

  it("saves the context and model display choices", async () => {
    mockUseHudContext.mockReturnValue(makeReadyState());
    const user = userEvent.setup();

    render(<Settings onClose={vi.fn()} />);
    await user.click(screen.getByTestId("show-context-usage"));
    await user.click(screen.getByTestId("show-current-model"));
    await user.click(screen.getByTestId("save-button"));

    expect(mockUpdateSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        show_context_usage: false,
        show_current_model: false,
      }),
    );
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

  it("rejects an out-of-range configured opacity without saving or closing", async () => {
    const readyState = makeReadyState();
    readyState.hudState.config.opacity_percent = 10;
    mockUseHudContext.mockReturnValue(readyState);
    const onClose = vi.fn();
    const user = userEvent.setup();

    render(<Settings onClose={onClose} />);
    await user.click(screen.getByTestId("save-button"));

    expect(screen.getByTestId("opacity-error")).toHaveTextContent(
      "validation.opacity_range",
    );
    expect(mockUpdateSettings).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("saves provider enabled changes while preserving language and collapsed", async () => {
    mockUseHudContext.mockReturnValue(makeReadyState());
    const user = userEvent.setup();

    render(<Settings onClose={vi.fn()} />);
    await user.click(screen.getByRole("checkbox", { name: /Claude/ }));
    await user.click(screen.getByTestId("save-button"));

    expect(mockUpdateSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        language: "system",
        provider_preferences: [
          { provider_id: "claude", enabled: false, collapsed: true },
        ],
      }),
    );
  });

  it("creates a provider preference with collapsed false when none exists", async () => {
    const readyState = makeReadyState();
    readyState.hudState.config.provider_preferences = [];
    mockUseHudContext.mockReturnValue(readyState);
    const user = userEvent.setup();

    render(<Settings onClose={vi.fn()} />);
    await user.click(screen.getByRole("checkbox", { name: /Claude/ }));
    await user.click(screen.getByTestId("save-button"));

    expect(mockUpdateSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        provider_preferences: [
          { provider_id: "claude", enabled: false, collapsed: false },
        ],
      }),
    );
  });

  it("shows an error and remains open when saving fails", async () => {
    mockUseHudContext.mockReturnValue(makeReadyState());
    mockUpdateSettings.mockRejectedValueOnce(new Error("disk full"));
    const onClose = vi.fn();
    const user = userEvent.setup();

    render(<Settings onClose={onClose} />);
    await user.click(screen.getByTestId("save-button"));

    expect(await screen.findByTestId("save-error")).toHaveTextContent(
      "validation.save_failed",
    );
    expect(onClose).not.toHaveBeenCalled();
  });
});
