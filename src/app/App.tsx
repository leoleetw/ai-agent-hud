import React, { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useHudContext } from "../state/HudProvider";
import { Widget } from "../components/Widget";
import { Settings } from "../settings/Settings";
import { ClaudeConsent } from "../onboarding/ClaudeConsent";
import { useWindowChrome } from "../hooks/useWindowChrome";
import { useAppearance } from "../hooks/useAppearance";

function AppContent(): React.ReactElement {
  const { hudState } = useHudContext();
  useAppearance(hudState.phase === "ready" ? hudState.config : undefined);
  const [settingsOpen, setSettingsOpen] = useState(false);

  useEffect(() => {
    const promise = listen("open-settings", () => setSettingsOpen(true));
    return () => {
      promise.then((fn) => fn());
    };
  }, []);

  if (settingsOpen) {
    return <Settings onClose={() => setSettingsOpen(false)} />;
  }

  if (hudState.phase === "ready") {
    const consentState = hudState.config.claude_consent_state;
    // Show the install prompt on first run (not_asked) and also when the user
    // previously accepted but the collector is not actually wired into Claude's
    // settings — e.g. a stale marker from an older build blocked the real
    // install. A prior *decline* is respected and never re-prompts.
    const needsInstallPrompt =
      consentState === "not_asked" ||
      (consentState === "accepted" && !hudState.claudeIntegration.installed);
    if (needsInstallPrompt) {
      return <ClaudeConsent config={hudState.config} />;
    }
  }

  return <Widget />;
}

export default function App(): React.ReactElement {
  useWindowChrome();
  return <AppContent />;
}
