export type LimitKind = "five_hour" | "weekly";

export type Theme = "system" | "light" | "dark" | "oled";
export type Language = "system" | "english" | "traditional_chinese";
export type FirstRunState = "pending" | "completed";
export type ClaudeConsentState = "not_asked" | "accepted" | "declined";

export interface ProviderPreference {
  readonly provider_id: string;
  readonly enabled: boolean;
  readonly collapsed: boolean;
}

export interface AppConfig {
  readonly schema_version: number;
  readonly refresh_interval_secs: number;
  readonly opacity_percent: number;
  readonly theme: Theme;
  readonly show_context_usage?: boolean;
  readonly show_current_model?: boolean;
  readonly language: Language;
  readonly always_on_top: boolean;
  readonly first_run_state: FirstRunState;
  readonly claude_consent_state: ClaudeConsentState;
  readonly provider_preferences: readonly ProviderPreference[];
}

export interface ClaudeIntegrationStatus {
  readonly installed: boolean;
}

export interface BootstrapState {
  readonly snapshots: Record<string, ProviderSnapshot>;
  readonly config: AppConfig;
  readonly claude_integration: ClaudeIntegrationStatus;
}

export type ProviderStatus =
  | "ready"
  | "waiting_for_data"
  | "stale"
  | "not_installed"
  | "auth_expired"
  | "unavailable"
  | "parse_failed"
  | "disabled";

export interface UsageLimit {
  readonly kind: LimitKind;
  readonly label_key: string;
  readonly used_percentage: number;
  readonly resets_at: string | null;
  readonly window_duration_minutes: number | null;
}

export interface ProviderSnapshot {
  readonly provider_id: string;
  readonly display_name: string;
  readonly detected: boolean;
  readonly enabled: boolean;
  readonly version: string | null;
  readonly current_model?: string | null;
  readonly context_usage_percentage?: number | null;
  readonly context_used_tokens?: number | null;
  readonly context_window_tokens?: number | null;
  readonly status: ProviderStatus;
  readonly limits: readonly UsageLimit[];
  readonly observed_at: string | null;
  readonly collected_at: string | null;
  readonly diagnostic_code: string | null;
}
