//! 传输限速（令牌桶，支持运行时调整）。

use std::time::{Duration, Instant};
use tokio::sync::Mutex;

pub struct RateLimiter {
    bytes_per_sec: Option<u64>,
    tokens: f64,
    last: Instant,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self {
            bytes_per_sec: None,
            tokens: 0.0,
            last: Instant::now(),
        }
    }
}

impl RateLimiter {
    pub fn new(bytes_per_sec: Option<u64>) -> Self {
        let mut limiter = Self::default();
        limiter.set_limit(bytes_per_sec);
        limiter
    }

    pub fn set_limit(&mut self, bytes_per_sec: Option<u64>) {
        self.bytes_per_sec = bytes_per_sec;
        self.tokens = match bytes_per_sec {
            Some(rate) => (rate / 10).clamp(4096, 256 * 1024) as f64,
            None => 0.0,
        };
        self.last = Instant::now();
    }

    pub fn limit(&self) -> Option<u64> {
        self.bytes_per_sec
    }

    /// 获取 n 字节的发送/接收配额；限速为 None 时立即返回。
    pub async fn acquire(&mut self, n: u64) {
        let Some(rate) = self.bytes_per_sec else {
            return;
        };
        if rate == 0 {
            // 0 表示暂停传输
            loop {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if self.bytes_per_sec != Some(0) {
                    break;
                }
            }
            return;
        }
        let rate_f = rate as f64;
        let capacity = rate_f;
        loop {
            let now = Instant::now();
            let elapsed = now.duration_since(self.last).as_secs_f64();
            self.last = now;
            self.tokens = (self.tokens + elapsed * rate_f).min(capacity);
            if self.tokens >= n as f64 {
                self.tokens -= n as f64;
                return;
            }
            let need = (n as f64 - self.tokens) / rate_f;
            let wait = Duration::from_secs_f64(need.max(0.005).min(0.5));
            tokio::time::sleep(wait).await;
        }
    }
}

pub async fn set_limit(limiter: &Mutex<RateLimiter>, bytes_per_sec: Option<u64>) {
    limiter.lock().await.set_limit(bytes_per_sec);
}

pub async fn limit(limiter: &Mutex<RateLimiter>) -> Option<u64> {
    limiter.lock().await.limit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unlimited_returns_immediately() {
        let mut limiter = RateLimiter::default();
        let start = Instant::now();
        limiter.acquire(1024 * 1024).await;
        assert!(start.elapsed() < Duration::from_millis(50));
    }

    #[tokio::test]
    async fn limited_throttles() {
        // 40 KB/s，先消耗 4 KB 初始令牌，再申请 8 KB，理论上至少等待 ~100ms。
        let mut limiter = RateLimiter::new(Some(40 * 1024));
        let start = Instant::now();
        limiter.acquire(8 * 1024).await;
        assert!(start.elapsed() >= Duration::from_millis(80));
    }
}
