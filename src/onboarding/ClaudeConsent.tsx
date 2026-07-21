import React from "react";

import { installClaudeCollector, updateSettings } from "../api/hud";
import i18n from "../i18n";
import type { AppConfig } from "../domain/provider";
import { WindowHeader } from "../components/WindowHeader";
import { useHudContext } from "../state/HudProvider";

interface ClaudeConsentProps {
  config: AppConfig;
}

export function ClaudeConsent({ config }: ClaudeConsentProps): React.ReactElement {
  const { refreshBootstrap } = useHudContext();

  const handleAccept = async (): Promise<void> => {
    await installClaudeCollector();
    await updateSettings({ ...config, claude_consent_state: "accepted", first_run_state: "completed" });
    // Re-read the integration status so the prompt dismisses once the collector
    // is actually wired into Claude's settings.
    await refreshBootstrap();
  };

  const handleDecline = async (): Promise<void> => {
    await updateSettings({ ...config, claude_consent_state: "declined", first_run_state: "completed" });
  };

  return (
    <div data-testid="claude-consent" className="flex flex-col">
      <WindowHeader />
      <div className="flex flex-col px-3 py-2">
      <div className="text-sm font-medium mb-1">{i18n.t("onboarding.title")}</div>
      <div className="text-xs opacity-80 mb-2">{i18n.t("onboarding.description")}</div>
      <ul className="text-xs mb-2 space-y-0.5">
        <li>✓ {i18n.t("onboarding.details.local")}</li>
        <li>✓ {i18n.t("onboarding.details.no_token")}</li>
        <li>✓ {i18n.t("onboarding.details.event")}</li>
      </ul>
      <div className="flex gap-2 justify-end">
        <button data-testid="decline-button" onClick={() => void handleDecline()}>
          {i18n.t("onboarding.decline")}
        </button>
        <button className="btn-primary" data-testid="accept-button" onClick={() => void handleAccept()}>
          {i18n.t("onboarding.accept")}
        </button>
      </div>
    </div>
    </div>
  );
}
