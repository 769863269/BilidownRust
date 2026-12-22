//! B 站 API 客户端：封装 nav / view / playurl 等接口，统一处理 WBI 签名。

pub mod buvid;
pub mod client;
pub mod error;
pub mod gate;
pub mod login;
pub mod update;

pub use buvid::Buvid;
pub use client::{
    clear_nav_cache, extract_aid, extract_bvid, resolve_bvid, BiliClient, PlayUrlResult, SubtitleTrack,
};
pub use error::BiliError;
pub use gate::ApiGate;
pub use login::{extract_cookie_value, LoginClient, PollState, QrCode, LOGIN_COOKIE_KEYS};
