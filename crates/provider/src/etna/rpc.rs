//! Typed and response-bounded JSON-RPC reads for the Etna resource sources.

use std::{
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use alloy::{
    rpc::client::RpcClient,
    transports::{
        BoxTransport, TransportError, TransportErrorKind, TransportFut, utils::guess_local_url,
    },
};
use alloy_json_rpc::{RequestPacket, ResponsePacket};
use alloy_primitives::U64;
use alloy_rpc_types_eth::error::EthRpcErrorCode;

use raiko2_primitives::{RaikoError, RaikoResult};
use reqwest::StatusCode;
use serde::{
    Deserialize, Serialize,
    de::{DeserializeOwned, IgnoredAny},
};
use serde_json::{json, value::RawValue};
use tokio::sync::Semaphore;
use tower::Service;
use url::Url;

use crate::rpc::{RpcClientConfig, RpcRetryConfig, configure_rpc_transport};

#[derive(Clone)]
pub(crate) struct ReadRpc {
    client: reqwest::Client,
    endpoint: Url,
    pub(crate) max_response_bytes: usize,
    retry: Option<RpcRetryConfig>,
    permits: Option<Arc<Semaphore>>,
}

// Flattening extension fields forces Serde to deserialize both structs as maps.
// Plain structs would also accept positional arrays as RPC replies and errors.
#[derive(Deserialize)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
struct Response<T> {
    jsonrpc: String,
    id: u64,
    #[serde(default, deserialize_with = "present")]
    result: Option<T>,
    #[serde(default, deserialize_with = "present")]
    error: Option<RemoteError>,
    #[serde(flatten)]
    _extensions: IgnoredAny,
}

// A null result alongside an error must not be mistaken for an omitted result.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct RemoteError {
    code: i64,
    message: Option<String>,
    #[serde(flatten)]
    _extensions: IgnoredAny,
}

impl ReadRpc {
    pub(super) fn new(
        endpoint: Url,
        timeout: Duration,
        max_response_bytes: usize,
    ) -> RaikoResult<Self> {
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.host_str().is_none()
            || timeout.is_zero()
            || max_response_bytes == 0
        {
            return Err(RaikoError::Configuration(
                "Etna RPC requires an HTTP(S) endpoint, timeout and response limit".to_owned(),
            ));
        }
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| RaikoError::Configuration(format!("Etna RPC client: {err}")))?;
        Ok(Self {
            client,
            endpoint,
            max_response_bytes,
            retry: None,
            permits: None,
        })
    }

    /// Share the HTTP client and its bounds, enabling the default busy-response retries.
    pub(super) fn with_default_retries(&self) -> Self {
        Self {
            retry: Some(RpcRetryConfig::default()),
            ..self.clone()
        }
    }

    pub(crate) async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> RaikoResult<T> {
        let response = self.response(method, params).await?;
        let error = |detail| RaikoError::rpc_with_context(method, detail);
        if let Some(remote) = response.error {
            return Err(error(format!("JSON-RPC error {}", remote.code)));
        }
        response
            .result
            .ok_or_else(|| error("result unavailable".to_owned()))
    }

    /// Return None only for an unambiguous JSON-RPC method-not-found response.
    pub(crate) async fn request_if_supported<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> RaikoResult<Option<T>> {
        self.request_or_absent(method, params, &[-32601]).await
    }

    /// Only a null result or a documented history lookup miss denotes an unavailable block.
    pub(super) async fn block_by_number(&self, number: U64) -> RaikoResult<Option<Box<RawValue>>> {
        self.request_or_absent::<Option<Box<RawValue>>>(
            "eth_getBlockByNumber",
            (number, false),
            &[
                i64::from(EthRpcErrorCode::PrunedHistory.code()),
                i64::from(EthRpcErrorCode::ResourceNotFound.code()),
            ],
        )
        .await
        .map(Option::flatten)
    }

    async fn request_or_absent<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
        absent_codes: &[i64],
    ) -> RaikoResult<Option<T>> {
        let response = self.response(method, params).await?;
        match (response.result, response.error) {
            (Some(value), None) => Ok(Some(value)),
            (None, Some(remote))
                if absent_codes.contains(&remote.code) && remote.message.is_some() =>
            {
                Ok(None)
            }
            (_, Some(remote)) => Err(RaikoError::rpc_with_context(
                method,
                format!("JSON-RPC error {}", remote.code),
            )),
            (None, None) => Err(RaikoError::rpc_with_context(method, "result unavailable")),
        }
    }

    /// Only an explicit RPC error permits an alternate acquisition path.
    /// Transport, size, decoding and envelope failures remain fatal.
    pub(super) async fn optional_request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> RaikoResult<Option<T>> {
        let response = self.response(method, params).await?;
        if response.error.is_some() == response.result.is_some() {
            return Err(RaikoError::rpc_with_context(
                method,
                "empty or ambiguous JSON-RPC response",
            ));
        }
        Ok(response.result)
    }

    async fn response<T: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> RaikoResult<Response<T>> {
        let error = |detail| RaikoError::rpc_with_context(method, detail);
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let mut retries = 0;
        let bytes = loop {
            let permit = match &self.permits {
                Some(slots) => Some(slots.acquire().await.map_err(|e| error(e.to_string()))?),
                None => None,
            };
            let response = self
                .post(&request)
                .send()
                .await
                .map_err(|err| error(err.without_url().to_string()))?;
            let status = response.status();
            if status.is_success() {
                break self.read_body(method, response).await?;
            }
            drop(response);
            drop(permit);
            // The Alloy client for the same endpoint retries these statuses at the same interval.
            let busy = matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            );
            match &self.retry {
                Some(retry) if busy && retries < retry.max_attempts => {
                    retries += 1;
                    tokio::time::sleep(Duration::from_millis(retry.initial_backoff_ms)).await;
                }
                _ => return Err(error(format!("HTTP status {status}"))),
            }
        };
        let response: Response<T> = serde_json::from_slice(&bytes).map_err(|err| {
            // Avoid reflecting arbitrary provider strings or URL credentials.
            error(format!(
                "invalid response JSON ({:?}, line {}, column {})",
                err.classify(),
                err.line(),
                err.column()
            ))
        })?;
        if response.jsonrpc != "2.0" || response.id != 1 {
            return Err(error("response JSON-RPC version or ID mismatch".to_owned()));
        }
        Ok(response)
    }

    fn post(&self, payload: &impl Serialize) -> reqwest::RequestBuilder {
        self.client.post(self.endpoint.clone()).json(payload)
    }

    async fn read_body(
        &self,
        method: &str,
        mut response: reqwest::Response,
    ) -> RaikoResult<Vec<u8>> {
        let error = |detail| RaikoError::rpc_with_context(method, detail);
        let too_large = || {
            error(format!(
                "response exceeds {} bytes",
                self.max_response_bytes
            ))
        };
        if response
            .content_length()
            .is_some_and(|len| len > self.max_response_bytes as u64)
        {
            return Err(too_large());
        }

        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|err| error(err.without_url().to_string()))?
        {
            if chunk.len() > self.max_response_bytes - bytes.len() {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}

/// Build a response-bounded Alloy client only for the Etna host path.
pub(crate) fn build_bounded_rpc_client(
    rpc_url: &str,
    config: &RpcClientConfig,
    max_response_bytes: usize,
) -> RaikoResult<(RpcClient, ReadRpc)> {
    let url = Url::parse(rpc_url)
        .map_err(|error| RaikoError::Configuration(format!("invalid Etna RPC URL: {error}")))?;
    let is_local = guess_local_url(url.as_str());
    let mut rpc = ReadRpc::new(
        url,
        Duration::from_millis(config.timeout_ms),
        max_response_bytes,
    )?;
    rpc.retry = Some(config.retry.clone());
    let (client, permits) = configure_rpc_transport(
        BoxTransport::new(BoundedAlloyHttp(rpc.clone())),
        is_local,
        config,
    );
    // Alloy acquires its own permit in the transport. Direct page reads use the same pool.
    rpc.permits = permits;
    Ok((client, rpc))
}

#[derive(Clone)]
struct BoundedAlloyHttp(ReadRpc);

impl Service<RequestPacket> for BoundedAlloyHttp {
    type Response = ResponsePacket;
    type Error = TransportError;
    type Future = TransportFut<'static>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: RequestPacket) -> Self::Future {
        let rpc = self.0.clone();
        Box::pin(async move {
            let response = rpc
                .post(&request)
                .headers(request.headers())
                .send()
                .await
                .map_err(|error| TransportErrorKind::custom(error.without_url()))?;
            let status = response.status();
            if !status.is_success() {
                // Keep the retry layer's HTTP status classification without logging the body.
                return Err(TransportErrorKind::http_error(
                    status.as_u16(),
                    String::new(),
                ));
            }
            let bytes = rpc
                .read_body("Etna Alloy RPC", response)
                .await
                .map_err(TransportErrorKind::custom)?;
            serde_json::from_slice(&bytes).map_err(|error| {
                TransportErrorKind::custom(std::io::Error::other(format!(
                    "Etna Alloy RPC invalid response JSON ({:?}, line {}, column {})",
                    error.classify(),
                    error.line(),
                    error.column(),
                )))
            })
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::{Method::POST, MockServer};

    #[test]
    fn rejects_duplicate_response_and_error_fields() {
        for body in [
            r#"{"jsonrpc":"2.0","id":1,"id":1,"result":"0x"}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":0,"code":-32601,"message":"missing"}}"#,
        ] {
            assert!(serde_json::from_str::<Response<String>>(body).is_err());
        }
    }

    #[tokio::test]
    async fn busy_page_releases_its_slot_before_retry_backoff() {
        let server = MockServer::start_async().await;
        let busy = server.mock(|when, then| {
            when.method(POST).body_contains("page");
            then.status(503);
        });
        server.mock(|when, then| {
            when.method(POST).body_contains("eth_chainId");
            then.json_body(json!({"jsonrpc":"2.0","id":0,"result":"0x1"}));
        });
        let config = RpcClientConfig {
            concurrency_limit: 1,
            retry: RpcRetryConfig {
                max_attempts: 1,
                initial_backoff_ms: 30_000,
                ..RpcRetryConfig::default()
            },
            ..RpcClientConfig::default()
        };
        let (client, pages) = build_bounded_rpc_client(&server.base_url(), &config, 128).unwrap();
        let ordinary = async {
            while busy.hits_async().await == 0 {
                tokio::task::yield_now().await;
            }
            client
                .request::<_, String>("eth_chainId", ())
                .await
                .unwrap()
        };
        tokio::select! {
            result = pages.request::<String>("page", ()) => panic!("unexpected page result {result:?}"),
            result = tokio::time::timeout(Duration::from_secs(5), ordinary) => assert_eq!(result.unwrap(), "0x1"),
        }
        busy.assert_hits(1);
    }

    #[tokio::test]
    async fn caps_l2_response_before_json_decoding() {
        let server = MockServer::start_async().await;
        let _request = server.mock(|when, then| {
            when.method(POST).path("/");
            then.status(200).body("invalid JSON".repeat(100));
        });
        let config = RpcClientConfig {
            retry: RpcRetryConfig {
                max_attempts: 0,
                ..RpcRetryConfig::default()
            },
            ..RpcClientConfig::default()
        };
        let (client, _) = build_bounded_rpc_client(&server.base_url(), &config, 128).unwrap();
        let error = client
            .request::<_, String>("eth_chainId", ())
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("response exceeds 128 bytes"),
            "{error}"
        );
    }
}
