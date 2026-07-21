use crate::domain::ProviderSnapshot;

pub mod claude;
pub mod codex;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshMode {
    Poll,
    FileEvent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AdapterError {
    #[error("provider unavailable")]
    Unavailable,
    #[error("provider refresh timed out")]
    Timeout,
    #[error("provider snapshot parse failed")]
    ParseFailed,
}

impl AdapterError {
    pub fn diagnostic_code(self) -> &'static str {
        match self {
            Self::Unavailable => "provider_unavailable",
            Self::Timeout => "provider_timeout",
            Self::ParseFailed => "parse_failed",
        }
    }
}

#[async_trait::async_trait]
pub trait ProviderAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn mode(&self) -> RefreshMode;
    async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError>;
}
