import React from "react";
import { useHudContext } from "../state/HudProvider";
import { WindowHeader } from "./WindowHeader";
import { ProviderRow } from "./ProviderRow";
import type { ProviderSnapshot } from "../domain/provider";
import i18n from "../i18n";

export function Widget(): React.ReactElement {
  const { hudState } = useHudContext();

  if (hudState.phase === "loading") {
    return (
      <div className="flex flex-col" data-testid="widget">
        <WindowHeader />
        <div data-testid="widget-loading" className="px-2 py-3 text-xs opacity-50">Loading…</div>
      </div>
    );
  }

  if (hudState.phase === "error") {
    return (
      <div className="flex flex-col" data-testid="widget">
        <WindowHeader />
        <div data-testid="widget-error" className="px-2 py-2 text-xs text-red-400">{hudState.message}</div>
      </div>
    );
  }

  const { snapshots, config } = hudState;

  const prefMap = new Map(
    config.provider_preferences.map((p, index) => [p.provider_id, { pref: p, index }])
  );

  const enabledProviders: ProviderSnapshot[] = Object.values(snapshots)
    .filter((snapshot) => {
      const entry = prefMap.get(snapshot.provider_id);
      return entry ? entry.pref.enabled : snapshot.enabled;
    })
    .sort((a, b) => {
      const aEntry = prefMap.get(a.provider_id);
      const bEntry = prefMap.get(b.provider_id);
      const aIndex = aEntry ? aEntry.index : Infinity;
      const bIndex = bEntry ? bEntry.index : Infinity;
      if (aIndex !== bIndex) return aIndex - bIndex;
      return a.provider_id.localeCompare(b.provider_id);
    });

  if (enabledProviders.length === 0) {
    return (
      <div className="flex flex-col" data-testid="widget">
        <WindowHeader />
        <div data-testid="widget-empty" className="px-3 py-4 text-xs opacity-50 text-center whitespace-pre-line">
          {i18n.t("widget.no_providers")}
        </div>
      </div>
    );
  }

  return (
    <div className="flex flex-col" data-testid="widget">
      <WindowHeader />
      <div className="flex flex-col gap-1.5 px-2 pb-2 pt-0.5">
        {enabledProviders.map((snapshot) => (
          <ProviderRow
            key={snapshot.provider_id}
            snapshot={snapshot}
            showContextUsage={config.show_context_usage ?? true}
            showCurrentModel={config.show_current_model ?? true}
          />
        ))}
      </div>
    </div>
  );
}
