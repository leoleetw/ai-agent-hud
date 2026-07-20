use crate::domain::ProviderSnapshot;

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
}

impl AdapterError {
    pub fn diagnostic_code(self) -> &'static str {
        match self {
            Self::Unavailable => "provider_unavailable",
            Self::Timeout => "provider_timeout",
        }
    }
}

#[async_trait::async_trait]
pub trait ProviderAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn mode(&self) -> RefreshMode;
    async fn refresh(&self) -> Result<ProviderSnapshot, AdapterError>;
}
