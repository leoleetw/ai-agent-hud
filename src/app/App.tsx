import React, { useState } from "react";
import { useHudContext } from "../state/HudProvider";
import { Widget } from "../components/Widget";
import { Settings } from "../settings/Settings";
import { ClaudeConsent } from "../onboarding/ClaudeConsent";

function AppContent(): React.ReactElement {
  const { hudState } = useHudContext();
  const [settingsOpen, setSettingsOpen] = useState(false);

  if (settingsOpen) {
    return <Settings onClose={() => setSettingsOpen(false)} />;
  }

  if (hudState.phase === "ready" && hudState.config.claude_consent_state === "not_asked") {
    return <ClaudeConsent config={hudState.config} />;
  }

  return <Widget />;
}

export default function App(): React.ReactElement {
  return <AppContent />;
}
