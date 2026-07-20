export type LimitKind = "five_hour" | "weekly";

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
  readonly status: ProviderStatus;
  readonly limits: readonly UsageLimit[];
  readonly observed_at: string | null;
  readonly collected_at: string | null;
  readonly diagnostic_code: string | null;
}
