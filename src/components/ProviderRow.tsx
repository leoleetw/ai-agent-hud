import React from "react";
import { UsageBar } from "./UsageBar";
import i18n from "../i18n";
import type { ProviderSnapshot } from "../domain/provider";

export function ProviderRow({ snapshot }: { snapshot: ProviderSnapshot }): React.ReactElement {
  const { display_name, version, status, limits } = snapshot;

  return (
    <div data-testid="provider-row" className="flex items-start gap-2 px-2 py-1.5">
      <div className="w-24 shrink-0">
        <div className="truncate text-sm font-medium">{display_name}</div>
        {version && <div className="text-xs opacity-50">{version}</div>}
        {status !== "ready" && (
          <div className="text-xs text-amber-400">{i18n.t(`status.${status}`)}</div>
        )}
      </div>
      <div className="flex-1 min-w-0">
        {limits.length === 0 ? (
          <div className="text-xs opacity-40">{i18n.t(`status.${status}`)}</div>
        ) : (
          limits.map((limit) => (
            <div key={limit.kind} data-testid="limit-row" className="flex items-center gap-1.5">
              <span className="w-11 shrink-0 whitespace-nowrap text-xs opacity-60">
                {i18n.t(`limit.${limit.kind}`)}
              </span>
              <UsageBar
                value={limit.used_percentage}
                label={`${display_name} ${i18n.t(`limit.${limit.kind}`)}`}
              />
              <span className="w-10 shrink-0 text-right text-xs tabular-nums">
                {Math.round(limit.used_percentage)}%
              </span>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
