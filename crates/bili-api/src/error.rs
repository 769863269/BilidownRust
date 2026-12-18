use thiserror::Error;

#[derive(Debug, Error)]
pub enum BiliError {
    #[error("HTTP 请求失败: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API 返回错误 code={code}: {message}")]
    Api { code: i64, message: String },
    #[error("JSON 解析失败: {0}")]
    Json(#[from] serde_json::Error),
    #[error("字段缺失或格式异常: {0}")]
    MissingField(String),
    #[error("BV/av 转换失败: {0}")]
    Bvid(#[from] bili_core::BvidError),
    #[error("{0}")]
    InvalidInput(String),
}

pub type Result<T> = std::result::Result<T, BiliError>;
