//! 统一错误类型。所有公共 API 返回 `Result<T, Error>`，错误带上下文便于生产排查。
//! Unified error type. Public APIs return `Result<T, Error>` with context (stage, status_code).

use thiserror::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    InvalidInput,
    NotFound,
    Conflict,
    CapabilityUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapabilityUnavailableReason {
    ForbiddenByProfile,
    UncompiledFeature,
    DisabledByPolicy,
    ForbiddenByPrivacyPolicy,
    PermissionDenied,
}

impl CapabilityUnavailableReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForbiddenByProfile => "forbidden_by_profile",
            Self::UncompiledFeature => "uncompiled_feature",
            Self::DisabledByPolicy => "disabled_by_policy",
            Self::ForbiddenByPrivacyPolicy => "forbidden_by_privacy_policy",
            Self::PermissionDenied => "permission_denied",
        }
    }
}

impl std::fmt::Display for CapabilityUnavailableReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 项目统一错误类型。各层通过 `?` 与 `.map_err()` 收敛；stage 为编译期字面量，避免错误路径堆分配。
/// Project-wide error. Use `?` and `.map_err()` with meaningful stage; no unwrap/expect in production paths.
#[derive(Error, Debug)]
pub enum Error {
    #[error("NVS (stage: {stage})")]
    Nvs {
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
        stage: &'static str,
    },

    #[error("storage (stage: {stage})")]
    Storage {
        #[source]
        source: Option<Box<dyn std::error::Error + Send + Sync>>,
        stage: &'static str,
    },

    #[error("config: {message} (stage: {stage})")]
    Config {
        message: String,
        stage: &'static str,
    },

    /// A complete model response failed a bounded output contract. The code
    /// identifies the failure without retaining model text or private input.
    #[error("malformed model output: {reason_code} (stage: {stage})")]
    MalformedModelOutput {
        stage: &'static str,
        reason_code: &'static str,
    },

    #[error("invalid input: {message} (stage: {stage})")]
    InvalidInput {
        message: String,
        stage: &'static str,
    },

    #[error("not found: {message} (stage: {stage})")]
    NotFound {
        message: String,
        stage: &'static str,
    },

    #[error("conflict: {message} (stage: {stage})")]
    Conflict {
        message: String,
        stage: &'static str,
    },

    #[error("capability unavailable: {capability} ({reason}) (stage: {stage})")]
    CapabilityUnavailable {
        stage: &'static str,
        capability: &'static str,
        reason: CapabilityUnavailableReason,
    },

    #[error("IO: {source} (stage: {stage})")]
    Io {
        #[source]
        source: std::io::Error,
        stage: &'static str,
    },

    #[error("ESP-IDF: code={code} (stage: {stage})")]
    Esp { code: i32, stage: &'static str },

    #[error("HTTP: status={status_code} (stage: {stage})")]
    Http {
        status_code: u16,
        stage: &'static str,
    },

    #[error("other: {source} (stage: {stage})")]
    Other {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
        stage: &'static str,
    },
}

impl Error {
    fn nested_memory_error(&self) -> Option<&Error> {
        match self {
            Error::Nvs {
                source: Some(source),
                ..
            }
            | Error::Storage {
                source: Some(source),
                ..
            }
            | Error::Other { source, .. } => source.downcast_ref::<Error>(),
            _ => None,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn nvs_stage(stage: &'static str) -> Self {
        Error::Nvs {
            source: None,
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn nvs(
        stage: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Error::Nvs {
            source: Some(Box::new(source)),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn storage_stage(stage: &'static str) -> Self {
        Error::Storage {
            source: None,
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn storage(
        stage: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> Self {
        Error::Storage {
            source: Some(Box::new(source)),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn config(stage: &'static str, message: impl Into<String>) -> Self {
        Error::Config {
            message: message.into(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn config_code(stage: &'static str, code: &'static str) -> Self {
        Error::Config {
            message: code.to_owned(),
            stage,
        }
    }

    pub const fn malformed_model_output(stage: &'static str, reason_code: &'static str) -> Self {
        Error::MalformedModelOutput { stage, reason_code }
    }

    #[cold]
    #[inline(never)]
    pub fn invalid_input(stage: &'static str, message: impl Into<String>) -> Self {
        Error::InvalidInput {
            message: message.into(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn invalid_input_code(stage: &'static str, code: &'static str) -> Self {
        Error::InvalidInput {
            message: code.to_owned(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn not_found(stage: &'static str, message: impl Into<String>) -> Self {
        Error::NotFound {
            message: message.into(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn conflict(stage: &'static str, message: impl Into<String>) -> Self {
        Error::Conflict {
            message: message.into(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn conflict_code(stage: &'static str, code: &'static str) -> Self {
        Error::Conflict {
            message: code.to_owned(),
            stage,
        }
    }

    #[cold]
    #[inline(never)]
    pub const fn capability_unavailable(
        stage: &'static str,
        capability: &'static str,
        reason: CapabilityUnavailableReason,
    ) -> Self {
        Error::CapabilityUnavailable {
            stage,
            capability,
            reason,
        }
    }

    #[cold]
    #[inline(never)]
    pub fn io(stage: &'static str, source: std::io::Error) -> Self {
        Error::Io { source, stage }
    }

    #[cold]
    #[inline(never)]
    pub fn esp(stage: &'static str, code: i32) -> Self {
        Error::Esp { code, stage }
    }

    #[cold]
    #[inline(never)]
    pub fn http(stage: &'static str, status_code: u16) -> Self {
        Error::Http { status_code, stage }
    }

    /// 返回错误的 stage 字符串，便于日志与监控。
    pub fn stage(&self) -> &'static str {
        match self {
            Error::Nvs { stage, .. } => stage,
            Error::Storage { stage, .. } => stage,
            Error::Config { stage, .. } => stage,
            Error::MalformedModelOutput { stage, .. } => stage,
            Error::InvalidInput { stage, .. } => stage,
            Error::NotFound { stage, .. } => stage,
            Error::Conflict { stage, .. } => stage,
            Error::CapabilityUnavailable { stage, .. } => stage,
            Error::Io { stage, .. } => stage,
            Error::Esp { stage, .. } => stage,
            Error::Http { stage, .. } => stage,
            Error::Other { stage, .. } => stage,
        }
    }

    pub fn class(&self) -> Option<ErrorClass> {
        match self {
            Error::InvalidInput { .. } => Some(ErrorClass::InvalidInput),
            Error::NotFound { .. } => Some(ErrorClass::NotFound),
            Error::Conflict { .. } => Some(ErrorClass::Conflict),
            Error::CapabilityUnavailable { .. } => Some(ErrorClass::CapabilityUnavailable),
            _ => self.nested_memory_error().and_then(Error::class),
        }
    }

    /// 是否为 TLS 准入相关错误（供退避/重试判定）。
    pub fn is_tls_admission(&self) -> bool {
        self.stage() == "tls_admission"
            || self
                .nested_memory_error()
                .is_some_and(|source| source.is_tls_admission())
    }

    /// 是否为连接层失败（TLS 握手超时、socket 连接失败等）。
    /// 此类错误短时间重试大概率仍会失败，应快速失败而非级联阻塞。
    pub fn is_connect_error(&self) -> bool {
        let local = match self {
            Error::Io { stage, .. } | Error::Other { stage, .. } => matches!(
                *stage,
                "http_post_request"
                    | "http_get_request"
                    | "http_post_submit"
                    | "http_get_submit"
                    | "http_client_replace"
                    | "http_read"
            ),
            _ => false,
        };
        local
            || self
                .nested_memory_error()
                .is_some_and(|source| source.is_connect_error())
    }

    pub fn http_status_code(&self) -> Option<u16> {
        match self {
            Error::Http { status_code, .. } => Some(*status_code),
            _ => None,
        }
    }

    pub fn is_retryable_upstream(&self) -> bool {
        if self.is_tls_admission() || self.is_connect_error() {
            return true;
        }
        matches!(
            self.http_status_code(),
            Some(408 | 409 | 425 | 429) | Some(500..=599)
        )
    }

    pub fn metrics_stage(&self) -> &'static str {
        if self.stage() == "tls_admission" || self.is_connect_error() {
            return self.stage();
        }
        self.nested_memory_error()
            .map(|source| source.metrics_stage())
            .unwrap_or_else(|| self.stage())
    }

    /// 覆盖 stage 并返回同一变体，便于保留 Config/Http 等判别用于监控与排查。
    pub fn with_stage(self, stage: &'static str) -> Self {
        match self {
            Error::Nvs { source, .. } => Error::Nvs { source, stage },
            Error::Storage { source, .. } => Error::Storage { source, stage },
            Error::Config { message, .. } => Error::Config { message, stage },
            Error::MalformedModelOutput { reason_code, .. } => {
                Error::MalformedModelOutput { stage, reason_code }
            }
            Error::InvalidInput { message, .. } => Error::InvalidInput { message, stage },
            Error::NotFound { message, .. } => Error::NotFound { message, stage },
            Error::Conflict { message, .. } => Error::Conflict { message, stage },
            Error::CapabilityUnavailable {
                capability, reason, ..
            } => Error::CapabilityUnavailable {
                stage,
                capability,
                reason,
            },
            Error::Io { source, .. } => Error::Io { source, stage },
            Error::Esp { code, .. } => Error::Esp { code, stage },
            Error::Http { status_code, .. } => Error::Http { status_code, stage },
            Error::Other { source, .. } => Error::Other { source, stage },
        }
    }
}

/// 简化 `Result<T, Error>` 类型别名。
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::{Error, ErrorClass};

    #[test]
    fn domain_error_classes_do_not_impersonate_http_failures() {
        let invalid = Error::invalid_input("owner_locator", "invalid");
        let missing = Error::not_found("owner_locator", "missing");
        let stale = Error::conflict("owner_locator", "stale");
        let unavailable = Error::capability_unavailable(
            "perception_runtime",
            "visual_perception",
            super::CapabilityUnavailableReason::ForbiddenByProfile,
        );

        assert_eq!(invalid.class(), Some(ErrorClass::InvalidInput));
        assert_eq!(missing.class(), Some(ErrorClass::NotFound));
        assert_eq!(stale.class(), Some(ErrorClass::Conflict));
        assert_eq!(unavailable.class(), Some(ErrorClass::CapabilityUnavailable));
        assert_eq!(unavailable.stage(), "perception_runtime");
        assert_eq!(
            unavailable.to_string(),
            "capability unavailable: visual_perception (forbidden_by_profile) (stage: perception_runtime)"
        );
        let restaged = unavailable.with_stage("visual_memory_management");
        assert_eq!(restaged.stage(), "visual_memory_management");
        assert_eq!(restaged.class(), Some(ErrorClass::CapabilityUnavailable));
        assert_eq!(stale.http_status_code(), None);
    }

    #[test]
    fn http_status_is_not_classified_as_connect_error() {
        let err = Error::Http {
            status_code: 400,
            stage: "http_post_request",
        };
        assert!(!err.is_connect_error());
        assert_eq!(err.http_status_code(), Some(400));
        assert!(!err.is_retryable_upstream());
    }

    #[test]
    fn retryable_http_statuses_are_marked_retryable() {
        let err = Error::Http {
            status_code: 429,
            stage: "llm_http_status",
        };
        assert!(err.is_retryable_upstream());
    }

    #[test]
    fn wrapped_tls_admission_error_stays_retryable() {
        let err = Error::Other {
            source: Box::new(Error::config("tls_admission", "largest block too small")),
            stage: "llm_request",
        };
        assert!(err.is_tls_admission());
        assert!(err.is_retryable_upstream());
    }

    #[test]
    fn http_submit_stages_are_retryable_connect_errors() {
        for stage in ["http_post_submit", "http_get_submit"] {
            let err = Error::Io {
                source: std::io::Error::other("socket submit failed"),
                stage,
            };
            assert!(err.is_connect_error(), "{stage} should be a connect error");
            assert!(err.is_retryable_upstream(), "{stage} should be retryable");
        }
    }
}
