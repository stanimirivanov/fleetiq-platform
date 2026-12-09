//! Bounded existing-Rustls transport; no redirects, proxies or ambient destinations.
use super::{ArchiveObjectError, MAX_FILE_BYTES};
use async_trait::async_trait;
use http_body_util::BodyExt;
use object_store::client::{
    ClientOptions, HttpClient, HttpConnector, HttpError, HttpErrorKind, HttpRequest, HttpResponse,
};
use std::time::Duration;
use url::Url;
#[derive(Clone)]
pub(super) struct Transport {
    client: reqwest::Client,
    origin: Url,
}
impl std::fmt::Debug for Transport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ArchiveTransport([REDACTED])")
    }
}
impl Transport {
    pub(super) fn new(origin: Url) -> Result<Self, ArchiveObjectError> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(5))
            .build()
            .map_err(|_| ArchiveObjectError::Configuration)?;
        Ok(Self { client, origin })
    }
}
fn error() -> HttpError {
    HttpError::new(
        HttpErrorKind::Unknown,
        std::io::Error::other("archive transport failed"),
    )
}
impl HttpConnector for Transport {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        Ok(HttpClient::new(self.clone()))
    }
}
#[async_trait]
impl object_store::client::HttpService for Transport {
    async fn call(&self, request: HttpRequest) -> Result<HttpResponse, HttpError> {
        if request.body().content_length() > MAX_FILE_BYTES {
            return Err(error());
        }
        let (parts, body) = request.into_parts();
        let url = Url::parse(&parts.uri.to_string()).map_err(|_| error())?;
        if url.origin() != self.origin.origin() {
            return Err(error());
        }
        let body = body.collect().await.map_err(|_| error())?.to_bytes();
        let head = parts.method == reqwest::Method::HEAD;
        let mut reply = self
            .client
            .request(parts.method, url)
            .headers(parts.headers)
            .body(body)
            .send()
            .await
            .map_err(|_| error())?;
        if reply.status().is_redirection() {
            return Err(error());
        }
        let mut response = HttpResponse::new(Vec::new().into());
        *response.status_mut() = reply.status();
        *response.headers_mut() = reply.headers().clone();
        let mut bytes = Vec::new();
        if !head {
            if reply
                .content_length()
                .is_some_and(|n| n > MAX_FILE_BYTES as u64)
            {
                return Err(error());
            }
            while let Some(chunk) = reply.chunk().await.map_err(|_| error())? {
                if chunk.len() > MAX_FILE_BYTES - bytes.len() {
                    return Err(error());
                }
                bytes.extend_from_slice(&chunk);
            }
        }
        *response.body_mut() = bytes.into();
        Ok(response)
    }
}
