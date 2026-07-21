import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import { ProviderRow } from "./ProviderRow";
import type { LimitKind, ProviderSnapshot, UsageLimit } from "../domain/provider";

const mockT = vi.hoisted(() =>
  vi.fn((key: string) => {
    if (key === "limit.five_hour") return "5h";
    if (key === "limit.weekly") return "Wk";
    if (key === "status.stale") return "Stale";
    return key;
  }),
);

vi.mock("../i18n", () => ({
  default: { t: mockT },
}));

function makeSnapshot(overrides?: Partial<ProviderSnapshot>): ProviderSnapshot {
  return {
    provider_id: "claude",
    display_name: "Claude",
    detected: true,
    enabled: true,
    version: "1.2.3",
    status: "ready",
    limits: [],
    observed_at: null,
    collected_at: null,
    diagnostic_code: null,
    ...overrides,
  };
}

function makeLimit(kind: LimitKind, pct: number): UsageLimit {
  return { kind, label_key: kind, used_percentage: pct, resets_at: null, window_duration_minutes: null };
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

  it("renders status text when status is stale and no limits", () => {
    const snapshot = makeSnapshot({ status: "stale", limits: [] });

    render(<ProviderRow snapshot={snapshot} />);

    expect(screen.getAllByTestId("provider-row").length).toBeGreaterThan(0);
    expect(screen.getAllByText("Stale").length).toBeGreaterThan(0);
  });
});
