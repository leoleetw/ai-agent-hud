import React, { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useHudContext } from "../state/HudProvider";
import { Widget } from "../components/Widget";
import { Settings } from "../settings/Settings";
import { ClaudeConsent } from "../onboarding/ClaudeConsent";

function AppContent(): React.ReactElement {
  const { hudState } = useHudContext();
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

  if (hudState.phase === "ready" && hudState.config.claude_consent_state === "not_asked") {
    return <ClaudeConsent config={hudState.config} />;
  }

  return <Widget />;
}

export default function App(): React.ReactElement {
  return <AppContent />;
}
