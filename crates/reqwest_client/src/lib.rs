//! A GPUI HTTP client on reqwest, for the story and the examples.

use anyhow::Context as _;
use futures::{AsyncReadExt as _, FutureExt as _, future::BoxFuture};
use gpui_http_client::{
    AsyncBody, HttpClient, RedirectPolicy, Request, RequestTimeout, Response, Url,
    http::HeaderValue,
};
use reqwest::redirect::Policy;
use tokio::runtime::Runtime;

/// A GPUI HTTP client sending its requests with reqwest on a runtime of its own.
pub struct ReqwestClient {
    client: reqwest::Client,
    user_agent: HeaderValue,
    runtime: Runtime,
}

impl ReqwestClient {
    /// Returns a client sending `agent` as its user agent.
    pub fn user_agent(agent: &str) -> anyhow::Result<Self> {
        let user_agent = HeaderValue::from_str(agent)?;
        let client = reqwest::Client::builder().user_agent(agent).build()?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        Ok(Self {
            client,
            user_agent,
            runtime,
        })
    }
}

impl HttpClient for ReqwestClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        request: Request<AsyncBody>,
    ) -> BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let (parts, mut body) = request.into_parts();
        let client = self.client.clone();
        // These match Zed's own reqwest client.
        let redirect = parts
            .extensions
            .get::<RedirectPolicy>()
            .map(|policy| match policy {
                RedirectPolicy::NoFollow => Policy::none(),
                RedirectPolicy::FollowLimit(limit) => Policy::limited(*limit as usize),
                RedirectPolicy::FollowAll => Policy::limited(100),
            });
        let timeout = parts
            .extensions
            .get::<RequestTimeout>()
            .map(|timeout| timeout.0);
        let runtime = self.runtime.handle().clone();
        async move {
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            // reqwest needs Tokio, and GPUI's executors are not Tokio.
            let sent = runtime.spawn(async move {
                let mut request = client
                    .request(parts.method, parts.uri.to_string())
                    .headers(parts.headers);
                if !bytes.is_empty() {
                    request = request.body(bytes);
                }
                if let Some(redirect) = redirect {
                    request = request.redirect_policy(redirect);
                }
                if let Some(timeout) = timeout {
                    request = request.timeout(timeout);
                }
                let response = request.send().await?;
                let mut builder = Response::builder()
                    .status(response.status())
                    .version(response.version());
                if let Some(headers) = builder.headers_mut() {
                    headers.extend(response.headers().clone());
                }
                let body = response.bytes().await?;
                let response = builder.body(AsyncBody::from(body))?;
                anyhow::Ok(response)
            });
            sent.await.context("the request's task ended early")?
        }
        .boxed()
    }
}
