use super::*;

#[tokio::test]
async fn test_event_internal_connection_lost() {
    // 1. Cria um manager vazio, como no teste anterior.
    let manager = Manager::new();

    // 2. Get the event stream BEFORE sending the event.
    let mut stream = manager.all_events_stream().await;

    // 3. Send the event internally to simulate a disconnection.
    //    This part works again because of `pub(crate)`.
    {
        let inner = manager.inner.lock().await;
        let _ = inner
            .event_broadcaster
            .send(AmiEvent::InternalConnectionLost {
                error: "simulated".to_string(),
            });
    }

    // 4. Verifica se o evento foi recebido corretamente pelo stream.
    let ev = stream.next().await.unwrap().unwrap();
    match ev {
        AmiEvent::InternalConnectionLost { error } => {
            assert_eq!(error, "simulated");
        }
        _ => panic!("Expected InternalConnectionLost"),
    }
}

#[tokio::test]
async fn test_connection_lost_event_emission() {
    // Test that synthetic connection lost events are properly emitted
    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;

    // Manually emit a connection lost event
    {
        let inner = manager.inner.lock().await;
        let _ = inner
            .event_broadcaster
            .send(AmiEvent::InternalConnectionLost {
                error: "test connection lost".to_string(),
            });
    }

    // Verify the event is received
    let event = stream.next().await.unwrap().unwrap();
    match event {
        AmiEvent::InternalConnectionLost { error } => {
            assert_eq!(error, "test connection lost");
        }
        _ => panic!("Expected InternalConnectionLost event"),
    }
}

#[tokio::test]
async fn test_connection_loss_is_reported_once_and_ignores_older_connections() {
    let manager = Manager::new();
    let (write_tx, _write_rx) = mpsc::channel(1);
    let mut events = {
        let mut inner = manager.inner.lock().await;
        inner.connection_id = 2;
        inner.logged_in_connection = Some(2);
        inner.authenticated = true;
        inner.write_tx = Some(write_tx);
        inner.event_broadcaster.subscribe()
    };

    manager.connection_lost(1, "older".to_string()).await;
    assert!(manager.is_authenticated().await);
    assert!(events.try_recv().is_err());

    manager.connection_lost(2, "heartbeat".to_string()).await;
    manager.connection_lost(2, "reader".to_string()).await;
    assert!(!manager.is_authenticated().await);
    assert!(matches!(events.try_recv(),
        Ok(AmiEvent::InternalConnectionLost { error }) if error == "heartbeat"));
    assert!(events.try_recv().is_err());

    let ping = manager.send_action(AmiAction::Ping { action_id: None });
    assert!(matches!(ping.await, Err(AmiError::NotConnected)));
}

async fn send_numbered_events(server: &mut TcpStream, count: usize) {
    let events: String = (1..=count).map(|n| format!("Event: {n}\r\n\r\n")).collect();
    server.write_all(events.as_bytes()).await.unwrap();
}

/// Reads what is in the buffer after everything has arrived.
async fn read_late(
    mut events: impl Stream<Item = Result<AmiEvent, BroadcastStreamRecvError>> + Unpin,
) -> Vec<String> {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut names = Vec::new();
    while let Ok(Some(event)) = timeout(Duration::from_millis(100), events.next()).await {
        match event {
            Ok(AmiEvent::UnknownEvent { event_type, .. }) => names.push(event_type),
            Ok(AmiEvent::InternalConnectionLost { .. }) => names.push("lost".to_string()),
            Ok(event) => panic!("unexpected event: {event:?}"),
            Err(BroadcastStreamRecvError::Lagged(_)) => {}
        }
    }
    names
}

#[tokio::test]
async fn test_connection_lost_comes_after_every_event_of_the_connection() {
    let (manager, mut server) = connect_to_fake_server().await;
    let events = manager.all_events_stream().await;
    send_numbered_events(&mut server, 900).await;
    drop(server);
    while manager.is_authenticated().await {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let mut expected: Vec<_> = (838..=900).map(|n| n.to_string()).collect();
    expected.push("lost".to_string());
    assert_eq!(read_late(events).await, expected);
}

#[tokio::test]
async fn test_no_event_comes_after_the_connection_was_declared_lost() {
    let (manager, mut server) = connect_to_fake_server().await;
    let events = manager.all_events_stream().await;
    // As the heartbeat does, when the server does not answer in time.
    manager.connection_lost(1, "test".to_string()).await;
    send_numbered_events(&mut server, 100).await;

    assert_eq!(read_late(events).await, ["lost"]);
}

fn message(block: &str) -> Update {
    Update::Message(AmiMessage::parse(block))
}

#[tokio::test]
async fn test_messages_stream_has_the_messages_between_the_connection_updates() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let mut updates = manager.messages_stream().await;
    let serve = async {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            server.read_line(&mut line).await.unwrap();
        }
        // All at once, so that the events arrive before the login ends.
        let data = "Response: Success\r\nActionID: rust-ami-login\r\n\r\n\
            Event: FullyBooted\r\nX: 1\r\nX: 2\r\n\r\nEvent: Hangup\r\n\r\n";
        server.write_all(data.as_bytes()).await.unwrap();
        server
    };
    let (login, server) = tokio::join!(manager.connect_and_login(options), serve);
    login.unwrap();
    let expected = [
        Update::Connected,
        message("Event: FullyBooted\r\nX: 1\r\nX: 2\r\n\r\n"),
        message("Event: Hangup\r\n\r\n"),
    ];
    assert_eq!(read_updates(&mut updates).await, expected);

    drop(server);
    let updates = read_updates(&mut updates).await;
    assert!(
        matches!(updates[..], [Update::Disconnected { .. }]),
        "{updates:?}"
    );
}

#[tokio::test]
async fn test_messages_stream_tells_how_many_updates_a_slow_reader_missed() {
    let (manager, mut server) = connect_to_fake_server().await;
    let mut updates = manager.messages_stream().await;
    send_numbered_events(&mut server, 100).await;
    drop(server);
    while manager.is_authenticated().await {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let updates = read_updates(&mut updates).await;
    // 100 messages and the loss, in a buffer of 64.
    assert_eq!(updates[0], Update::Missed(37));
    assert_eq!(updates[1], message("Event: 38\r\n\r\n"));
    assert_eq!(updates.len(), 65);
    assert!(matches!(updates[64], Update::Disconnected { .. }));
}

#[tokio::test]
async fn test_second_login_ends_the_updates_of_the_first_connection() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let mut updates = manager.messages_stream().await;
    let mut servers = Vec::new();
    for _ in 0..2 {
        let login = manager.connect_and_login(options.clone());
        let (login, server) = tokio::join!(login, accept_login(&listener));
        login.unwrap();
        servers.push(server);
    }
    for (server, name) in servers.iter_mut().zip(["Old", "New"]) {
        let event = format!("Event: {name}\r\n\r\n");
        let _ = server.write_all(event.as_bytes()).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(servers);

    let updates = read_updates(&mut updates).await;
    let first = ["connected", "disconnected"];
    let second = ["connected", "New", "disconnected"];
    assert_eq!(update_names(&updates), [&first[..], &second].concat());
}

#[tokio::test]
async fn test_loss_declared_by_the_heartbeat_ends_the_updates() {
    let (manager, mut server) = connect_to_fake_server().await;
    let mut updates = manager.messages_stream().await;
    manager.connection_lost(1, "test".to_string()).await;
    send_numbered_events(&mut server, 3).await;
    drop(server);
    let updates = read_updates(&mut updates).await;
    assert_eq!(update_names(&updates), ["disconnected"]);
}
