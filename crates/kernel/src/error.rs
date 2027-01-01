//! Error answers: `{"error": string, "code"?: string}` (ApiErrorResponse), some with more fields. Internal failures are
//! answered with a generic message and `INTERNAL_ERROR`; their details go to the log only.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::logging;

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub message: String,
    pub code: Option<&'static str>,
    /// More fields of the answer.
    more: Vec<(&'static str, Value)>,
    /// Never sent to the client.
    detail: Option<String>,
}

impl ApiError {
    pub fn new(status: StatusCode, message: impl Into<String>, code: Option<&'static str>) -> Self {
        ApiError { status, message: message.into(), code, more: Vec::new(), detail: None }
    }
    /// Also says `value` as `name`.
    pub fn with(mut self, name: &'static str, value: impl Into<Value>) -> Self {
        self.more.push((name, value.into()));
        self
    }
    /// What [`ApiError::with`] put into it as `name`.
    #[cfg(test)]
    pub fn also(&self, name: &str) -> Option<&Value> {
        self.more.iter().rfind(|more| more.0 == name).map(|more| &more.1)
    }
    pub fn bad_request(message: impl Into<String>, code: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message, Some(code))
    }
    pub fn not_found(message: impl Into<String>, code: Option<&'static str>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message, code)
    }
    pub fn session_not_found() -> Self {
        Self::not_found("会话不存在", Some("SESSION_NOT_FOUND"))
    }
    pub fn conflict(message: impl Into<String>, code: Option<&'static str>) -> Self {
        Self::new(StatusCode::CONFLICT, message, code)
    }
    pub fn internal(detail: impl Into<String>) -> Self {
        ApiError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "内核内部错误".into(),
            code: Some("INTERNAL_ERROR"),
            more: Vec::new(),
            detail: Some(detail.into()),
        }
    }
    /// The same error in words for the user; what it said before goes into the log.
    pub fn retold(self, message: impl Into<String>, code: &'static str) -> Self {
        let detail = self.detail.or(Some(self.message));
        ApiError { status: self.status, message: message.into(), code: Some(code), more: self.more, detail }
    }
    /// What the user is told when this came of `doing`: what it says itself, except that an internal failure says nothing
    /// anybody can use. That one is told as what failed, and what it was goes into the log.
    pub fn told_of(self, doing: &str) -> String {
        let Some(detail) = self.detail else { return self.message };
        logging::error("KERNEL", "内部步骤出错", json!({ "step": doing, "detail": detail }));
        // `retold` has words for the user, whatever is behind them.
        if self.status == StatusCode::INTERNAL_SERVER_ERROR { format!("{doing}时出错") } else { self.message }
    }
    /// Internal detail for server-side logs only; never sent to clients.
    pub fn log_detail(&self) -> &str {
        self.detail.as_deref().unwrap_or(&self.message)
    }
    pub fn unavailable() -> Self {
        Self::internal("database thread is not running")
    }
    pub fn not_implemented() -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, "Rust 内核暂未实现此接口", Some("NOT_IMPLEMENTED"))
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(error: rusqlite::Error) -> Self {
        ApiError::internal(format!("sqlite: {error}"))
    }
}

impl From<std::io::Error> for ApiError {
    fn from(error: std::io::Error) -> Self {
        ApiError::internal(format!("io: {error}"))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Some(detail) = &self.detail {
            logging::error("HTTP", "请求处理异常", json!({ "status": self.status.as_u16(), "detail": detail }));
        }
        let mut body = match self.code {
            Some(code) => json!({ "error": self.message, "code": code }),
            None => json!({ "error": self.message }),
        };
        for (name, value) in self.more {
            body[name] = value;
        }
        (self.status, axum::Json(body)).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_errors_hide_their_detail() {
        let error = ApiError::internal("no such table: secret_path /home/x/.agenthub/history.db");
        assert_eq!(error.message, "内核内部错误");
        assert_eq!(error.code, Some("INTERNAL_ERROR"));
        assert!(!error.message.contains("history.db"));
        assert_eq!(error.told_of("保存任务"), "保存任务时出错");
        assert_eq!(ApiError::conflict("方案版本已变化", None).told_of("保存任务"), "方案版本已变化");
        let mut retold = ApiError::internal("no such column").retold("组织架构读不出来", "ORG_UNREADABLE");
        retold.status = StatusCode::CONFLICT;
        assert_eq!(retold.told_of("读取派工设置"), "组织架构读不出来");
    }
}
