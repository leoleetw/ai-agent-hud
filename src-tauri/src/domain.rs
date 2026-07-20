use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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
    NotInstalled,
    Unavailable,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainError {
    InvalidPercentage,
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

        Ok(Self {
            kind,
            label_key: kind.label_key().to_owned(),
            used_percentage,
            resets_at,
            window_duration_minutes,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSnapshot {
    pub provider_id: String,
    pub display_name: String,
    pub detected: bool,
    pub enabled: bool,
    pub version: Option<String>,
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
            status: ProviderStatus::Ready,
            limits,
            observed_at: None,
            collected_at: None,
            diagnostic_code: None,
        }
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
            (ProviderStatus::NotInstalled, "\"not_installed\""),
            (ProviderStatus::Unavailable, "\"unavailable\""),
            (ProviderStatus::Stale, "\"stale\""),
        ];

        for (status, expected) in cases {
            assert_eq!(serde_json::to_string(&status).unwrap(), expected);
        }
    }
}
