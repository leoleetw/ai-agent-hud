import { cleanup, render, screen, waitFor } from "@testing-library/react";
import { act } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AppConfig, BootstrapState, ProviderSnapshot } from "../domain/provider";

// ── Tauri mocks (vi.hoisted ensures fns exist when factories run) ──────────────

const { mockUnlisten, mockListen, mockInvoke, mockChangeLanguage } = vi.hoisted(() => ({
  mockUnlisten: vi.fn(),
  mockListen: vi.fn(() => Promise.resolve(vi.fn())),
  mockInvoke: vi.fn(),
  mockChangeLanguage: vi.fn().mockResolvedValue(undefined),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: mockInvoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: mockListen }));
vi.mock("../i18n", () => ({ default: { changeLanguage: mockChangeLanguage } }));

// ── Module under test ──────────────────────────────────────────────────────────

import { HudProvider, resolveLanguage, useHudContext } from "./HudProvider";

// ── Fixtures ───────────────────────────────────────────────────────────────────

const makeSnapshot = (id: string): ProviderSnapshot => ({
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
});

const makeBootstrap = (): BootstrapState => ({
  snapshots: { claude: makeSnapshot("claude") },
  config: {
    schema_version: 1,
    refresh_interval_secs: 20,
    opacity_percent: 92,
    theme: "system",
    language: "system",
    always_on_top: true,
    first_run_state: "pending",
    claude_consent_state: "not_asked",
    provider_preferences: [],
  } as AppConfig,
  claude_integration: { installed: false },
});

// ── TestConsumer ───────────────────────────────────────────────────────────────

function PhaseDisplay() {
  const { hudState } = useHudContext();
  return <div data-testid="phase">{hudState.phase}</div>;
}

function SnapshotDisplay() {
  const { hudState } = useHudContext();
  if (hudState.phase !== "ready") return <div data-testid="phase">{hudState.phase}</div>;
  return (
    <>
      <div data-testid="phase">{hudState.phase}</div>
      <div data-testid="snapshot-ids">{Object.keys(hudState.snapshots).join(",")}</div>
    </>
  );
}

function ErrorDisplay() {
  const { hudState } = useHudContext();
  if (hudState.phase !== "error") return <div data-testid="phase">{hudState.phase}</div>;
  return (
    <>
      <div data-testid="phase">{hudState.phase}</div>
      <div data-testid="error-message">{hudState.message}</div>
    </>
  );
}

// ── Tests ──────────────────────────────────────────────────────────────────────

describe("HudProvider", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockListen.mockReturnValue(Promise.resolve(mockUnlisten));
    mockChangeLanguage.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
  });

  it("shows loading phase before bootstrap resolves", () => {
    mockInvoke.mockReturnValue(new Promise(() => {}));

    render(
      <HudProvider>
        <PhaseDisplay />
      </HudProvider>,
    );

    expect(screen.getByTestId("phase")).toHaveTextContent("loading");
  });

  it("transitions to error phase when bootstrap rejects", async () => {
    mockInvoke.mockRejectedValue(new Error("backend unavailable"));

    render(
      <HudProvider>
        <ErrorDisplay />
      </HudProvider>,
    );

    await waitFor(() => {
      expect(screen.getByTestId("phase")).toHaveTextContent("error");
    });
    expect(screen.getByTestId("error-message").textContent).toBeTruthy();
  });

  it("updates snapshots when provider-snapshots-changed event fires", async () => {
    mockInvoke.mockResolvedValue(makeBootstrap());

    const listenerMap: Record<string, (event: { payload: unknown }) => void> = {};
    mockListen.mockImplementation(
      (eventName: string, cb: (event: { payload: unknown }) => void) => {
        listenerMap[eventName] = cb;
        return Promise.resolve(mockUnlisten);
      },
    );

    render(
      <HudProvider>
        <SnapshotDisplay />
      </HudProvider>,
    );

    await waitFor(() => expect(screen.getByTestId("phase")).toHaveTextContent("ready"));

    await act(async () => {
      listenerMap["provider-snapshots-changed"]?.({
        payload: { codex: makeSnapshot("codex"), gemini: makeSnapshot("gemini") },
      });
    });

    await waitFor(() => {
      const ids = screen.getByTestId("snapshot-ids").textContent ?? "";
      expect(ids).toContain("codex");
      expect(ids).toContain("gemini");
    });
  });
});

describe("resolveLanguage", () => {
  it("maps Traditional Chinese locales to zh-TW and others to en", () => {
    expect(resolveLanguage("zh-TW")).toBe("zh-TW");
    expect(resolveLanguage("zh-Hant")).toBe("zh-TW");
    expect(resolveLanguage("zh-Hant-TW")).toBe("zh-TW");
    expect(resolveLanguage("zh-HK")).toBe("zh-TW");
    expect(resolveLanguage("zh-MO")).toBe("zh-TW");
    expect(resolveLanguage("en-US")).toBe("en");
    expect(resolveLanguage("fr-FR")).toBe("en");
    expect(resolveLanguage("ja-JP")).toBe("en");
  });
});
