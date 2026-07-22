import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen } from "@testing-library/react";
import { ProviderRow } from "./ProviderRow";
import type {
  LimitKind,
  ProviderSnapshot,
  UsageLimit,
} from "../domain/provider";
import { formatReset } from "../utils/formatReset";

const mockT = vi.hoisted(() =>
  vi.fn((key: string, options?: Record<string, string | number>) => {
    if (key === "limit.five_hour") return "5h";
    if (key === "limit.weekly") return "Wk";
    if (key === "limit.resets_at") return `Resets at ${options?.time}`;
    if (key === "limit.used_percent") return `${options?.value}% used`;
    if (key === "context.used") return `Context ${options?.value}%`;
    if (key === "status.stale") return "Stale";
    return key;
  }),
);

vi.mock("../i18n", () => ({
  default: { language: "en", t: mockT },
}));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function makeSnapshot(overrides?: Partial<ProviderSnapshot>): ProviderSnapshot {
  return {
    provider_id: "claude",
    display_name: "Claude",
    detected: true,
    enabled: true,
    version: "1.2.3",
    current_model: null,
    context_usage_percentage: null,
    context_used_tokens: null,
    context_window_tokens: null,
    status: "ready",
    limits: [],
    observed_at: null,
    collected_at: null,
    diagnostic_code: null,
    ...overrides,
  };
}

function makeLimit(
  kind: LimitKind,
  pct: number,
  resetsAt: string | null = null,
): UsageLimit {
  return {
    kind,
    label_key: kind,
    used_percentage: pct,
    resets_at: resetsAt,
    window_duration_minutes: null,
  };
}

describe("ProviderRow", () => {
  it("renders 2 limit-row elements when snapshot has 2 limits", () => {
    const snapshot = makeSnapshot({
      limits: [makeLimit("five_hour", 63), makeLimit("weekly", 25)],
    });

    render(<ProviderRow snapshot={snapshot} />);

    const rows = screen.getAllByTestId("limit-row");
    expect(rows).toHaveLength(2);
    expect(screen.getByText("63%")).toBeInTheDocument();
    expect(screen.getByText("25%")).toBeInTheDocument();
  });

  it("uses the semantic warning class for a stale provider with no limits", () => {
    const snapshot = makeSnapshot({ status: "stale", limits: [] });

    render(<ProviderRow snapshot={snapshot} />);

    const statuses = screen.getAllByText("Stale");
    expect(statuses.length).toBeGreaterThan(0);
    for (const status of statuses) {
      expect(status).toHaveClass("status-warning");
      expect(status).not.toHaveClass("text-amber-400");
    }
  });

  it("shows model and context usage only while their display options are enabled", () => {
    const snapshot = makeSnapshot({
      current_model: "Claude Sonnet 4.5",
      context_usage_percentage: 42.4,
      context_used_tokens: 84_800,
      context_window_tokens: 200_000,
    });
    const { rerender } = render(<ProviderRow snapshot={snapshot} />);

    expect(screen.getByTestId("current-model")).toHaveTextContent("Claude Sonnet 4.5");
    expect(screen.getByTestId("context-row")).toBeInTheDocument();
    expect(screen.getByTestId("context-usage")).toHaveTextContent("84.8K / 200K (42%)");

    rerender(
      <ProviderRow
        snapshot={snapshot}
        showCurrentModel={false}
        showContextUsage={false}
      />,
    );

    expect(screen.queryByTestId("current-model")).not.toBeInTheDocument();
    expect(screen.queryByTestId("context-usage")).not.toBeInTheDocument();
  });

  it("makes a limit with a reset focusable and gives it complete reset context", () => {
    const now = Date.parse("2026-07-22T00:00:00Z");
    const resetsAt = "2026-07-22T03:00:00Z";
    vi.spyOn(Date, "now").mockReturnValue(now);
    const reset = formatReset(resetsAt, now, "en");
    const snapshot = makeSnapshot({
      limits: [makeLimit("five_hour", 63, resetsAt)],
    });

    render(<ProviderRow snapshot={snapshot} />);

    const row = screen.getByTestId("limit-row");
    expect(row).toHaveAttribute("tabindex", "0");
    expect(row).toHaveAccessibleName(
      `5h, 63% used, Resets at ${reset?.absolute}, ${reset?.relative}`,
    );
  });

  it("does not add a tab stop when a limit has no reset", () => {
    const snapshot = makeSnapshot({
      limits: [makeLimit("weekly", 25)],
    });

    render(<ProviderRow snapshot={snapshot} />);

    expect(screen.getByTestId("limit-row")).not.toHaveAttribute("tabindex");
  });

  it("updates relative reset context as time passes without a parent rerender", () => {
    const now = Date.parse("2026-07-22T00:00:00Z");
    const resetsAt = new Date(now + 3 * 3_600_000).toISOString();
    vi.useFakeTimers();
    vi.setSystemTime(now);
    const snapshot = makeSnapshot({
      limits: [makeLimit("five_hour", 63, resetsAt)],
    });

    render(<ProviderRow snapshot={snapshot} />);

    expect(screen.getByRole("group")).toHaveAccessibleName(/in 3 hours/);

    act(() => {
      vi.advanceTimersByTime(2 * 3_600_000);
    });

    expect(screen.getByRole("group")).toHaveAccessibleName(/in 1 hour/);
  });

  it("syncs to the current time when a rerender introduces a reset", async () => {
    const mountedAt = Date.parse("2026-07-22T00:00:00Z");
    vi.useFakeTimers();
    vi.setSystemTime(mountedAt);
    const { rerender } = render(
      <ProviderRow
        snapshot={makeSnapshot({ limits: [makeLimit("weekly", 25)] })}
      />,
    );

    const currentTime = mountedAt + 2 * 3_600_000;
    vi.setSystemTime(currentTime);
    const resetsAt = new Date(currentTime + 3 * 3_600_000).toISOString();
    rerender(
      <ProviderRow
        snapshot={makeSnapshot({
          limits: [makeLimit("weekly", 25, resetsAt)],
        })}
      />,
    );

    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    expect(screen.getByRole("group")).toHaveAccessibleName(/in 3 hours/);
  });

  it("clears the reset clock timers on unmount", () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-07-22T00:00:00Z"));
    const clearInterval = vi.spyOn(window, "clearInterval");
    const clearTimeout = vi.spyOn(window, "clearTimeout");
    const snapshot = makeSnapshot({
      limits: [makeLimit("weekly", 25, "2026-07-22T03:00:00Z")],
    });

    const { unmount } = render(<ProviderRow snapshot={snapshot} />);
    unmount();

    expect(clearInterval).toHaveBeenCalledTimes(1);
    expect(clearTimeout).toHaveBeenCalledTimes(1);
  });
});
