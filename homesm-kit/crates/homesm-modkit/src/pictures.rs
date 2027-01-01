//! Still pictures of the camera modules, served on this machine only (the
//! module protocol's "Pictures"; feature `pictures`).
//!
//! A picture a camera took is kept in memory and served at
//! `http://127.0.0.1:<port>/p/<token>.jpg`, the token 32 random characters
//! (160 bits), for [`KEPT_FOR`]; then it is let go on an exact timer. At most
//! [`HELD`] pictures are kept, the oldest let go for a new one, each at most
//! [`MAX_PICTURE`]. A `DELETE` lets one go at once: the core does so with a
//! camera card's, which nobody else fetches. The port is opened, on the loopback address and a port
//! the system picks, when the first picture is taken. Limits: [`CONNECTIONS`]
//! at once, one request per connection, a request head of 8 KiB, [`TIMEOUT`]
//! per connection.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

/// The largest picture taken from a camera.
pub const MAX_PICTURE: usize = 2 * 1024 * 1024;
/// Pictures kept at once.
pub const HELD: usize = 4;
/// How long a picture is served.
pub const KEPT_FOR: Duration = Duration::from_secs(10 * 60);
/// Connections served at once.
pub const CONNECTIONS: usize = 4;
/// The time one connection may take, from its first byte to its last.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Random characters in a picture's token (5 bits each).
const TOKEN: usize = 32;

/// Whether a body is a JPEG picture: it starts with the marker of one.
pub fn is_jpeg(body: &[u8]) -> bool {
    body.starts_with(&[0xFF, 0xD8, 0xFF])
}

struct Held {
    token: String,
    jpeg: Bytes,
    /// The timer that lets it go.
    timer: JoinHandle<()>,
}

#[derive(Default)]
struct Inner {
    held: Mutex<VecDeque<Held>>,
    /// The port the pictures are served on, once it is open.
    port: tokio::sync::Mutex<Option<u16>>,
}

/// The pictures the module serves. Cheap to clone.
#[derive(Clone, Default)]
pub struct Pictures(Arc<Inner>);

impl Pictures {
    fn held(&self) -> std::sync::MutexGuard<'_, VecDeque<Held>> {
        self.0.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keeps a picture and answers its address; the first opens the port.
    pub async fn keep(&self, jpeg: Bytes) -> Result<String, String> {
        if !is_jpeg(&jpeg) {
            return Err("what the camera sent is no JPEG picture".into());
        }
        if jpeg.len() > MAX_PICTURE {
            return Err(format!("the picture is larger than {} MiB", MAX_PICTURE >> 20));
        }
        let port = self.port().await?;
        let token = homesm_base::ids::random(TOKEN);
        let me = self.clone();
        let t = token.clone();
        let timer = tokio::spawn(async move {
            tokio::time::sleep(KEPT_FOR).await;
            me.held().retain(|h| h.token != t);
        });
        let mut held = self.held();
        while held.len() >= HELD {
            if let Some(old) = held.pop_front() {
                old.timer.abort();
            }
        }
        held.push_back(Held {
            token: token.clone(),
            jpeg,
            timer,
        });
        Ok(format!("http://127.0.0.1:{port}/p/{token}.jpg"))
    }

    /// The picture of a token.
    fn get(&self, token: &str) -> Option<Bytes> {
        self.held()
            .iter()
            .find(|h| h.token == token)
            .map(|h| h.jpeg.clone())
    }

    /// Lets the picture of a token go; whether it was one kept.
    fn let_go(&self, token: &str) -> bool {
        let mut held = self.held();
        let Some(at) = held.iter().position(|h| h.token == token) else {
            return false;
        };
        if let Some(h) = held.remove(at) {
            h.timer.abort();
        }
        true
    }

    /// Pictures kept now.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.held().len()
    }

    /// The port, opened at the first call.
    async fn port(&self) -> Result<u16, String> {
        let mut port = self.0.port.lock().await;
        if let Some(p) = *port {
            return Ok(p);
        }
        let l = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
            .await
            .map_err(|e| format!("the port for pictures cannot be opened: {e}"))?;
        let p = l
            .local_addr()
            .map_err(|e| format!("the port for pictures cannot be read: {e}"))?
            .port();
        tracing::info!("pictures are served on 127.0.0.1:{p}");
        tokio::spawn(serve(l, self.clone()));
        *port = Some(p);
        Ok(p)
    }
}

async fn serve(listener: TcpListener, pictures: Pictures) {
    let permits = Arc::new(Semaphore::new(CONNECTIONS));
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(e) => {
                tracing::debug!("pictures: accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let pictures = pictures.clone();
        tokio::spawn(async move {
            let service = hyper::service::service_fn(move |req| {
                let pictures = pictures.clone();
                async move { Ok::<_, Infallible>(answer(&req, &pictures)) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .keep_alive(false)
                .max_buf_size(8 * 1024)
                .timer(TokioTimer::new())
                .header_read_timeout(Duration::from_secs(5))
                .serve_connection(TokioIo::new(stream), service);
            let _ = tokio::time::timeout(TIMEOUT, conn).await;
            drop(permit);
        });
    }
}

fn answer(req: &Request<Incoming>, pictures: &Pictures) -> Response<Full<Bytes>> {
    let token = req
        .uri()
        .path()
        .strip_prefix("/p/")
        .and_then(|p| p.strip_suffix(".jpg"));
    let found = token
        .filter(|_| req.method() == hyper::Method::GET)
        .and_then(|t| pictures.get(t));
    let gone = req.method() == hyper::Method::DELETE && token.is_some_and(|t| pictures.let_go(t));
    let mut r = match found {
        Some(jpeg) => {
            let mut r = Response::new(Full::new(jpeg));
            r.headers_mut().insert(
                hyper::header::CONTENT_TYPE,
                hyper::header::HeaderValue::from_static("image/jpeg"),
            );
            r.headers_mut().insert(
                hyper::header::CACHE_CONTROL,
                hyper::header::HeaderValue::from_static("no-store"),
            );
            r
        }
        None => {
            let mut r = Response::new(Full::new(Bytes::new()));
            *r.status_mut() = if gone {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            };
            r
        }
    };
    r.headers_mut().insert(
        hyper::header::CONNECTION,
        hyper::header::HeaderValue::from_static("close"),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn jpeg(n: usize) -> Bytes {
        let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
        v.resize(n, 7);
        Bytes::from(v)
    }

    async fn fetch(address: &str) -> String {
        ask("GET", address).await
    }

    async fn ask(method: &str, address: &str) -> String {
        let rest = address.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = tokio::net::TcpStream::connect(host).await.unwrap();
        s.write_all(format!("{method} /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn a_picture_is_served_at_its_address_and_others_are_not() {
        let p = Pictures::default();
        assert!(p.keep(Bytes::from_static(b"<html>")).await.is_err(), "no JPEG");
        assert!(p.keep(jpeg(MAX_PICTURE + 1)).await.is_err(), "too large");
        let a = p.keep(jpeg(1000)).await.unwrap();
        assert!(a.starts_with("http://127.0.0.1:") && a.ends_with(".jpg"), "{a}");
        let token = a.rsplit('/').next().unwrap().trim_end_matches(".jpg");
        assert_eq!(token.len(), TOKEN);
        let got = fetch(&a).await;
        assert!(got.starts_with("HTTP/1.1 200"), "{got}");
        assert!(got.to_ascii_lowercase().contains("content-type: image/jpeg"));
        assert!(got.to_ascii_lowercase().contains("content-length: 1000"));
        let other = a.replace(token, &"a".repeat(TOKEN));
        assert!(fetch(&other).await.starts_with("HTTP/1.1 404"));
    }

    #[tokio::test]
    async fn a_picture_let_go_is_no_longer_kept() {
        let p = Pictures::default();
        let a = p.keep(jpeg(10)).await.unwrap();
        let b = p.keep(jpeg(10)).await.unwrap();
        let other = a.replace(".jpg", ".png");
        assert!(ask("DELETE", &other).await.starts_with("HTTP/1.1 404"));
        assert!(ask("DELETE", &a).await.starts_with("HTTP/1.1 204"));
        assert!(
            ask("DELETE", &a).await.starts_with("HTTP/1.1 404"),
            "gone already"
        );
        assert!(fetch(&a).await.starts_with("HTTP/1.1 404"));
        assert!(fetch(&b).await.starts_with("HTTP/1.1 200"));
        assert_eq!(p.len(), 1);
    }

    #[tokio::test]
    async fn at_most_four_are_kept_and_each_for_ten_minutes() {
        let p = Pictures::default();
        let first = p.keep(jpeg(10)).await.unwrap();
        for _ in 0..HELD {
            p.keep(jpeg(10)).await.unwrap();
        }
        assert_eq!(p.len(), HELD);
        assert!(fetch(&first).await.starts_with("HTTP/1.1 404"), "the oldest went");
        tokio::time::pause();
        tokio::time::advance(KEPT_FOR + Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
        for _ in 0..10 {
            if p.len() == 0 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(p.len(), 0, "let go after ten minutes");
    }
}
