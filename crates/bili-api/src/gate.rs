//! API 请求闸门：防止对 B 站接口的过度调用触发风控限流。
//!
//! - 进程级共享：解析、取流、登录校验、指纹获取等所有 API 请求走同一个闸门；
//! - 最小请求间隔（默认 250ms）+ 最大并发（默认 4），避免瞬时突发；
//! - 一旦接口返回限流/风控信号（业务码 -412/-509/-799 或 HTTP 412/429/503），
//!   全局进入冷却（5s 起步，连续触发指数退避，上限 60s），冷却期内所有请求自动等待；
//! - 冷却等级在 5 分钟无新的风控后自动衰减。

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 全局最小请求间隔。
pub const DEFAULT_MIN_INTERVAL: Duration = Duration::from_millis(250);
/// 全局最大同时在途请求数。
pub const DEFAULT_MAX_CONCURRENT: usize = 4;
/// 首次触发风控后的冷却时长。
pub const DEFAULT_BASE_COOLDOWN: Duration = Duration::from_secs(5);
/// 冷却时长上限。
pub const DEFAULT_MAX_COOLDOWN: Duration = Duration::from_secs(60);
/// 无新风控多久后衰减冷却等级。
const PENALTY_DECAY: Duration = Duration::from_secs(300);

#[derive(Debug)]
struct GateState {
    /// 下一个请求最早可发送的时刻（最小间隔控制）。
    next_allowed: Instant,
    /// 风控冷却截止时刻。
    cooldown_until: Option<Instant>,
    /// 当前在途（已放行、尚未拿到响应头）的请求数。
    in_flight: usize,
    /// 连续触发的冷却等级（0 表示未触发）。
    penalty_level: u32,
    /// 最近一次触发风控的时刻。
    last_penalty: Option<Instant>,
}

/// 一次请求许可；Drop 时释放在途计数。
pub struct Permit<'a> {
    gate: &'a ApiGate,
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if let Ok(mut st) = self.gate.state.lock() {
            st.in_flight = st.in_flight.saturating_sub(1);
        }
    }
}

/// 闸门状态快照（用于测试与诊断）。
#[derive(Debug, Clone)]
pub struct GateStats {
    pub in_flight: usize,
    pub max_concurrent: usize,
    pub penalty_level: u32,
    pub cooldown_remaining: Option<Duration>,
    pub next_allowed_in: Duration,
}

/// API 请求闸门（可通过 `ApiGate::new` 创建独立实例用于测试）。
pub struct ApiGate {
    state: Mutex<GateState>,
    min_interval: Duration,
    max_concurrent: usize,
    base_cooldown: Duration,
    max_cooldown: Duration,
}

impl ApiGate {
    pub fn new(
        min_interval: Duration,
        max_concurrent: usize,
        base_cooldown: Duration,
        max_cooldown: Duration,
    ) -> Self {
        let now = Instant::now();
        Self {
            state: Mutex::new(GateState {
                next_allowed: now,
                cooldown_until: None,
                in_flight: 0,
                penalty_level: 0,
                last_penalty: None,
            }),
            min_interval,
            max_concurrent: max_concurrent.max(1),
            base_cooldown,
            max_cooldown: max_cooldown.max(base_cooldown),
        }
    }

    /// 尝试占用一个请求名额：返回 `None` 表示放行，`Some(等待时长)` 表示需要等待。
    fn try_reserve(&self, st: &mut GateState, now: Instant) -> Option<Duration> {
        if now < st.next_allowed {
            return Some(st.next_allowed - now);
        }
        st.in_flight += 1;
        st.next_allowed = now + self.min_interval;
        None
    }

    /// 获取一次请求许可（异步等待直到可以发送）。
    pub async fn acquire(&self) -> Permit<'_> {
        loop {
            let wait = {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                // 长时间没有新的风控 → 衰减冷却等级
                if let Some(lp) = st.last_penalty {
                    if st.penalty_level > 0
                        && lp.elapsed() >= PENALTY_DECAY
                        && st.cooldown_until.map_or(true, |u| now >= u)
                    {
                        st.penalty_level = 0;
                        st.last_penalty = None;
                        st.cooldown_until = None;
                    }
                }
                if st.in_flight >= self.max_concurrent {
                    Some(Duration::from_millis(50))
                } else {
                    let cooling = st.cooldown_until.and_then(|until| {
                        if now < until {
                            Some(until - now)
                        } else {
                            st.cooldown_until = None;
                            None
                        }
                    });
                    if let Some(cd) = cooling {
                        Some(cd)
                    } else {
                        self.try_reserve(&mut st, now)
                    }
                }
            };
            match wait {
                Some(d) => tokio::time::sleep(d).await,
                None => return Permit { gate: self },
            }
        }
    }

    /// 记录一次限流/风控响应：全局进入冷却，连续触发指数退避。
    pub fn penalize(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        st.penalty_level = st.penalty_level.saturating_add(1).min(6);
        let factor = 1u32 << (st.penalty_level.saturating_sub(1).min(4));
        let cd = self.base_cooldown.saturating_mul(factor).min(self.max_cooldown);
        let until = now + cd;
        st.cooldown_until = Some(st.cooldown_until.map_or(until, |cur| cur.max(until)));
        st.last_penalty = Some(now);
        tracing::warn!(
            "API 触发限流/风控，全局冷却 {:?}（等级 {}）",
            cd,
            st.penalty_level
        );
    }

    /// 读取当前闸门状态快照。
    pub fn stats(&self) -> GateStats {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        GateStats {
            in_flight: st.in_flight,
            max_concurrent: self.max_concurrent,
            penalty_level: st.penalty_level,
            cooldown_remaining: st.cooldown_until.and_then(|u| u.checked_duration_since(now)),
            next_allowed_in: st.next_allowed.checked_duration_since(now).unwrap_or_default(),
        }
    }
}

static GLOBAL_GATE: OnceLock<ApiGate> = OnceLock::new();

/// 进程级全局 API 闸门。
pub fn gate() -> &'static ApiGate {
    GLOBAL_GATE.get_or_init(|| {
        ApiGate::new(
            DEFAULT_MIN_INTERVAL,
            DEFAULT_MAX_CONCURRENT,
            DEFAULT_BASE_COOLDOWN,
            DEFAULT_MAX_COOLDOWN,
        )
    })
}

/// 在全局闸门内发送一次 HTTP 请求：等待许可 → 发送 → 响应头返回后释放名额。
pub async fn send(req: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let _permit = gate().acquire().await;
    req.send().await
}

/// 业务码是否代表限流/风控。
pub fn is_risk_code(code: i64) -> bool {
    matches!(code, -412 | -509 | -799)
}

/// HTTP 状态码是否代表限流/过载。
pub fn is_risk_http_status(status: u16) -> bool {
    matches!(status, 412 | 429 | 503)
}

/// 检查业务码：若为限流/风控码则触发全局冷却并返回 true。
pub fn note_json_risk(json: &serde_json::Value) -> bool {
    let code = json["code"].as_i64().unwrap_or(0);
    if is_risk_code(code) {
        penalize_code(code);
        true
    } else {
        false
    }
}

/// 记录一次风控业务码（触发全局冷却）。
pub fn penalize_code(code: i64) {
    tracing::warn!("B 站接口返回风控/限流码 {code}");
    gate().penalize();
}

/// 记录一次 HTTP 限流状态码：是则触发全局冷却并返回 true。
pub fn note_http_status(status: u16) -> bool {
    if is_risk_http_status(status) {
        tracing::warn!("B 站接口返回 HTTP {status}");
        gate().penalize();
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn risk_code_classification() {
        assert!(is_risk_code(-412));
        assert!(is_risk_code(-509));
        assert!(is_risk_code(-799));
        assert!(!is_risk_code(0));
        assert!(!is_risk_code(-101));
        assert!(!is_risk_code(-352));
        assert!(is_risk_http_status(412));
        assert!(is_risk_http_status(429));
        assert!(is_risk_http_status(503));
        assert!(!is_risk_http_status(200));
        assert!(!is_risk_http_status(404));
    }

    #[tokio::test]
    async fn min_interval_spaces_requests() {
        let g = ApiGate::new(
            Duration::from_millis(60),
            4,
            Duration::from_secs(1),
            Duration::from_secs(2),
        );
        let t0 = Instant::now();
        drop(g.acquire().await);
        let t1 = Instant::now();
        assert!(t1.duration_since(t0) < Duration::from_millis(40), "首次应立即放行");
        drop(g.acquire().await);
        let t2 = Instant::now();
        assert!(
            t2.duration_since(t0) >= Duration::from_millis(55),
            "第二次请求应被最小间隔隔开，实际 {:?}",
            t2.duration_since(t0)
        );
    }

    #[tokio::test]
    async fn max_concurrent_blocks_until_permit_dropped() {
        let g = ApiGate::new(
            Duration::from_millis(1),
            1,
            Duration::from_secs(1),
            Duration::from_secs(2),
        );
        let first = g.acquire().await;
        assert_eq!(g.stats().in_flight, 1);
        let g2 = &g;
        let second = tokio::time::timeout(Duration::from_millis(80), g2.acquire());
        assert!(second.await.is_err(), "名额未释放前第二个请求应阻塞");
        drop(first);
        let permit = tokio::time::timeout(Duration::from_millis(300), g.acquire())
            .await
            .expect("释放后应很快获得名额");
        assert_eq!(g.stats().in_flight, 1);
        drop(permit);
        assert_eq!(g.stats().in_flight, 0);
    }

    #[tokio::test]
    async fn penalize_triggers_exponential_cooldown_with_cap() {
        let g = ApiGate::new(
            Duration::from_millis(1),
            4,
            Duration::from_millis(100),
            Duration::from_millis(400),
        );
        g.penalize();
        let s1 = g.stats().cooldown_remaining.unwrap();
        assert!(s1 > Duration::from_millis(80) && s1 <= Duration::from_millis(100));
        g.penalize();
        let s2 = g.stats().cooldown_remaining.unwrap();
        assert!(s2 > Duration::from_millis(160) && s2 <= Duration::from_millis(200));
        for _ in 0..10 {
            g.penalize();
        }
        let s3 = g.stats();
        assert_eq!(s3.penalty_level, 6);
        assert!(s3.cooldown_remaining.unwrap() <= Duration::from_millis(400));
        // 冷却期内 acquire 会被阻塞，直到冷却结束
        let t0 = Instant::now();
        let _p = g.acquire().await;
        assert!(t0.elapsed() >= Duration::from_millis(200), "冷却期内请求必须等待");
    }
}
