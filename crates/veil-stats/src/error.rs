use thiserror::Error;

/// Errors emitted by the `veil-stats` hardware telemetry service.
#[derive(Debug, Error)]
pub enum StatsError {
    #[error("StatsService::start must be invoked inside an active Tokio runtime")]
    NoTokioRuntime,
}
