import { describe, expect, it } from "vitest";
import { formatReset } from "./formatReset";

const NOW = Date.parse("2026-07-22T00:00:00Z");

describe("formatReset", () => {
  it("returns null for missing or invalid timestamps", () => {
    expect(formatReset(null, NOW, "en")).toBeNull();
    expect(formatReset(undefined, NOW, "en")).toBeNull();
    expect(formatReset("not-a-date", NOW, "en")).toBeNull();
  });

  it("uses hours when reset is hours away", () => {
    const in3h = new Date(NOW + 3 * 3_600_000).toISOString();
    const result = formatReset(in3h, NOW, "en");
    expect(result).not.toBeNull();
    expect(result!.relative).toBe("in 3 hours");
  });

  it("uses days when reset is more than a day away", () => {
    const in2d = new Date(NOW + 2 * 86_400_000 + 3_600_000).toISOString();
    const result = formatReset(in2d, NOW, "en");
    expect(result!.relative).toBe("in 2 days");
  });

  it("falls back to minutes for near-term resets", () => {
    const in5m = new Date(NOW + 5 * 60_000).toISOString();
    const result = formatReset(in5m, NOW, "en");
    expect(result!.relative).toBe("in 5 minutes");
  });

  it("produces a non-empty absolute string", () => {
    const in3h = new Date(NOW + 3 * 3_600_000).toISOString();
    expect(formatReset(in3h, NOW, "en")!.absolute).toMatch(/\d/);
  });
});
