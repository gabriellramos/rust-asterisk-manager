use super::*;

#[tokio::test]
async fn test_manager_new_and_auth_flag() {
    // A criação de `opts` não é mais necessária para este teste.
    let manager = Manager::new(); // Manager::new() agora não tem argumentos.
    assert!(!manager.is_authenticated().await);
}

#[tokio::test]
async fn test_manager_new_with_buffer() {
    let manager = Manager::new_with_buffer(512);
    assert!(!manager.is_authenticated().await);

    // Test that the buffer size is respected by checking we can create the stream
    let _stream = manager.all_events_stream().await;
}

#[tokio::test]
async fn test_refused_login_is_not_an_update() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let mut updates = manager.messages_stream().await;
    let serve = async {
        let mut server = listener.accept().await.unwrap().0;
        let response = "Response: Error\r\nActionID: rust-ami-login\r\n\r\n";
        server.write_all(response.as_bytes()).await.unwrap();
    };
    let (login, ()) = tokio::join!(manager.connect_and_login(options), serve);
    assert!(login.is_err());
    assert_eq!(read_updates(&mut updates).await, []);
}

#[tokio::test]
async fn test_filter_is_set_before_the_events_of_each_connection() {
    let (listener, options) = fake_server().await;
    let mut other = Manager::new();
    let _manager = other
        .clone()
        .with_event_filter(EventFilter::only(["Hangup"]));
    let mut updates = other.messages_stream().await;
    for _ in 0..2 {
        let (login, (actions, _server)) = tokio::join!(
            other.connect_and_login(options.clone()),
            serve_actions(&listener, 3, |_| "Success")
        );
        login.unwrap();
        assert!(actions[0].contains("|Events: off|"), "{actions:?}");
        assert!(actions[1].starts_with("Action: Filter|"), "{actions:?}");
        assert_eq!(actions[2], "Action: Events|EventMask: on|");
    }
    let updates = read_updates(&mut updates).await;
    assert_eq!(update_names(&updates)[0], "connected");
}

#[tokio::test]
async fn test_connected_comes_when_the_events_start() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new().with_event_filter(EventFilter::except(["VarSet"]));
    let mut updates = manager.messages_stream().await;
    let login = tokio::spawn(async move {
        manager.connect_and_login(options).await.unwrap();
        manager
    });
    // Leaves the last action without an answer.
    let (_, mut server) = serve_actions(&listener, 2, |_| "Success").await;
    assert_eq!(read_updates(&mut updates).await, []);

    let mut action = String::new();
    while !action.ends_with("\r\n\r\n") {
        server.read_line(&mut action).await.unwrap();
    }
    let id = action.split_once("ActionID: ").unwrap().1;
    let response = format!("Response: Success\r\nActionID: {id}Event: First\r\n\r\n");
    server.write_all(response.as_bytes()).await.unwrap();
    let updates = read_updates(&mut updates).await;
    assert_eq!(update_names(&updates), ["connected", "First"]);
    assert!(login.await.unwrap().is_authenticated().await);
}

#[tokio::test]
async fn test_loss_while_setting_the_filter_fails_the_login() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new().with_event_filter(EventFilter::only(["Hangup"]));
    let mut updates = manager.messages_stream().await;
    let (login, _) = tokio::join!(manager.connect_and_login(options), async {
        drop(serve_actions(&listener, 1, |_| "Success").await);
    });
    assert!(
        matches!(login, Err(AmiError::ConnectionClosed)),
        "{login:?}"
    );
    assert!(!manager.is_authenticated().await);
    assert_eq!(read_updates(&mut updates).await, []);
}

#[tokio::test]
async fn test_connection_without_events_does_not_ask_for_them() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new().with_event_filter(EventFilter::none());
    let mut updates = manager.messages_stream().await;
    let (login, (actions, _server)) = tokio::join!(
        manager.connect_and_login(options),
        serve_actions(&listener, 1, |_| "Success")
    );
    login.unwrap();
    assert!(actions[0].contains("|Events: off|"), "{actions:?}");
    assert_eq!(read_updates(&mut updates).await, [Update::Connected]);
}

#[tokio::test]
async fn test_refused_filter_fails_the_connection() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new().with_event_filter(EventFilter::only(["Hangup"]));
    let mut updates = manager.messages_stream().await;
    let respond = |action: &str| match action.starts_with("Action: Filter") {
        true => "Error\r\nMessage: Permission denied",
        false => "Success",
    };
    let (login, (actions, _)) = tokio::join!(
        manager.connect_and_login(options),
        serve_actions(&listener, 3, respond)
    );
    match login {
        Err(AmiError::ActionFailed { response }) => {
            assert_eq!(response.message.as_deref(), Some("Permission denied"));
        }
        result => panic!("unexpected result: {result:?}"),
    }
    // The connection is closed, without asking for the events.
    assert_eq!(actions.len(), 2, "{actions:?}");
    assert!(!manager.is_authenticated().await);
    assert_eq!(read_updates(&mut updates).await, []);
}

#[tokio::test]
async fn test_login_does_not_continue_in_another_connection() {
    let (listener, options) = fake_server().await;
    let filter = EventFilter::except(["First", "Second"]);
    let mut first = Manager::new().with_event_filter(filter);
    let mut second = first.clone();
    let login = tokio::spawn({
        let options = options.clone();
        async move { first.connect_and_login(options).await }
    });
    // The first connection waits for the answer to its first filter.
    let (_, mut old_server) = serve_actions(&listener, 1, |_| "Success").await;
    let mut filter = String::new();
    while !filter.ends_with("\r\n\r\n") {
        old_server.read_line(&mut filter).await.unwrap();
    }

    let (replaced, (actions, _server)) = tokio::join!(second.connect_and_login(options), async {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let id = filter.split_once("ActionID: ").unwrap().1;
        let response = format!("Response: Success\r\nActionID: {id}");
        // Only now, when the second connection has replaced the first.
        old_server.write_all(response.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        (answer_actions(&mut server, 4, |_| "Success").await, server)
    });
    replaced.unwrap();
    assert!(actions[0].starts_with("Action: Login|"), "{actions:?}");
    assert!(actions[1].contains("First"), "{actions:?}");
    assert!(actions[2].contains("Second"), "{actions:?}");
    assert_eq!(actions[3], "Action: Events|EventMask: on|");
    let result = login.await.unwrap();
    assert!(
        matches!(result, Err(AmiError::ConnectionClosed)),
        "{result:?}"
    );
}

#[tokio::test]
async fn test_refused_login_replaces_the_connection() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    for (answer, is_accepted) in [("Success", true), ("Error", false)] {
        let (login, _server) = tokio::join!(
            manager.connect_and_login(options.clone()),
            serve_actions(&listener, 1, move |_| answer)
        );
        assert_eq!(login.is_ok(), is_accepted);
        assert_eq!(manager.is_authenticated().await, is_accepted);
    }
}

#[tokio::test]
async fn test_manager_is_authenticated_when_connected_is_sent() {
    let manager = Manager::new();
    let mut inner = manager.inner.lock().await;
    inner.connection_id = 1;
    inner.write_tx = Some(mpsc::channel(1).0);
    inner.announce_connection(1);
    assert!(inner.authenticated);

    // `disconnect` during the login.
    inner.authenticated = false;
    inner.write_tx = None;
    inner.announce_connection(1);
    assert!(!inner.authenticated);
}
