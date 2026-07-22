import React, { useState } from "react";
import { updateSettings } from "../api/hud";
import type { ProviderPreference, Theme } from "../domain/provider";
import i18n from "../i18n";
import { useHudContext } from "../state/HudProvider";

export function Settings({
  onClose,
}: {
  onClose: () => void;
}): React.ReactElement {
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
  hudState: Extract<
    ReturnType<typeof useHudContext>["hudState"],
    { phase: "ready" }
  >;
  onClose: () => void;
}): React.ReactElement {
  const { config, snapshots } = hudState;

  const [theme, setTheme] = useState<Theme>(config.theme);
  const [opacity, setOpacity] = useState<number>(config.opacity_percent);
  const [interval, setInterval] = useState<number>(
    config.refresh_interval_secs,
  );
  const [alwaysOnTop, setAlwaysOnTop] = useState<boolean>(config.always_on_top);
  const [showContextUsage, setShowContextUsage] = useState<boolean>(
    config.show_context_usage ?? true,
  );
  const [showCurrentModel, setShowCurrentModel] = useState<boolean>(
    config.show_current_model ?? true,
  );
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
        show_context_usage: showContextUsage,
        show_current_model: showCurrentModel,
        provider_preferences: providerPrefs,
      });
      onClose();
    } catch (err) {
      setSaveError(i18n.t("validation.save_failed", { error: String(err) }));
    }
  }

  function updateProviderEnabled(providerId: string, enabled: boolean): void {
    setProviderPrefs((prev) => {
      const existing = prev.find((p) => p.provider_id === providerId);
      if (existing) {
        return prev.map((p) =>
          p.provider_id === providerId ? { ...p, enabled } : p,
        );
      }
      return [
        ...prev,
        {
          provider_id: providerId,
          enabled,
          collapsed: false,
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
    <div data-testid="settings" className="settings-shell">
      <header className="settings-header">
        <span>{i18n.t("settings.title")}</span>
        <button
          type="button"
          className="settings-close"
          aria-label={i18n.t("settings.close")}
          onClick={onClose}
        >
          ×
        </button>
      </header>

      <main className="settings-content">
        <section className="settings-section">
          <h2>{i18n.t("settings.appearance")}</h2>
          <div className="settings-card">
            <label className="settings-field">
              {i18n.t("settings.theme.label")}
              <select
                value={theme}
                onChange={(e) => setTheme(e.target.value as Theme)}
              >
                <option value="system">
                  {i18n.t("settings.theme.system")}
                </option>
                <option value="light">{i18n.t("settings.theme.light")}</option>
                <option value="dark">{i18n.t("settings.theme.dark")}</option>
                <option value="oled">{i18n.t("settings.theme.oled")}</option>
              </select>
            </label>

            <div className="settings-field settings-opacity">
              <span>{i18n.t("settings.opacity.label")}</span>
              <div className="settings-range-wrap">
                <input
                  type="range"
                  aria-label={i18n.t("settings.opacity.label")}
                  min={20}
                  max={100}
                  data-testid="opacity-input"
                  value={opacity}
                  onChange={(e) => setOpacity(Number(e.target.value))}
                />
                <output data-testid="opacity-value">{opacity}%</output>
              </div>
              {opacityError !== null && (
                <span data-testid="opacity-error" className="settings-error">
                  {opacityError}
                </span>
              )}
            </div>
          </div>
        </section>

        <section className="settings-section">
          <h2>{i18n.t("settings.behavior")}</h2>
          <div className="settings-card">
            <label className="settings-field">
              {i18n.t("settings.polling.label")}
              <select
                value={interval}
                onChange={(e) => setInterval(Number(e.target.value))}
              >
                <option value={20}>
                  {i18n.t("settings.polling.twenty_sec")}
                </option>
                <option value={60}>{i18n.t("settings.polling.one_min")}</option>
                <option value={120}>
                  {i18n.t("settings.polling.two_min")}
                </option>
              </select>
            </label>

            <label className="settings-field">
              {i18n.t("settings.always_on_top")}
              <input
                type="checkbox"
                data-testid="always-on-top"
                checked={alwaysOnTop}
                onChange={(e) => setAlwaysOnTop(e.target.checked)}
              />
            </label>

            <label className="settings-field">
              {i18n.t("settings.show_context_usage")}
              <input
                type="checkbox"
                data-testid="show-context-usage"
                checked={showContextUsage}
                onChange={(e) => setShowContextUsage(e.target.checked)}
              />
            </label>

            <label className="settings-field">
              {i18n.t("settings.show_current_model")}
              <input
                type="checkbox"
                data-testid="show-current-model"
                checked={showCurrentModel}
                onChange={(e) => setShowCurrentModel(e.target.checked)}
              />
            </label>

            {/* Language selection is intentionally hidden until runtime switching is supported. */}
          </div>
        </section>

        <section className="settings-section">
          <h2>{i18n.t("settings.providers.title")}</h2>
          <div className="settings-card">
            {Object.values(snapshots).map((snapshot) => {
              const pref = getPref(snapshot.provider_id);
              return (
                <label className="settings-provider" key={snapshot.provider_id}>
                  <span>{snapshot.display_name}</span>
                  <span>{i18n.t("settings.providers.enabled")}</span>
                  <input
                    type="checkbox"
                    data-testid={`provider-enabled-${snapshot.provider_id}`}
                    checked={pref.enabled}
                    onChange={(e) =>
                      updateProviderEnabled(
                        snapshot.provider_id,
                        e.target.checked,
                      )
                    }
                  />
                </label>
              );
            })}
          </div>
        </section>

        {saveError !== null && (
          <div data-testid="save-error" className="settings-error">
            {saveError}
          </div>
        )}

        <div className="settings-actions">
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
      </main>
    </div>
  );
}
