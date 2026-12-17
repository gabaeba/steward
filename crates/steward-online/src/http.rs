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
            location: header("location"),
            body: Vec::new(),
        };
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
