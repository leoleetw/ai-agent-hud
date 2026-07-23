import React from "react";
import { UsageBar } from "./UsageBar";
import i18n from "../i18n";
import { formatReset } from "../utils/formatReset";
import type { ProviderSnapshot } from "../domain/provider";

export function ProviderRow({
  snapshot,
  showContextUsage = true,
  showCurrentModel = true,
}: {
  snapshot: ProviderSnapshot;
  showContextUsage?: boolean;
  showCurrentModel?: boolean;
}): React.ReactElement {
  const {
    display_name,
    provider_id,
    version,
    current_model,
    context_usage_percentage,
    context_used_tokens,
    context_window_tokens,
    status,
    limits,
  } = snapshot;
  const [now, setNow] = React.useState(Date.now);
  const tracksResetTime = limits.some(
    (limit) =>
      Boolean(limit.resets_at) && !Number.isNaN(Date.parse(limit.resets_at!)),
  );
  const hasContext = showContextUsage
    && context_usage_percentage != null;
  // Older persisted Claude snapshots may contain only the percentage. Keep
  // the row visible and derive a display-only 200K window until fresh data
  // with token counts arrives.
  const displayContextWindow = context_window_tokens ?? 200_000;
  const displayContextUsed = context_used_tokens
    ?? Math.round((context_usage_percentage ?? 0) / 100 * displayContextWindow);
  const contextLevel = context_usage_percentage != null && context_usage_percentage > 80
    ? "danger"
    : (context_used_tokens ?? 0) >= 150_000
      ? "warning"
      : "normal";

  React.useEffect(() => {
    if (!tracksResetTime) return;

    const syncTimeout = window.setTimeout(() => {
      setNow(Date.now());
    }, 0);
    const interval = window.setInterval(() => {
      setNow(Date.now());
    }, 60_000);

    return () => {
      window.clearTimeout(syncTimeout);
      window.clearInterval(interval);
    };
  }, [tracksResetTime]);

  return (
    <div
      data-testid="provider-row"
      className="provider-card flex flex-col gap-1.5 px-2.5 py-2"
    >
      {hasContext && (
        <div data-testid="context-row" className="flex items-center gap-1.5">
          <span className="w-11 shrink-0 whitespace-nowrap text-[11px] text-[var(--widget-text-dim)]">
            {i18n.t("context.label")}
          </span>
          <UsageBar
            value={context_usage_percentage}
            level={contextLevel}
            label={`${display_name} ${i18n.t("context.label")}`}
          />
          <span
            data-testid="context-usage"
            className={`shrink-0 text-right text-[10px] tabular-nums ${contextLevel === "danger" ? "context-critical" : contextLevel === "warning" ? "context-warning" : "text-[var(--widget-text-dim)]"}`}
          >
            {formatTokens(displayContextUsed)} / {formatTokens(displayContextWindow)} ({Math.round(context_usage_percentage)}%)
          </span>
        </div>
      )}
      <div className="flex items-start gap-2">
      <div className="w-20 shrink-0">
        <div className="truncate text-sm font-semibold">{display_name}</div>
        {provider_id !== "claude" && version && (
          <div className="text-[10px] text-[var(--widget-text-dim)]">
            {version}
          </div>
        )}
        {showCurrentModel && current_model && (
          <div
            data-testid="current-model"
            className="truncate text-[10px] text-[var(--widget-text-dim)]"
            title={current_model}
          >
            {current_model}
          </div>
        )}
        {status !== "ready" && (
          <div className="status-warning text-[10px]">
            {i18n.t(`status.${status}`)}
          </div>
        )}
      </div>
      <div className="flex flex-1 min-w-0 flex-col gap-1.5">
        {limits.length === 0 ? (
          <div
            className={`text-xs ${status === "ready" ? "text-[var(--widget-text-dim)]" : "status-warning"}`}
          >
            {i18n.t(`status.${status}`)}
          </div>
        ) : (
          limits.map((limit) => {
            const reset = formatReset(limit.resets_at, now, i18n.language);
            const percentage = Math.round(limit.used_percentage);
            const resetDescription = reset
              ? [
                  i18n.t(`limit.${limit.kind}`),
                  i18n.t("limit.used_percent", { value: percentage }),
                  i18n.t("limit.resets_at", { time: reset.absolute }),
                  reset.relative,
                ].join(", ")
              : undefined;
            return (
              <div
                key={limit.kind}
                data-testid="limit-row"
                role={reset ? "group" : undefined}
                aria-label={resetDescription}
                tabIndex={reset ? 0 : undefined}
                className="group relative flex items-center gap-1.5"
              >
                <span className="w-11 shrink-0 whitespace-nowrap text-[11px] text-[var(--widget-text-dim)]">
                  {i18n.t(`limit.${limit.kind}`)}
                </span>
                <UsageBar
                  value={limit.used_percentage}
                  label={`${display_name} ${i18n.t(`limit.${limit.kind}`)}`}
                />
                <span className="w-10 shrink-0 text-right text-xs font-medium tabular-nums">
                  {percentage}%
                </span>
                {reset && (
                  <div
                    aria-hidden
                    className="reset-overlay pointer-events-none absolute inset-y-0 right-0 left-11 flex items-center justify-end gap-1 rounded-md px-2 text-[10px] opacity-0 transition-opacity duration-150 group-hover:opacity-100 group-focus:opacity-100 group-focus-within:opacity-100"
                  >
                    <span className="tabular-nums">
                      {i18n.t("limit.resets_at", { time: reset.absolute })}
                    </span>
                    <span className="text-[var(--widget-text-dim)]">
                      · {reset.relative}
                    </span>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
      </div>
    </div>
  );
}

function formatTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(tokens % 1_000_000 === 0 ? 0 : 1)}M`;
  if (tokens >= 1_000) return `${(tokens / 1_000).toFixed(tokens % 1_000 === 0 ? 0 : 1)}K`;
  return String(tokens);
}
