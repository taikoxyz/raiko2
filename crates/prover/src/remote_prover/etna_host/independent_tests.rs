//! Independent concurrency controls for pure host preparation.
use super::*;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::oneshot;

#[tokio::test(flavor = "current_thread")]
async fn independent_two_cpu_slots_leave_timers_live_and_cancel_waiting_work() {
    static GATE: Semaphore = Semaphore::const_new(2);
    let mut releases = Vec::new();
    let mut running = Vec::new();
    for _ in 0..2 {
        let (started, observed) = oneshot::channel();
        let (release, wait) = mpsc::channel();
        running.push(tokio::spawn(run_preflight_cpu(&GATE, move || {
            started.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(3)).unwrap();
            Ok(())
        })));
        tokio::time::timeout(Duration::from_secs(1), observed)
            .await
            .unwrap()
            .unwrap();
        releases.push(release);
    }
    assert_eq!(GATE.available_permits(), 0);
    let ran = Arc::new(AtomicBool::new(false));
    let observer = ran.clone();
    let mut waiting = Box::pin(run_preflight_cpu(&GATE, move || {
        observer.store(true, Ordering::SeqCst);
        Ok(())
    }));
    std::future::poll_fn(|context| {
        use std::future::Future as _;
        assert!(waiting.as_mut().poll(context).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::time::sleep(Duration::from_millis(10)),
    )
    .await
    .expect("CPU jobs must not obstruct the async timer");
    drop(waiting);
    for release in releases {
        release.send(()).unwrap();
    }
    for task in running {
        task.await.unwrap().unwrap();
    }
    run_preflight_cpu(&GATE, || Ok(())).await.unwrap();
    assert!(
        !ran.load(Ordering::SeqCst),
        "cancelled capacity waiter must never spawn"
    );
    assert_eq!(GATE.available_permits(), 2);
}

#[tokio::test]
async fn independent_panicking_cpu_work_returns_capacity_and_typed_error() {
    static GATE: Semaphore = Semaphore::const_new(1);
    let error = run_preflight_cpu(&GATE, || -> RaikoResult<()> {
        panic!("synthetic preparation failure")
    })
    .await
    .unwrap_err();
    assert!(matches!(error, RaikoError::Preflight(message) if message.contains("worker failed")));
    assert_eq!(GATE.available_permits(), 1);
    assert_eq!(run_preflight_cpu(&GATE, || Ok(17)).await.unwrap(), 17);
}
