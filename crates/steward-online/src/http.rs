//! The real [`Transport`]: HTTPS only, the OS trust store, no proxy, no cookies, no redirects
//! (the caller decides about those).

use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};

use crate::{Request, Response, Transport, TransportError};

pub struct Https {
    agent: ureq::Agent,
}

impl Https {
    /// Loads the root certificates the OS trusts. Fails when there are none.
    pub fn new() -> Result<Self, String> {
        let found = rustls_native_certs::load_native_certs();
        if found.certs.is_empty() {
            return Err(format!(
                "no trusted root certificates found on this system: {:?}",
                found.errors
            ));
        }
        let roots: Vec<Certificate<'static>> = found
            .certs
            .iter()
            .map(|c| Certificate::from_der(c.as_ref()).to_owned())
            .collect();
        let tls = TlsConfig::builder()
            .provider(TlsProvider::Rustls)
            .unversioned_rustls_crypto_provider(Arc::new(
                rustls::crypto::aws_lc_rs::default_provider(),
            ))
            .root_certs(RootCerts::from(roots))
            .build();
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            // ureq would otherwise take a proxy from the environment.
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .user_agent(concat!("steward/", env!("CARGO_PKG_VERSION")))
            .timeout_connect(Some(Duration::from_secs(10)))
            .tls_config(tls)
            .build()
            .into();
        Ok(Self { agent })
    }
}

impl Transport for Https {
    fn send(&self, r: &Request) -> Result<Response, TransportError> {
        let net = |e: ureq::Error| TransportError::Network(e.to_string());
        let optional = [
            ("If-None-Match", &r.if_none_match),
            ("If-Modified-Since", &r.if_modified_since),
        ];
        let headers = optional
            .iter()
            .filter_map(|(k, v)| Some((*k, v.as_deref()?)))
            .chain(r.source.headers().iter().copied());
        let mut res = match &r.body {
            None => {
                let mut b = self
                    .agent
                    .get(&r.url)
                    .config()
                    .timeout_global(Some(r.source.timeout()))
                    .build();
                for (k, v) in headers {
                    b = b.header(k, v);
                }
                b.call().map_err(net)?
            }
            Some(body) => {
                let mut b = self
                    .agent
                    .post(&r.url)
                    .config()
                    .timeout_global(Some(r.source.timeout()))
                    .build()
                    .content_type("application/json");
                for (k, v) in headers {
                    b = b.header(k, v);
                }
                b.send(body.as_str()).map_err(net)?
            }
        };
        let header = |name: &str| {
            let v = res.headers().get(name)?.to_str().ok()?;
            Some(v.to_string())
        };
        let mut out = Response {
            status: res.status().as_u16(),
            etag: header("etag"),
            last_modified: header("last-modified"),
            cache_control: header("cache-control"),
            retry_after: header("retry-after"),
            requests_left: header("x-ratelimit-remaining"),
            location: header("location"),
            body: Vec::new(),
        };
        // "Not modified" and redirects have nothing to read.
        if (300..400).contains(&out.status) {
            return Ok(out);
        }
        // The cap counts decompressed bytes: the reader sits after the gzip decoder.
        let max = r.source.max_body();
        res.body_mut()
            .as_reader()
            .take(max as u64 + 1)
            .read_to_end(&mut out.body)
            .map_err(|e| TransportError::Network(e.to_string()))?;
        if out.body.len() > max {
            return Err(TransportError::TooLarge);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)] // Tests may panic on unexpected values.

    use super::*;
    use crate::Source;

    /// GitHub says `Content-Encoding: gzip` on an answer without a body (2026-12-17), and
    /// unpacking nothing fails. The server is on this computer, so no TLS.
    #[test]
    fn not_modified_is_read_without_its_body() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let n = c.read(&mut request).unwrap();
            c.write_all(
                b"HTTP/1.1 304 Not Modified\r\nETag: \"x\"\r\nContent-Encoding: gzip\r\n\
                  Connection: close\r\n\r\n",
            )
            .unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        let client = Https {
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .proxy(None)
                .build()
                .into(),
        };
        let r = client
            .send(&Request {
                source: Source::GitHub,
                url,
                body: None,
                if_none_match: Some("\"x\"".into()),
                if_modified_since: None,
            })
            .unwrap();
        assert_eq!((r.status, r.etag.as_deref()), (304, Some("\"x\"")));
        let request = server.join().unwrap().to_lowercase();
        assert!(request.contains("if-none-match: \"x\""), "{request}");
        assert!(request.contains("x-github-api-version: 2022-11-28"));
    }

    /// Nothing listens on the port and nothing may connect to it: the refusal comes before
    /// any connection.
    #[test]
    fn plain_http_is_refused() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let e = Https::new()
            .unwrap()
            .send(&Request {
                source: Source::Osv,
                url,
                body: None,
                if_none_match: None,
                if_modified_since: None,
            })
            .unwrap_err();
        assert!(
            matches!(&e, TransportError::Network(m) if m.contains("https only")),
            "{e:?}"
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "no connection was made"
        );
    }
}
