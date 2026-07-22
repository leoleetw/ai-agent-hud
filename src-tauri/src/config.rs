use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

const CONFIG_FILE_NAME: &str = "config.json";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Light,
    #[default]
    Dark,
    Oled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    English,
    TraditionalChinese,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FirstRunState {
    #[default]
    Pending,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClaudeConsentState {
    #[default]
    NotAsked,
    Accepted,
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPreference {
    pub provider_id: String,
    pub enabled: bool,
    pub collapsed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub schema_version: u32,
    pub refresh_interval_secs: u32,
    pub opacity_percent: u8,
    pub theme: Theme,
    pub show_context_usage: bool,
    pub show_current_model: bool,
    pub language: Language,
    pub always_on_top: bool,
    pub first_run_state: FirstRunState,
    pub claude_consent_state: ClaudeConsentState,
    pub provider_preferences: Vec<ProviderPreference>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            refresh_interval_secs: 20,
            opacity_percent: 90,
            theme: Theme::Dark,
            show_context_usage: true,
            show_current_model: true,
            language: Language::System,
            always_on_top: true,
            first_run_state: FirstRunState::Pending,
            claude_consent_state: ClaudeConsentState::NotAsked,
            provider_preferences: ["claude", "codex", "gemini"]
                .into_iter()
                .map(|provider_id| ProviderPreference {
                    provider_id: provider_id.to_owned(),
                    enabled: true,
                    collapsed: false,
                })
                .collect(),
        }
    }
}

impl AppConfig {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ConfigError::Validation(format!(
                "unsupported schema version: {}",
                self.schema_version
            )));
        }
        if !matches!(self.refresh_interval_secs, 20 | 60 | 120) {
            return Err(ConfigError::Validation(format!(
                "unsupported refresh interval: {}",
                self.refresh_interval_secs
            )));
        }
        if !(20..=100).contains(&self.opacity_percent) {
            return Err(ConfigError::Validation(format!(
                "opacity must be between 20 and 100: {}",
                self.opacity_percent
            )));
        }

        let mut provider_ids = HashSet::new();
        for preference in &self.provider_preferences {
            if preference.provider_id.trim().is_empty() {
                return Err(ConfigError::Validation(
                    "provider id must not be empty".to_owned(),
                ));
            }
            if !provider_ids.insert(preference.provider_id.as_str()) {
                return Err(ConfigError::Validation(format!(
                    "duplicate provider id: {}",
                    preference.provider_id
                )));
            }
        }

        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("configuration I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("configuration serialization failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("configuration validation failed: {0}")]
    Validation(String),
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    app_data_dir: PathBuf,
}

impl ConfigStore {
    pub fn new(app_data_dir: impl AsRef<Path>) -> Self {
        Self {
            app_data_dir: app_data_dir.as_ref().to_owned(),
        }
    }

    pub fn load(&self) -> Result<AppConfig, ConfigError> {
        let config_path = self.config_path();
        let bytes = match fs::read(&config_path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(AppConfig::default())
            }
            Err(error) => return Err(error.into()),
        };

        let config = match serde_json::from_slice::<AppConfig>(&bytes) {
            Ok(config) => config,
            Err(_) => return self.recover_invalid_config(),
        };
        if config.validate().is_err() {
            return self.recover_invalid_config();
        }
        Ok(config)
    }

    pub fn save(&self, config: &AppConfig) -> Result<(), ConfigError> {
        config.validate()?;
        fs::create_dir_all(&self.app_data_dir)?;

        let mut temporary = tempfile::NamedTempFile::new_in(&self.app_data_dir)?;
        serde_json::to_writer_pretty(temporary.as_file_mut(), config)?;
        temporary.as_file_mut().write_all(b"\n")?;
        temporary.as_file_mut().sync_all()?;
        temporary
            .persist(self.config_path())
            .map_err(|error| ConfigError::Io(error.error))?;
        Ok(())
    }

    fn config_path(&self) -> PathBuf {
        self.app_data_dir.join(CONFIG_FILE_NAME)
    }

    fn recover_invalid_config(&self) -> Result<AppConfig, ConfigError> {
        let backup_path = self.next_backup_path();
        fs::rename(self.config_path(), backup_path)?;
        let defaults = AppConfig::default();
        self.save(&defaults)?;
        Ok(defaults)
    }

    fn next_backup_path(&self) -> PathBuf {
        let first = self.app_data_dir.join("config.invalid.json");
        if !first.exists() {
            return first;
        }

        for index in 1_u64.. {
            let candidate = self
                .app_data_dir
                .join(format!("config.invalid.{index}.json"));
            if !candidate.exists() {
                return candidate;
            }
        }
        unreachable!("the backup suffix space is finite but cannot be exhausted")
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AppConfig, ClaudeConsentState, ConfigStore, FirstRunState, Language, ProviderPreference,
        Theme,
    };

    #[test]
    fn defaults_match_product_decisions() {
        let config = AppConfig::default();
        assert_eq!(config.refresh_interval_secs, 20);
        assert_eq!(config.opacity_percent, 90);
        assert!(config.always_on_top);
        assert!(config.show_context_usage);
        assert!(config.show_current_model);
        assert_eq!(config.language, Language::System);
        assert_eq!(config.theme, Theme::Dark);
    }

    #[test]
    fn invalid_config_is_backed_up_and_replaced_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.json"), b"not-json").unwrap();

        let loaded = ConfigStore::new(dir.path()).load().unwrap();

        assert_eq!(loaded, AppConfig::default());
        assert!(dir.path().join("config.invalid.json").exists());
        assert_eq!(
            std::fs::read(dir.path().join("config.invalid.json")).unwrap(),
            b"not-json"
        );
        let replacement: AppConfig =
            serde_json::from_slice(&std::fs::read(dir.path().join("config.json")).unwrap())
                .unwrap();
        assert_eq!(replacement, AppConfig::default());
    }

    #[test]
    fn defaults_include_versioned_states_and_ordered_providers() {
        let config = AppConfig::default();
        assert_eq!(config.schema_version, 1);
        assert_eq!(Theme::default(), Theme::Dark);
        assert_eq!(config.first_run_state, FirstRunState::Pending);
        assert_eq!(config.claude_consent_state, ClaudeConsentState::NotAsked);
        assert_eq!(
            config
                .provider_preferences
                .iter()
                .map(|provider| provider.provider_id.as_str())
                .collect::<Vec<_>>(),
            ["claude", "codex", "gemini"]
        );
        assert!(config
            .provider_preferences
            .iter()
            .all(|provider| provider.enabled && !provider.collapsed));
    }

    #[test]
    fn enums_use_snake_case_wire_values() {
        assert_eq!(
            serde_json::to_string(&Language::TraditionalChinese).unwrap(),
            r#""traditional_chinese""#
        );
        assert_eq!(serde_json::to_string(&Theme::Oled).unwrap(), r#""oled""#);
        assert_eq!(
            serde_json::to_string(&ClaudeConsentState::NotAsked).unwrap(),
            r#""not_asked""#
        );
    }

    #[test]
    fn save_replaces_existing_config_and_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        store.save(&AppConfig::default()).unwrap();

        let mut changed = AppConfig {
            refresh_interval_secs: 60,
            opacity_percent: 20,
            ..AppConfig::default()
        };
        changed.provider_preferences.swap(0, 2);
        store.save(&changed).unwrap();

        assert_eq!(store.load().unwrap(), changed);
    }

    #[test]
    fn semantic_invalid_config_is_backed_up() {
        let dir = tempfile::tempdir().unwrap();
        let invalid = AppConfig {
            opacity_percent: 0,
            ..AppConfig::default()
        };
        std::fs::write(
            dir.path().join("config.json"),
            serde_json::to_vec(&invalid).unwrap(),
        )
        .unwrap();

        assert_eq!(
            ConfigStore::new(dir.path()).load().unwrap(),
            AppConfig::default()
        );
        assert!(dir.path().join("config.invalid.json").exists());
    }

    #[test]
    fn backup_collision_preserves_both_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.invalid.json"), b"older").unwrap();
        std::fs::write(dir.path().join("config.json"), b"newer").unwrap();

        ConfigStore::new(dir.path()).load().unwrap();

        assert_eq!(
            std::fs::read(dir.path().join("config.invalid.json")).unwrap(),
            b"older"
        );
        assert_eq!(
            std::fs::read(dir.path().join("config.invalid.1.json")).unwrap(),
            b"newer"
        );
    }

    #[test]
    fn validation_rejects_unsupported_values_and_provider_ids() {
        for refresh_interval_secs in [0, 21, 121] {
            let invalid = AppConfig {
                refresh_interval_secs,
                ..AppConfig::default()
            };
            assert!(invalid.validate().is_err());
        }

        for opacity_percent in [0, 19, 101] {
            let invalid = AppConfig {
                opacity_percent,
                ..AppConfig::default()
            };
            assert!(invalid.validate().is_err());
        }

        let wrong_version = AppConfig {
            schema_version: 2,
            ..AppConfig::default()
        };
        assert!(wrong_version.validate().is_err());

        let mut empty_id = AppConfig::default();
        empty_id.provider_preferences[0].provider_id.clear();
        assert!(empty_id.validate().is_err());

        let mut duplicate_id = AppConfig::default();
        duplicate_id.provider_preferences.push(ProviderPreference {
            provider_id: "claude".into(),
            enabled: false,
            collapsed: true,
        });
        assert!(duplicate_id.validate().is_err());
    }
}
