use axum::http::HeaderMap;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_mins(15);
const MAX_ATTEMPTS: u32 = 10;

#[derive(Default)]
pub struct LoginLimiter(Mutex<HashMap<IpAddr, (Instant, u32)>>);

impl LoginLimiter {
    pub fn try_begin(&self, ip: IpAddr, now: Instant) -> Result<(), Duration> {
        let mut attempts = self.0.lock().unwrap();
        let (started, count) = attempts.entry(ip).or_insert((now, 0));
        if now.duration_since(*started) >= WINDOW {
            (*started, *count) = (now, 0);
        }
        if *count >= MAX_ATTEMPTS {
            return Err(WINDOW - now.duration_since(*started));
        }
        *count += 1;
        Ok(())
    }

    pub fn release(&self, ip: IpAddr) {
        if let Some((_, count)) = self.0.lock().unwrap().get_mut(&ip) {
            *count = count.saturating_sub(1);
        }
    }

    pub fn prune(&self, now: Instant) {
        self.0
            .lock()
            .unwrap()
            .retain(|_, (started, _)| now.duration_since(*started) < WINDOW);
    }
}

pub fn client_ip(peer: SocketAddr, headers: &HeaderMap) -> IpAddr {
    let peer_ip = peer.ip().to_canonical();
    let from_proxy = match peer_ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local(),
    };
    let forwarded = headers
        .get_all("x-forwarded-for")
        .iter()
        .next_back()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.rsplit(',').next())
        .and_then(|ip| ip.trim().parse::<IpAddr>().ok());

    match forwarded {
        Some(ip) if from_proxy => ip.to_canonical(),
        _ => peer_ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn blocks_ip_until_window_ends() {
        let limiter = LoginLimiter::default();
        let start = Instant::now();

        for _ in 0..MAX_ATTEMPTS {
            limiter.try_begin(ip("203.0.113.5"), start).unwrap();
        }

        let later = start + Duration::from_mins(5);
        assert_eq!(
            limiter.try_begin(ip("203.0.113.5"), later),
            Err(Duration::from_mins(10))
        );
        assert_eq!(limiter.try_begin(ip("203.0.113.6"), later), Ok(()));
        assert_eq!(limiter.try_begin(ip("203.0.113.5"), start + WINDOW), Ok(()));
    }

    #[test]
    fn success_does_not_reset_earlier_failures() {
        let limiter = LoginLimiter::default();
        let now = Instant::now();

        for _ in 0..MAX_ATTEMPTS {
            limiter.try_begin(ip("203.0.113.5"), now).unwrap();
        }
        limiter.release(ip("203.0.113.5"));

        assert_eq!(limiter.try_begin(ip("203.0.113.5"), now), Ok(()));
        assert!(limiter.try_begin(ip("203.0.113.5"), now).is_err());
    }

    #[test]
    fn client_ip_trusts_forwarded_for_only_from_proxy() {
        let peer = |s: &str| s.parse::<SocketAddr>().unwrap();
        let mut headers = HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            HeaderValue::from_static("6.6.6.6, 203.0.113.5"),
        );

        assert_eq!(client_ip(peer("172.18.0.2:1"), &headers), ip("203.0.113.5"));
        assert_eq!(
            client_ip(peer("[::ffff:127.0.0.1]:1"), &headers),
            ip("203.0.113.5")
        );
        assert_eq!(
            client_ip(peer("198.51.100.7:1"), &headers),
            ip("198.51.100.7")
        );
        assert_eq!(
            client_ip(peer("172.18.0.2:1"), &HeaderMap::new()),
            ip("172.18.0.2")
        );
    }
}
