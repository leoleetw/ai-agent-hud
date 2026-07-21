import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

import { invoke } from "@tauri-apps/api/core";
import type { AppConfig } from "../domain/provider";
import {
  exitApp,
  getBootstrapState,
  installClaudeCollector,
  manualRefresh,
  restoreClaudeCollector,
  showSettings,
  updateSettings,
} from "./hud";

const mockInvoke = vi.mocked(invoke);

describe("hud API", () => {
  beforeEach(() => vi.clearAllMocks());

  it("getBootstrapState calls get_bootstrap_state with no args", async () => {
    mockInvoke.mockResolvedValue({
      snapshots: {},
      config: {},
      claude_integration: { installed: false },
    });
    await getBootstrapState();
    expect(mockInvoke).toHaveBeenCalledWith("get_bootstrap_state");
    expect(mockInvoke).toHaveBeenCalledTimes(1);
  });

  it("manualRefresh calls manual_refresh with no args", async () => {
    mockInvoke.mockResolvedValue(undefined);
    await manualRefresh();
    expect(mockInvoke).toHaveBeenCalledWith("manual_refresh");
  });

  it("updateSettings calls update_settings with config payload using snake_case key", async () => {
    mockInvoke.mockResolvedValue(undefined);
    const config = {
      schema_version: 1,
      refresh_interval_secs: 20,
      opacity_percent: 92,
    } as AppConfig;
    await updateSettings(config);
    expect(mockInvoke).toHaveBeenCalledWith("update_settings", { config });
  });

  it("installClaudeCollector calls install_claude_collector with no args", async () => {
    mockInvoke.mockResolvedValue("installed");
    const result = await installClaudeCollector();
    expect(mockInvoke).toHaveBeenCalledWith("install_claude_collector");
    expect(result).toBe("installed");
  });

  it("restoreClaudeCollector calls restore_claude_collector with no args", async () => {
    mockInvoke.mockResolvedValue("restored");
    const result = await restoreClaudeCollector();
    expect(mockInvoke).toHaveBeenCalledWith("restore_claude_collector");
    expect(result).toBe("restored");
  });

  it("showSettings calls show_settings with no args", async () => {
    mockInvoke.mockResolvedValue(undefined);
    await showSettings();
    expect(mockInvoke).toHaveBeenCalledWith("show_settings");
  });

  it("exitApp calls exit_app with no args", async () => {
    mockInvoke.mockResolvedValue(undefined);
    await exitApp();
    expect(mockInvoke).toHaveBeenCalledWith("exit_app");
  });
});
