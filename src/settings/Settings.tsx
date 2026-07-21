import React, { useState } from "react";
import { updateSettings } from "../api/hud";
import type { Language, ProviderPreference, Theme } from "../domain/provider";
import i18n from "../i18n";
import { useHudContext } from "../state/HudProvider";

export function Settings({ onClose }: { onClose: () => void }): React.ReactElement {
  const { hudState } = useHudContext();

  if (hudState.phase !== "ready") {
    return <div data-testid="settings" />;
  }

  return <SettingsForm hudState={hudState} onClose={onClose} />;
}

function SettingsForm({
  hudState,
  onClose,
}: {
  hudState: Extract<ReturnType<typeof useHudContext>["hudState"], { phase: "ready" }>;
  onClose: () => void;
}): React.ReactElement {
  const { config, snapshots } = hudState;

  const [theme, setTheme] = useState<Theme>(config.theme);
  const [opacity, setOpacity] = useState<number>(config.opacity_percent);
  const [interval, setInterval] = useState<number>(config.refresh_interval_secs);
  const [alwaysOnTop, setAlwaysOnTop] = useState<boolean>(config.always_on_top);
  const [language, setLanguage] = useState<Language>(config.language);
  const [providerPrefs, setProviderPrefs] = useState<ProviderPreference[]>(
    Array.from(config.provider_preferences),
  );
  const [opacityError, setOpacityError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);

  async function handleSave(): Promise<void> {
    if (opacity < 20 || opacity > 100) {
      setOpacityError(i18n.t("validation.opacity_range"));
      return;
    }
    setOpacityError(null);
    try {
      await updateSettings({
        ...config,
        theme,
        opacity_percent: opacity,
        refresh_interval_secs: interval,
        always_on_top: alwaysOnTop,
        language,
        provider_preferences: providerPrefs,
      });
      onClose();
    } catch (err) {
      setSaveError(i18n.t("validation.save_failed", { error: String(err) }));
    }
  }

  function updateProviderPref(
    providerId: string,
    field: "enabled" | "collapsed",
    value: boolean,
  ): void {
    setProviderPrefs((prev) => {
      const existing = prev.find((p) => p.provider_id === providerId);
      if (existing) {
        return prev.map((p) =>
          p.provider_id === providerId ? { ...p, [field]: value } : p,
        );
      }
      return [
        ...prev,
        {
          provider_id: providerId,
          enabled: field === "enabled" ? value : true,
          collapsed: field === "collapsed" ? value : false,
        },
      ];
    });
  }

  function getPref(providerId: string): ProviderPreference {
    return (
      providerPrefs.find((p) => p.provider_id === providerId) ?? {
        provider_id: providerId,
        enabled: true,
        collapsed: false,
      }
    );
  }

  return (
    <div data-testid="settings" className="flex flex-col">
      <span className="text-sm font-medium">{i18n.t("settings.title")}</span>

      <label>
        {i18n.t("settings.theme.label")}
        <select value={theme} onChange={(e) => setTheme(e.target.value as Theme)}>
          <option value="system">{i18n.t("settings.theme.system")}</option>
          <option value="light">{i18n.t("settings.theme.light")}</option>
          <option value="dark">{i18n.t("settings.theme.dark")}</option>
          <option value="oled">{i18n.t("settings.theme.oled")}</option>
        </select>
      </label>

      <label>
        {i18n.t("settings.opacity.label")}
        <input
          type="number"
          min={20}
          max={100}
          data-testid="opacity-input"
          value={opacity}
          onChange={(e) => setOpacity(Number(e.target.value))}
        />
      </label>
      {opacityError !== null && (
        <span data-testid="opacity-error">{opacityError}</span>
      )}

      <label>
        {i18n.t("settings.polling.label")}
        <select
          value={interval}
          onChange={(e) => setInterval(Number(e.target.value))}
        >
          <option value={20}>{i18n.t("settings.polling.twenty_sec")}</option>
          <option value={60}>{i18n.t("settings.polling.one_min")}</option>
          <option value={120}>{i18n.t("settings.polling.two_min")}</option>
        </select>
      </label>

      <label>
        {i18n.t("settings.always_on_top")}
        <input
          type="checkbox"
          data-testid="always-on-top"
          checked={alwaysOnTop}
          onChange={(e) => setAlwaysOnTop(e.target.checked)}
        />
      </label>

      <label>
        {i18n.t("settings.language.label")}
        <select
          value={language}
          onChange={(e) => setLanguage(e.target.value as Language)}
        >
          <option value="system">{i18n.t("settings.language.system")}</option>
          <option value="english">{i18n.t("settings.language.english")}</option>
          <option value="traditional_chinese">
            {i18n.t("settings.language.traditional_chinese")}
          </option>
        </select>
      </label>

      <div>
        <span>{i18n.t("settings.providers.title")}</span>
        {Object.values(snapshots).map((snapshot) => {
          const pref = getPref(snapshot.provider_id);
          return (
            <div key={snapshot.provider_id}>
              <span>{snapshot.display_name}</span>
              <label>
                {i18n.t("settings.providers.enabled")}
                <input
                  type="checkbox"
                  checked={pref.enabled}
                  onChange={(e) =>
                    updateProviderPref(snapshot.provider_id, "enabled", e.target.checked)
                  }
                />
              </label>
              <label>
                {i18n.t("settings.providers.collapsed")}
                <input
                  type="checkbox"
                  checked={pref.collapsed}
                  onChange={(e) =>
                    updateProviderPref(snapshot.provider_id, "collapsed", e.target.checked)
                  }
                />
              </label>
            </div>
          );
        })}
      </div>

      {saveError !== null && (
        <div data-testid="save-error" className="text-red-400">
          {saveError}
        </div>
      )}

      <div>
        <button type="button" onClick={onClose}>
          {i18n.t("settings.close")}
        </button>
        <button
          type="button"
          className="btn-primary"
          data-testid="save-button"
          onClick={() => void handleSave()}
        >
          {i18n.t("settings.save")}
        </button>
      </div>
    </div>
  );
}
