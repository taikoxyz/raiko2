use super::*;

#[tokio::test]
async fn mismatched_worker_configuration_is_rejected() {
    let config = ServiceConfig::default();
    let mut bytes = Vec::new();
    announce(&mut bytes, RuntimeMode::Native, &config, &[1; 20])
        .await
        .unwrap();
    for changed in [
        ServiceConfig {
            fork: "etna".into(),
            ..config.clone()
        },
        ServiceConfig {
            instance_id: 5,
            ..config.clone()
        },
        ServiceConfig {
            etna_max_blocks: 100,
            ..config.clone()
        },
    ] {
        assert!(
            check_hello(&mut bytes.as_slice(), RuntimeMode::Native, &changed)
                .await
                .is_err()
        );
    }
    assert!(
        check_hello(&mut bytes.as_slice(), RuntimeMode::Tee, &config)
            .await
            .is_err()
    );
    assert_eq!(
        check_hello(&mut bytes.as_slice(), RuntimeMode::Native, &config)
            .await
            .unwrap(),
        [1; 20]
    );
}

#[tokio::test]
async fn reject_bad_headers_and_truncated_frames() {
    let mut frame = Vec::new();
    send(&mut frame, Operation::Etna, 0, 1, b"job")
        .await
        .unwrap();
    assert!(receive(&mut &frame[..0]).await.unwrap().is_none());
    for end in 1..frame.len() {
        assert!(receive(&mut &frame[..end]).await.is_err());
    }
    for offset in [0, 4, 5, 15] {
        let mut bad = frame.clone();
        bad[offset] = 255;
        assert!(receive(&mut bad.as_slice()).await.is_err());
    }
}

#[tokio::test]
async fn replies_must_match_the_active_exchange() {
    for (op, id, status) in [
        (Operation::Etna, 9, 200),
        (Operation::Shasta, 1, 200),
        (Operation::Etna, 1, 0),
        (Operation::Etna, 1, 400),
    ] {
        let (mut client, mut server) = tokio::io::duplex(128);
        send(&mut server, op, status, id, b"response")
            .await
            .unwrap();
        let result = exchange(&mut client, Operation::Etna, 1, b"request").await;
        assert_eq!(result.is_ok(), status == 400);
        assert_eq!(
            receive(&mut server).await.unwrap().unwrap().body,
            b"request"
        );
    }
}
