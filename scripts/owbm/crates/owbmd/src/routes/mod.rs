pub mod kconfig;
pub mod packages;
pub mod pipelines;
pub mod pty;
pub mod system;
pub mod tasks;
pub mod workspace;

use axum::{http::StatusCode, response::IntoResponse, Json};
use owbm_protocol::rest::ApiError;

pub type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

pub fn api_err(status: StatusCode, code: &str, err: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    (
        status,
        Json(ApiError {
            code: code.to_string(),
            message: format!("{err}"),
        }),
    )
}

pub fn bad_request(err: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    api_err(StatusCode::BAD_REQUEST, "bad_request", err)
}

pub fn conflict(err: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    api_err(StatusCode::CONFLICT, "conflict", err)
}

pub fn not_found(err: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    api_err(StatusCode::NOT_FOUND, "not_found", err)
}

pub fn internal_err(err: impl std::fmt::Display) -> (StatusCode, Json<ApiError>) {
    api_err(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", err)
}

pub fn into_err_response(err: (StatusCode, Json<ApiError>)) -> axum::response::Response {
    err.into_response()
}
