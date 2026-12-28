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

/// Counts the pings that a server gets in 2.5 seconds.
async fn count_pings(manager: &Manager, server: TcpStream) -> usize {
    let mut server = BufReader::new(server);
    let mut pings = 0;
    let answer = async {
        let mut id = String::new();
        let mut line = String::new();
        while server.read_line(&mut line).await.unwrap() > 0 {
            if let Some(value) = line.strip_prefix("ActionID: ") {
                id = value.trim().to_string();
            } else if line == "\r\n" {
                pings += 1;
                let pong = format!("Response: Success\r\nActionID: {id}\r\n\r\n");
                server.write_all(pong.as_bytes()).await.unwrap();
            }
            line.clear();
        }
    };
    let _ = timeout(Duration::from_millis(2500), answer).await;
    assert!(manager.is_authenticated().await);
    pings
}

#[tokio::test]
async fn test_heartbeat_pings_at_its_interval() {
    let (manager, server) = connect_to_fake_server().await;
    manager.start_heartbeat_with_interval(1).await.unwrap();
    // At once, and after one and two seconds, but a slow machine may miss the last.
    let pings = count_pings(&manager, server).await;
    assert!((2..=3).contains(&pings), "{pings}");
}

#[tokio::test]
async fn test_second_heartbeat_replaces_the_first() {
    let (manager, server) = connect_to_fake_server().await;
    manager.start_heartbeat_with_interval(1).await.unwrap();
    manager.start_heartbeat_with_interval(60).await.unwrap();
    assert_eq!(count_pings(&manager, server).await, 1);
}

#[tokio::test]
async fn test_second_watchdog_replaces_the_first() {
    let manager = Manager::new();
    let (first, first_options) = fake_server().await;
    let (second, second_options) = fake_server().await;
    manager.start_watchdog(first_options).await.unwrap();
    manager.start_watchdog(second_options).await.unwrap();
    let login = timeout(Duration::from_secs(5), accept_login(&second)).await;
    let _server = login.unwrap();
    let other = timeout(Duration::from_millis(1500), first.accept()).await;
    assert!(other.is_err(), "the first watchdog still connects");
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
