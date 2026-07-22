// Formats a UsageLimit.resets_at (RFC3339) into locale-aware absolute and
// relative strings. Returns null when there is no valid reset timestamp, so
// callers can simply skip rendering the reveal.

export interface FormattedReset {
  /** Localized wall-clock time, e.g. "7/24 09:00" / "Jul 24, 09:00". */
  readonly absolute: string;
  /** Locale-aware relative time, e.g. "3 小時後" / "in 3 hours". */
  readonly relative: string;
}

const RELATIVE_UNITS: ReadonlyArray<[Intl.RelativeTimeFormatUnit, number]> = [
  ["day", 86_400_000],
  ["hour", 3_600_000],
  ["minute", 60_000],
];

export function formatReset(
  resetsAt: string | null | undefined,
  now: number,
  locale: string,
): FormattedReset | null {
  if (!resetsAt) return null;
  const target = Date.parse(resetsAt);
  if (Number.isNaN(target)) return null;

  const absolute = new Intl.DateTimeFormat(locale, {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  }).format(target);

  const diff = target - now;
  const rtf = new Intl.RelativeTimeFormat(locale, { numeric: "auto" });
  let relative = rtf.format(0, "minute");
  for (const [unit, ms] of RELATIVE_UNITS) {
    if (Math.abs(diff) >= ms || unit === "minute") {
      relative = rtf.format(Math.round(diff / ms), unit);
      break;
    }
  }

  return { absolute, relative };
}
