import { invoke } from "@tauri-apps/api/core";

import type {
  AppConfig,
  BootstrapState,
  ClaudeIntegrationStatus,
} from "../domain/provider";

export type { AppConfig, BootstrapState, ClaudeIntegrationStatus };

export type InstallOutcome = "installed" | "already_installed" | "conflict";
export type RestoreOutcome = "restored" | "not_installed" | "user_modified";

export async function getBootstrapState(): Promise<BootstrapState> {
  return invoke("get_bootstrap_state");
}

export async function manualRefresh(): Promise<void> {
  return invoke("manual_refresh");
}

export async function updateSettings(config: AppConfig): Promise<void> {
  return invoke("update_settings", { config });
}

export async function installClaudeCollector(): Promise<InstallOutcome> {
  return invoke("install_claude_collector");
}

export async function restoreClaudeCollector(): Promise<RestoreOutcome> {
  return invoke("restore_claude_collector");
}

export async function showSettings(): Promise<void> {
  return invoke("show_settings");
}

export async function exitApp(): Promise<void> {
  return invoke("exit_app");
}

export async function setControlsLocked(locked: boolean): Promise<void> {
  return invoke("set_controls_locked", { locked });
}
