// Included inside generated_fixture_independent_tests; existing CI explicitly runs its caller.
mod offload_independent {
    use super::*;
    use std::{
        sync::{Condvar, Mutex, atomic::AtomicBool},
        time::Duration,
    };
    use tokio::sync::Notify;

    #[derive(Default)]
    struct Latch {
        released: Mutex<bool>,
        changed: Condvar,
        entered: Notify,
        timed_out: AtomicBool,
    }

    struct ReleaseOnDrop(Arc<Latch>);

    impl ReleaseOnDrop {
        fn release(&self) {
            *self.0.released.lock().unwrap() = true;
            self.0.changed.notify_all();
        }
    }

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            self.release();
        }
    }

    #[derive(Clone, Default)]
    struct LatchedTee {
        inner: SyntheticTee,
        latch: Arc<Latch>,
    }

    impl TeeProvider for LatchedTee {
        fn save_private_key(&self, _: &SecretKey) -> anyhow::Result<()> {
            panic!("proving must not write a key")
        }
        fn load_private_key(&self) -> anyhow::Result<SecretKey> {
            let released = self.latch.released.lock().unwrap();
            self.latch.entered.notify_one();
            let (_released, timeout) = self
                .latch
                .changed
                .wait_timeout_while(released, Duration::from_secs(5), |released| !*released)
                .unwrap();
            if timeout.timed_out() {
                self.latch.timed_out.store(true, Ordering::SeqCst);
                anyhow::bail!("test key latch timed out; verification blocked the executor");
            }
            self.inner.load_private_key()
        }
        fn load_quote(&self, address: Address) -> anyhow::Result<Vec<u8>> {
            self.inner.load_quote(address)
        }
    }

    fn post(bytes: Vec<u8>) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/prove/etna")
            .header("content-type", "application/json")
            .body(Body::from(bytes))
            .unwrap()
    }

    async fn status(app: axum::Router, request: Request<Body>) -> StatusCode {
        tokio::time::timeout(Duration::from_secs(1), app.oneshot(request))
            .await
            .expect("unrelated requests must not wait for blocking verification")
            .unwrap()
            .status()
    }

    pub(super) async fn assert_http_offload_and_cancellation(bytes: &[u8]) {
        let provider = LatchedTee::default();
        let release = ReleaseOnDrop(provider.latch.clone());
        let app = crate::server::router(crate::server::SgxProver {
            provider: provider.clone(),
            service_config: crate::config::ServiceConfig {
                listen_addr: "127.0.0.1:0".to_owned(),
                fork: "etna".to_owned(),
                instance_id: INSTANCE_ID,
                etna_max_blocks: 100,
            },
        });
        let first = tokio::spawn(app.clone().oneshot(post(bytes.to_vec())));
        tokio::time::timeout(Duration::from_secs(20), provider.latch.entered.notified())
            .await
            .expect("genuine verification must reach the synthetic key latch");
        assert!(!provider.latch.timed_out.load(Ordering::SeqCst));
        let health = Request::builder()
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        assert_eq!(status(app.clone(), health).await, StatusCode::OK);
        assert_eq!(
            status(app.clone(), post(b"{".to_vec())).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        first.abort();
        let Err(cancelled) = first.await else {
            panic!("latched request completed before cancellation");
        };
        assert!(cancelled.is_cancelled());
        assert_eq!(
            status(app.clone(), post(b"{".to_vec())).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
        release.release();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let response = status(app.clone(), post(b"{".to_vec())).await;
                if response != StatusCode::SERVICE_UNAVAILABLE {
                    assert_eq!(response, StatusCode::BAD_REQUEST);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("capacity must return after blocking verification finishes");
        assert!(!provider.latch.timed_out.load(Ordering::SeqCst));
        assert_eq!(provider.inner.keys.load(Ordering::SeqCst), 1);
        assert_eq!(provider.inner.quotes.load(Ordering::SeqCst), 1);
    }
}
