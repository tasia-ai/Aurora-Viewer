//! Experimental one-shot transport. No deployment entrypoint enables this feature.
//! The caller must bind the exact URL and HTTP consent to its session.
//! Environment checks are best effort: mutation can race dispatch, and OS
//! routing can change independently. Neither check is an atomic routing proof.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(15);
const DNS_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REQUEST: usize = 256 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;
static DNS_SLOTS: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
static OPERATIONS: OnceLock<tokio::sync::Semaphore> = OnceLock::new();

/// Intentionally carries no URL, body, or underlying network error.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Denied,
    Resolution,
    Transport,
    Redirect,
    TooLarge,
    Cancelled,
}

/// Send a single XML POST. HTTP requires consent for the exact normalized URL.
/// Dropping or resolving `cancel` aborts the operation, including response read.
pub async fn post<F>(target: &str, http_consent: Option<&str>, body: Vec<u8>, cancel: F) -> Result<Vec<u8>, Failure>
where
    F: Future<Output = ()>,
{
    let _slot = OPERATIONS
        .get_or_init(|| tokio::sync::Semaphore::new(16))
        .try_acquire()
        .map_err(|_| Failure::Denied)?;
    let url = reqwest::Url::parse(target).map_err(|_| Failure::Denied)?;
    let host = url.host_str().ok_or(Failure::Denied)?.trim_matches(['[', ']']).to_owned();
    let port = url.port_or_known_default().filter(|p| *p != 0).ok_or(Failure::Denied)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (url.scheme() == "http" && http_consent != Some(url.as_str()))
    {
        return Err(Failure::Denied);
    }
    if body.len() > MAX_REQUEST {
        return Err(Failure::TooLarge);
    }
    let work = async {
        if !super::pinned_direct_route_available() {
            return Err(Failure::Denied);
        }
        let ips = if let Ok(ip) = host.parse::<IpAddr>() {
            vec![ip]
        } else {
            let permit = DNS_SLOTS
                .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(8)))
                .clone()
                .try_acquire_owned()
                .map_err(|_| Failure::Resolution)?;
            let name = host.clone();
            let task = tokio::spawn(async move {
                let _permit = permit;
                tokio::net::lookup_host((name.as_str(), port))
                    .await
                    .map(|iter| iter.map(|address| address.ip()).collect::<Vec<_>>())
            });
            tokio::time::timeout(DNS_TIMEOUT, task)
                .await
                .map_err(|_| Failure::Resolution)?
                .map_err(|_| Failure::Resolution)?
                .map_err(|_| Failure::Resolution)?
        };
        let peer = pin(&ips, port).ok_or(Failure::Denied)?;
        dispatch(url, &host, peer, body, || super::pinned_direct_route_available()).await
    };
    tokio::select! {
        biased;
        _ = cancel => Err(Failure::Cancelled),
        result = tokio::time::timeout(DEADLINE, work) => result.map_err(|_| Failure::Transport)?,
    }
}

fn pin(answers: &[IpAddr], port: u16) -> Option<SocketAddr> {
    if port == 0 || answers.is_empty() || answers.iter().any(|ip| !public(*ip)) {
        return None;
    }
    Some(SocketAddr::new(answers[0], port))
}

async fn dispatch(
    url: reqwest::Url,
    host: &str,
    peer: SocketAddr,
    body: Vec<u8>,
    recheck: impl FnOnce() -> bool,
) -> Result<Vec<u8>, Failure> {
    if url.host_str().map(|h| h.trim_matches(['[', ']'])) != Some(host) || url.port_or_known_default() != Some(peer.port()) {
        return Err(Failure::Denied);
    }
    let client = reqwest::Client::builder() // proxy-guard: isolated pinned outbound client
        .no_proxy()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        .http1_only()
        .pool_max_idle_per_host(0)
        .connect_timeout(DNS_TIMEOUT)
        .timeout(DEADLINE)
        .resolve(host, peer)
        .build()
        .map_err(|_| Failure::Transport)?;
    if !recheck() {
        return Err(Failure::Denied);
    }
    let mut response = client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "text/xml")
        .body(body)
        .send()
        .await
        .map_err(|_| Failure::Transport)?;
    if response.status().is_redirection() {
        return Err(Failure::Redirect);
    }
    if response.content_length().is_some_and(|n| n > MAX_RESPONSE as u64) {
        return Err(Failure::TooLarge);
    }
    let mut result = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Transport)? {
        if chunk.len() > MAX_RESPONSE - result.len() {
            return Err(Failure::TooLarge);
        }
        result.extend_from_slice(&chunk);
    }
    Ok(result)
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_v4(mapped);
            }
            let s = ip.segments();
            (s[0] & 0xe000) == 0x2000
                && !(s[0] == 0x2001 && s[1] < 0x0200)
                && !(s[0] == 0x2001 && s[1] == 0x0db8)
                && !(s[0] == 0x3fff && s[1] < 0x1000)
                && s[0] != 0x2002
        }
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(a, 0 | 10 | 127 | 224..=255)
        && ip != Ipv4Addr::new(168, 63, 129, 16)
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 169 && b == 254)
        && !(a == 172 && (16..=31).contains(&b))
        && !(a == 192 && (b == 0 || b == 168 || (b == 88 && c == 99)))
        && !(a == 192 && ((b == 31 && c == 196) || (b == 52 && c == 193) || (b == 175 && c == 48)))
        && !(a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
        && !(a == 203 && b == 0 && c == 113)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn rejects_mixed_answers_and_rebinding() {
        let public = "8.8.8.8".parse().unwrap();
        let private = "127.0.0.1".parse().unwrap();
        assert_eq!(pin(&[public, private], 443), None);
        assert_eq!(pin(&[private], 443), None);
        assert_eq!(pin(&[public], 443), Some(SocketAddr::new(public, 443)));
        assert_eq!(pin(&[public], 0), None);
    }

    #[tokio::test]
    async fn cancellation_precedes_dns() {
        assert_eq!(
            post("https://fixture.invalid/", None, vec![], async {}).await,
            Err(Failure::Cancelled)
        );
    }

    #[tokio::test]
    async fn exact_host_port_and_final_gate() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = listener.local_addr().unwrap();
        let url = reqwest::Url::parse(&format!("http://fixture.invalid:{}/path?q=1", peer.port())).unwrap();
        assert_eq!(
            dispatch(url.clone(), "other.invalid", peer, vec![], || true).await,
            Err(Failure::Denied)
        );
        assert_eq!(
            dispatch(
                url.clone(),
                "fixture.invalid",
                SocketAddr::new(peer.ip(), peer.port() ^ 1),
                vec![],
                || true
            )
            .await,
            Err(Failure::Denied)
        );
        assert_eq!(
            dispatch(url.clone(), "fixture.invalid", peer, vec![], || false).await,
            Err(Failure::Denied)
        );
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 4096];
            let n = socket.read(&mut buffer).await.unwrap();
            assert!(buffer[..n].starts_with(b"POST /path?q=1 HTTP/1.1\r\n"));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await.unwrap();
        };
        let (reply, ()) = tokio::join!(dispatch(url, "fixture.invalid", peer, vec![], || true), server);
        assert_eq!(reply, Ok(b"ok".to_vec()));
    }
}
