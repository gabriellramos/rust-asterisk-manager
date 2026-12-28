use super::*;

#[tokio::test]
async fn test_heartbeat_and_watchdog_tokens() {
    let manager = Manager::new();

    // Initially no tokens should be set
    {
        let inner = manager.inner.lock().await;
        assert!(inner.heartbeat_token.is_none());
        assert!(inner.watchdog_token.is_none());
    }

    // Create dummy options for testing
    let opts = ManagerOptions {
        port: 5038,
        host: "127.0.0.1".to_string(),
        username: "test".to_string(),
        password: "test".to_string(),
        events: true,
    };

    // Start heartbeat should set token (even though connection will fail)
    let _ = manager.start_heartbeat().await;
    {
        let inner = manager.inner.lock().await;
        assert!(inner.heartbeat_token.is_some());
    }

    // Start watchdog should set token
    let _ = manager.start_watchdog(opts).await;
    {
        let inner = manager.inner.lock().await;
        assert!(inner.watchdog_token.is_some());
    }

    // Disconnect should clear both tokens
    let _ = manager.disconnect().await;
    {
        let inner = manager.inner.lock().await;
        assert!(inner.heartbeat_token.is_none());
        assert!(inner.watchdog_token.is_none());
    }
}

#[tokio::test]
async fn test_heartbeat_interval_respected() {
    // Use tokio time control to test heartbeat scheduling
    tokio::time::pause();

    let manager = Manager::new();

    // Start heartbeat with a short interval
    let _ = manager.start_heartbeat_with_interval(2).await;

    // Advance time less than interval: no ticks yet
    tokio::time::advance(Duration::from_secs(1)).await;
    {
        let inner = manager.inner.lock().await;
        // Token should be set
        assert!(inner.heartbeat_token.is_some());
    }

    // Advance time to trigger at least one tick
    tokio::time::advance(Duration::from_secs(2)).await;

    // There's no direct public hook for verifying pings were sent without mocking
    // but we can assert that the heartbeat task remains active and didn't panic.
    // Ensure token still exists
    {
        let inner = manager.inner.lock().await;
        assert!(inner.heartbeat_token.is_some());
    }

    // Clean up
    let _ = manager.disconnect().await;
}

#[tokio::test]
async fn test_watchdog_interval_configuration() {
    // Test that watchdog can be started with different intervals
    let manager = Manager::new();

    let opts = ManagerOptions {
        port: 5038,
        host: "127.0.0.1".to_string(),
        username: "test".to_string(),
        password: "test".to_string(),
        events: true,
    };

    // Test default interval (backward compatibility)
    let _ = manager.start_watchdog(opts.clone()).await;
    {
        let inner = manager.inner.lock().await;
        assert!(inner.watchdog_token.is_some());
    }

    // Test custom interval
    let _ = manager.start_watchdog_with_interval(opts.clone(), 5).await;
    {
        let inner = manager.inner.lock().await;
        assert!(inner.watchdog_token.is_some());
    }

    // Clean up
    let _ = manager.disconnect().await;
}

#[tokio::test]
async fn test_watchdog_with_interval_zero_does_not_stop() {
    let (listener, options) = fake_server().await;
    let manager = Manager::new();
    let start = manager.start_watchdog_with_interval(options, 0);
    start.await.unwrap();
    let connection = timeout(Duration::from_secs(3), listener.accept()).await;
    assert!(connection.is_ok(), "the watchdog did not connect");
}

/// Sends `requests` to a server that is busy with them for two seconds, while the
/// heartbeat runs. Returns why the connection was lost, if it was.
async fn heartbeat_during(requests: Vec<ActionRequest>, answers: bool) -> Option<String> {
    let (manager, server) = connect_to_fake_server().await;
    let mut updates = manager.messages_stream().await;
    let serve = tokio::spawn(async move {
        let mut server = BufReader::new(server);
        let busy = Duration::from_secs(if answers { 2 } else { 60 });
        tokio::time::sleep(busy).await;
        answer_actions(&mut server, usize::MAX, |_| "Success").await;
    });
    let actions = requests.into_iter().map(|request| {
        let manager = manager.clone();
        tokio::spawn(async move { manager.send(request).await })
    });
    let actions: Vec<_> = actions.collect();
    // The first ping is sent now, after the actions.
    tokio::time::sleep(Duration::from_millis(100)).await;
    manager.start_heartbeat_with_interval(1).await.unwrap();
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let lost = tokio_stream::StreamExt::filter_map(&mut updates, |update| match update {
        Update::Disconnected { reason } => Some(reason),
        _ => None,
    });
    let lost = timeout(Duration::from_millis(100), Box::pin(lost).next()).await;
    serve.abort();
    actions.iter().for_each(JoinHandle::abort);
    lost.ok().flatten()
}

#[tokio::test]
async fn test_heartbeat_waits_while_the_server_is_busy() {
    let originate = || ActionRequest::new("Originate").header("Channel", "PJSIP/100");
    let short = Duration::from_millis(50);
    let ringing = |milliseconds: &str| originate().header("Timeout", milliseconds);
    let status = || ActionRequest::new("Status").timeout(Duration::from_secs(1));
    let (waiting, without_caller, in_a_row, dead) = tokio::join!(
        heartbeat_during(vec![originate().timeout(Duration::from_secs(3))], true),
        // The caller stops waiting even before the ping, as `send_action` may do.
        heartbeat_during(vec![ringing("3000").timeout(short)], true),
        // The server makes one call after the other.
        heartbeat_during(vec![ringing("1100").timeout(short); 2], true),
        heartbeat_during(vec![status(); 20], false),
    );
    assert_eq!(waiting, None);
    assert_eq!(without_caller, None);
    assert_eq!(in_a_row, None);
    // A dead connection is still detected.
    let reason = "Heartbeat failed: Operation timed out";
    assert_eq!(dead.as_deref(), Some(reason));
}

#[tokio::test]
async fn test_heartbeat_does_not_keep_the_connection() {
    for disconnects in [true, false] {
        let (manager, server) = connect_to_fake_server().await;
        let mut server = BufReader::new(server);
        let request = ActionRequest::new("Status").timeout(Duration::from_secs(3600));
        let action = tokio::spawn({
            let manager = manager.clone();
            async move { manager.send(request).await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        manager.start_heartbeat_with_interval(1).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        action.abort();
        let _ = action.await;
        if disconnects {
            manager.disconnect().await.unwrap();
        }
        let _manager = disconnects.then_some(manager);
        let mut rest = String::new();
        let read = tokio::io::AsyncReadExt::read_to_string(&mut server, &mut rest);
        let closed = timeout(Duration::from_secs(1), read).await;
        assert!(closed.is_ok(), "still open, disconnects: {disconnects}");
        assert!(rest.contains("Action: Ping"));
    }
}
