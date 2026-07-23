import React, { createContext, useCallback, useContext, useEffect, useReducer } from "react";
import { listen } from "@tauri-apps/api/event";
import { getBootstrapState } from "../api/hud";
import i18n from "../i18n";
import type {
  AppConfig,
  BootstrapState,
  ClaudeIntegrationStatus,
  ProviderSnapshot,
} from "../domain/provider";

// ─── Language helper ────────────────────────────────────────────────────────

export function resolveLanguage(locale: string): string {
  const zhTW = ["zh-TW", "zh-Hant", "zh-Hant-TW", "zh-HK", "zh-MO"];
  return zhTW.some((l) => locale.startsWith(l)) ? "zh-TW" : "en";
}

// ─── HudState ────────────────────────────────────────────────────────────────

export type HudState =
  | { phase: "loading" }
  | {
      phase: "ready";
      snapshots: Record<string, ProviderSnapshot>;
      config: AppConfig;
      claudeIntegration: ClaudeIntegrationStatus;
    }
  | { phase: "error"; message: string };

// ─── Reducer ─────────────────────────────────────────────────────────────────

type HudAction =
  | { type: "BOOTSTRAP_SUCCESS"; payload: BootstrapState }
  | { type: "BOOTSTRAP_ERROR"; message: string }
  | { type: "SNAPSHOTS_CHANGED"; snapshots: Record<string, ProviderSnapshot> }
  | { type: "CONFIG_CHANGED"; config: AppConfig };

function hudReducer(state: HudState, action: HudAction): HudState {
  switch (action.type) {
    case "BOOTSTRAP_SUCCESS":
      return {
        phase: "ready",
        snapshots: action.payload.snapshots,
        config: action.payload.config,
        claudeIntegration: action.payload.claude_integration,
      };
    case "BOOTSTRAP_ERROR":
      return { phase: "error", message: action.message };
    case "SNAPSHOTS_CHANGED":
      if (state.phase !== "ready") return state;
      // Provider updates are normally full snapshots, but startup has multiple
      // producers (polling + file watcher). Merge defensively so a transient
      // partial publication cannot make an already-known provider card vanish.
      return { ...state, snapshots: { ...state.snapshots, ...action.snapshots } };
    case "CONFIG_CHANGED":
      if (state.phase !== "ready") return state;
      return { ...state, config: action.config };
    default:
      return state;
  }
}

// ─── Context ─────────────────────────────────────────────────────────────────

const HudContext = createContext<{
  hudState: HudState;
  refreshBootstrap: () => Promise<void>;
} | null>(null);

// ─── Provider ────────────────────────────────────────────────────────────────

export function HudProvider({ children }: { children: React.ReactNode }): React.ReactElement {
  const [hudState, dispatch] = useReducer(hudReducer, { phase: "loading" });

  // Re-fetch the bootstrap state (config + snapshots + Claude integration
  // status). Used after installing the Claude collector so the UI reflects the
  // freshly-wired integration without restarting the app.
  const refreshBootstrap = useCallback(async (): Promise<void> => {
    try {
      const state = await getBootstrapState();
      dispatch({ type: "BOOTSTRAP_SUCCESS", payload: state });
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      dispatch({ type: "BOOTSTRAP_ERROR", message });
    }
  }, []);

  useEffect(() => {
    // Collect unlisten functions for cleanup
    const unlisteners: Array<() => void> = [];
    let cancelled = false;

    // Language detection
    const lang = resolveLanguage(navigator.language);
    void i18n.changeLanguage(lang);

    // Set up event subscriptions eagerly so no events are missed
    async function setupSubscriptions(): Promise<void> {
      const unlistenSnapshots = await listen<Record<string, ProviderSnapshot>>(
        "provider-snapshots-changed",
        (event) => {
          if (!cancelled) {
            dispatch({ type: "SNAPSHOTS_CHANGED", snapshots: event.payload });
          }
        },
      );
      unlisteners.push(unlistenSnapshots);

      const unlistenConfig = await listen<AppConfig>("config-changed", (event) => {
        if (!cancelled) {
          dispatch({ type: "CONFIG_CHANGED", config: event.payload });
        }
      });
      unlisteners.push(unlistenConfig);
    }

    async function bootstrap(): Promise<void> {
      try {
        // Subscribe first, then bootstrap to avoid race conditions
        await setupSubscriptions();
        const state = await getBootstrapState();
        if (!cancelled) {
          dispatch({ type: "BOOTSTRAP_SUCCESS", payload: state });
        }
      } catch (err) {
        if (!cancelled) {
          const message =
            err instanceof Error ? err.message : String(err);
          dispatch({ type: "BOOTSTRAP_ERROR", message });
        }
      }
    }

    void bootstrap();

    return () => {
      cancelled = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, []);

  return (
    <HudContext.Provider value={{ hudState, refreshBootstrap }}>{children}</HudContext.Provider>
  );
}

// ─── Hook ─────────────────────────────────────────────────────────────────────

export function useHudContext(): { hudState: HudState; refreshBootstrap: () => Promise<void> } {
  const ctx = useContext(HudContext);
  if (ctx === null) {
    throw new Error("useHudContext must be used within a HudProvider");
  }
  return ctx;
}
