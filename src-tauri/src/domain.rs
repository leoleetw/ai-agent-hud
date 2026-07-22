use std::collections::HashSet;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    FiveHour,
    Weekly,
}

impl LimitKind {
    fn label_key(self) -> &'static str {
        match self {
            Self::FiveHour => "five_hour",
            Self::Weekly => "weekly",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Ready,
    WaitingForData,
    Stale,
    NotInstalled,
    AuthExpired,
    Unavailable,
    ParseFailed,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainError {
    InvalidPercentage,
    EmptyProviderId,
    EmptyDisplayName,
    InvalidTimestamp,
    InvalidLabelKey,
    DuplicateLimitKind,
    InvalidDiagnosticCode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLimit {
    pub kind: LimitKind,
    pub label_key: String,
    pub used_percentage: f64,
    pub resets_at: Option<String>,
    pub window_duration_minutes: Option<u32>,
}

impl UsageLimit {
    pub fn new(
        kind: LimitKind,
        used_percentage: f64,
        resets_at: Option<String>,
        window_duration_minutes: Option<u32>,
    ) -> Result<Self, DomainError> {
        if !used_percentage.is_finite() || !(0.0..=100.0).contains(&used_percentage) {
            return Err(DomainError::InvalidPercentage);
        }

        let limit = Self {
            kind,
            label_key: kind.label_key().to_owned(),
            used_percentage,
            resets_at,
            window_duration_minutes,
        };
        limit.validate()?;
        Ok(limit)
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.used_percentage.is_finite() || !(0.0..=100.0).contains(&self.used_percentage) {
            return Err(DomainError::InvalidPercentage);
        }
        if self.label_key != self.kind.label_key() {
            return Err(DomainError::InvalidLabelKey);
        }
        validate_timestamp(&self.resets_at)?;
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSnapshot {
    pub provider_id: String,
    pub display_name: String,
    pub detected: bool,
    pub enabled: bool,
    pub version: Option<String>,
    #[serde(default)]
    pub current_model: Option<String>,
    #[serde(default)]
    pub context_usage_percentage: Option<f64>,
    #[serde(default)]
    pub context_used_tokens: Option<u64>,
    #[serde(default)]
    pub context_window_tokens: Option<u64>,
    pub status: ProviderStatus,
    pub limits: Vec<UsageLimit>,
    pub observed_at: Option<String>,
    pub collected_at: Option<String>,
    pub diagnostic_code: Option<String>,
}

impl ProviderSnapshot {
    pub fn ready(provider_id: impl Into<String>, limits: Vec<UsageLimit>) -> Self {
        let provider_id = provider_id.into();

        Self {
            display_name: provider_id.clone(),
            provider_id,
            detected: true,
            enabled: true,
            version: None,
            current_model: None,
            context_usage_percentage: None,
            context_used_tokens: None,
            context_window_tokens: None,
            status: ProviderStatus::Ready,
            limits,
            observed_at: None,
            collected_at: None,
            diagnostic_code: None,
        }
    }

    pub fn not_installed(provider_id: impl Into<String>) -> Self {
        let provider_id = provider_id.into();

        Self {
            display_name: provider_id.clone(),
            provider_id,
            detected: false,
            enabled: true,
            version: None,
            current_model: None,
            context_usage_percentage: None,
            context_used_tokens: None,
            context_window_tokens: None,
            status: ProviderStatus::NotInstalled,
            limits: Vec::new(),
            observed_at: None,
            collected_at: None,
            diagnostic_code: Some("provider_not_installed".to_owned()),
        }
    }

    pub fn validate(&self) -> Result<(), DomainError> {
        if self.provider_id.trim().is_empty() {
            return Err(DomainError::EmptyProviderId);
        }
        if self.display_name.trim().is_empty() {
            return Err(DomainError::EmptyDisplayName);
        }
        if let Some(context_usage_percentage) = self.context_usage_percentage {
            if !context_usage_percentage.is_finite()
                || !(0.0..=100.0).contains(&context_usage_percentage)
            {
                return Err(DomainError::InvalidPercentage);
            }
        }

        let mut kinds = HashSet::new();
        for limit in &self.limits {
            limit.validate()?;
            if !kinds.insert(limit.kind) {
                return Err(DomainError::DuplicateLimitKind);
            }
        }

        validate_timestamp(&self.observed_at)?;
        validate_timestamp(&self.collected_at)?;
        if let Some(code) = &self.diagnostic_code {
            if code.is_empty()
                || code.len() > 64
                || !code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
            {
                return Err(DomainError::InvalidDiagnosticCode);
            }
        }
        Ok(())
    }
}

fn validate_timestamp(timestamp: &Option<String>) -> Result<(), DomainError> {
    if timestamp
        .as_deref()
        .is_some_and(|value| chrono::DateTime::parse_from_rfc3339(value).is_err())
    {
        Err(DomainError::InvalidTimestamp)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_usage_outside_zero_to_one_hundred() {
        assert!(UsageLimit::new(LimitKind::FiveHour, 101.0, None, Some(300)).is_err());
        assert!(UsageLimit::new(LimitKind::Weekly, f64::NAN, None, None).is_err());
    }

    #[test]
    fn permits_snapshot_without_five_hour_limit() {
        let snapshot = ProviderSnapshot::ready(
            "codex",
            vec![UsageLimit::new(LimitKind::Weekly, 31.0, None, Some(10_080)).unwrap()],
        );

        assert_eq!(snapshot.limits.len(), 1);
    }

    #[test]
    fn serializes_provider_status_variants_as_snake_case() {
        let cases = [
            (ProviderStatus::Ready, "\"ready\""),
            (ProviderStatus::WaitingForData, "\"waiting_for_data\""),
            (ProviderStatus::Stale, "\"stale\""),
            (ProviderStatus::NotInstalled, "\"not_installed\""),
            (ProviderStatus::AuthExpired, "\"auth_expired\""),
            (ProviderStatus::Unavailable, "\"unavailable\""),
            (ProviderStatus::ParseFailed, "\"parse_failed\""),
            (ProviderStatus::Disabled, "\"disabled\""),
        ];

        for (status, expected) in cases {
            assert_eq!(serde_json::to_string(&status).unwrap(), expected);
        }
    }

    #[test]
    fn validates_snapshot_fields_even_when_construction_is_bypassed() {
        let mut snapshot = ProviderSnapshot::ready("codex", vec![]);
        snapshot.provider_id = " ".to_owned();
        assert_eq!(snapshot.validate(), Err(DomainError::EmptyProviderId));

        let mut snapshot = ProviderSnapshot::ready("codex", vec![]);
        snapshot.display_name.clear();
        assert_eq!(snapshot.validate(), Err(DomainError::EmptyDisplayName));

        for percentage in [f64::NAN, f64::INFINITY, 101.0] {
            let mut snapshot = ProviderSnapshot::ready("codex", vec![]);
            snapshot.limits.push(UsageLimit {
                kind: LimitKind::FiveHour,
                label_key: "five_hour".to_owned(),
                used_percentage: percentage,
                resets_at: None,
                window_duration_minutes: None,
            });
            assert_eq!(snapshot.validate(), Err(DomainError::InvalidPercentage));
        }
    }

    #[test]
    fn validates_timestamps_labels_unique_kinds_and_diagnostic_codes() {
        let valid_time = "2026-07-20T12:34:56+08:00".to_owned();
        let mut snapshot = ProviderSnapshot::ready(
            "codex",
            vec![UsageLimit {
                kind: LimitKind::FiveHour,
                label_key: "five_hour".to_owned(),
                used_percentage: 10.0,
                resets_at: Some(valid_time.clone()),
                window_duration_minutes: Some(300),
            }],
        );
        snapshot.observed_at = Some(valid_time.clone());
        snapshot.collected_at = Some(valid_time);
        snapshot.diagnostic_code = Some("provider_waiting_2".to_owned());
        assert_eq!(snapshot.validate(), Ok(()));

        for field in ["resets_at", "observed_at", "collected_at"] {
            let mut invalid = snapshot.clone();
            match field {
                "resets_at" => invalid.limits[0].resets_at = Some("yesterday".to_owned()),
                "observed_at" => invalid.observed_at = Some("yesterday".to_owned()),
                "collected_at" => invalid.collected_at = Some("yesterday".to_owned()),
                _ => unreachable!(),
            }
            assert_eq!(invalid.validate(), Err(DomainError::InvalidTimestamp));
        }

        let mut wrong_label = snapshot.clone();
        wrong_label.limits[0].label_key = "weekly".to_owned();
        assert_eq!(wrong_label.validate(), Err(DomainError::InvalidLabelKey));

        let mut duplicate = snapshot.clone();
        duplicate.limits.push(duplicate.limits[0].clone());
        assert_eq!(duplicate.validate(), Err(DomainError::DuplicateLimitKind));

        for code in ["UPPER_CASE", "has-hyphen", "", &"a".repeat(65)] {
            let mut invalid = snapshot.clone();
            invalid.diagnostic_code = Some(code.to_owned());
            assert_eq!(invalid.validate(), Err(DomainError::InvalidDiagnosticCode));
        }
    }
}
