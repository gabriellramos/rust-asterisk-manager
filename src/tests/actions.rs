use super::*;

#[tokio::test]
async fn test_event_list_with_lost_events_is_an_error() {
    let manager = Manager::new_with_buffer(2);
    let (write_tx, mut write_rx) = mpsc::channel(1);
    manager.inner.lock().await.write_tx = Some(write_tx);

    let request = tokio::spawn({
        let manager = manager.clone();
        async move {
            manager
                .send_action(AmiAction::Custom {
                    action: "CoreShowChannels".to_string(),
                    params: HashMap::new(),
                    action_id: Some("list".to_string()),
                })
                .await
        }
    });
    write_rx.recv().await.unwrap();

    // More events than the buffer holds, all before the caller can read them.
    {
        let mut inner = manager.inner.lock().await;
        let fields = |event: &str| {
            HashMap::from([
                ("Event".to_string(), event.to_string()),
                ("ActionID".to_string(), "list".to_string()),
            ])
        };
        for event in ["CoreShowChannel"; 5]
            .into_iter()
            .chain(["CoreShowChannelsComplete"])
        {
            let _ = inner.event_broadcaster.send(AmiEvent::UnknownEvent {
                event_type: event.to_string(),
                fields: fields(event),
            });
        }
        let response = serde_json::from_value(serde_json::json!({
            "Response": "Success",
            "ActionID": "list",
            "EventList": "start",
        }))
        .unwrap();
        let responder = inner.pending_responses.remove(&(0, "list".to_string()));
        let responder = responder.unwrap().responder;
        responder.send(Ok(response)).unwrap();
    }

    let result = request.await.unwrap();
    assert!(
        matches!(result, Err(AmiError::EventStreamLagged(_))),
        "unexpected result: {result:?}"
    );
}

/// Sends a request with `headers`, and returns the message it writes and the
/// response it returns for the given ActionID.
async fn send_headers(headers: Vec<(&'static str, &'static str)>) -> (String, AmiResponse) {
    let manager = Manager::new();
    let (write_tx, mut write_rx) = mpsc::channel(1);
    manager.inner.lock().await.write_tx = Some(write_tx);
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    let request = tokio::spawn(async move {
        manager
            .send(
                headers
                    .into_iter()
                    .fold(ActionRequest::new("Originate"), |request, (name, value)| {
                        request.header(name, value)
                    }),
            )
            .await
            .unwrap()
    });
    let message = write_rx.recv().await.unwrap().message;
    let action_id = message
        .lines()
        .find_map(|line| {
            line.split_once(": ")
                .filter(|h| h.0.eq_ignore_ascii_case("ActionID"))
        })
        .expect("missing ActionID")
        .1;
    dispatch_tx
        .send(format!(
            "Response: Success\r\nActionID: {action_id}\r\n\r\n"
        ))
        .await
        .unwrap();
    let response = timeout(Duration::from_secs(2), request).await;
    (message, response.expect("no response").unwrap())
}

#[tokio::test]
async fn test_request_keeps_repeated_headers_in_order() {
    let (message, response) = send_headers(vec![
        ("Channel", "PJSIP/100"),
        ("Variable", "B=1"),
        ("Variable", "A=2"),
        ("Variable", "B=3"),
    ])
    .await;
    let action_id = response.action_id.unwrap();
    assert_eq!(
        message,
        format!(
            "Action: Originate\r\nChannel: PJSIP/100\r\nVariable: B=1\r\nVariable: A=2\r\n\
             Variable: B=3\r\nActionID: {action_id}\r\n\r\n"
        )
    );
}

#[tokio::test]
async fn test_request_uses_the_given_action_id() {
    let (message, response) =
        send_headers(vec![("actionid", "mine"), ("Channel", "PJSIP/100")]).await;
    assert_eq!(response.action_id.as_deref(), Some("mine"));
    assert_eq!(
        message,
        "Action: Originate\r\nactionid: mine\r\nChannel: PJSIP/100\r\n\r\n"
    );
}

fn assert_rejected(action: AmiAction) {
    let result = serialize_ami_action(&action);
    assert!(
        matches!(&result, Err(AmiError::SerializeError(message)) if !message.contains("evil")),
        "{action:?} was not rejected: {result:?}"
    );
}

#[test]
fn test_line_breaks_are_rejected_in_every_field() {
    for evil in [
        "evil\r\n\r\nAction: Command",
        "evil\nCommand: x",
        "evil\r",
        "\n",
    ] {
        let evil = || evil.to_string();
        let ok = || "ok".to_string();
        let login = |username, secret, events, action_id| AmiAction::Login {
            username,
            secret,
            events,
            action_id,
        };
        let custom = |action, key, value, action_id| AmiAction::Custom {
            action,
            params: HashMap::from([(key, value)]),
            action_id,
        };
        assert_rejected(login(evil(), ok(), None, None));
        assert_rejected(login(ok(), evil(), None, None));
        assert_rejected(login(ok(), ok(), Some(evil()), None));
        assert_rejected(login(ok(), ok(), None, Some(evil())));
        assert_rejected(AmiAction::Logoff {
            action_id: Some(evil()),
        });
        assert_rejected(AmiAction::Ping {
            action_id: Some(evil()),
        });
        assert_rejected(AmiAction::Command {
            command: evil(),
            action_id: None,
        });
        assert_rejected(AmiAction::Command {
            command: ok(),
            action_id: Some(evil()),
        });
        assert_rejected(custom(evil(), ok(), ok(), None));
        assert_rejected(custom(ok(), evil(), ok(), None));
        assert_rejected(custom(ok(), ok(), evil(), None));
        assert_rejected(custom(ok(), ok(), ok(), Some(evil())));
    }
}

#[test]
fn test_invalid_header_names_are_rejected() {
    for name in ["", "  ", "Channel: evil"] {
        assert_rejected(AmiAction::Custom {
            action: "Hangup".to_string(),
            params: HashMap::from([(name.to_string(), "x".to_string())]),
            action_id: None,
        });
    }
}

#[test]
fn test_values_with_other_special_characters_are_kept() {
    let value = "CDR(a)=1,b: c;d&e|f\t\"naïve\"";
    let serialized = serialize_ami_action(&AmiAction::Custom {
        action: "Setvar".to_string(),
        params: HashMap::from([("Variable".to_string(), value.to_string())]),
        action_id: Some("1".to_string()),
    })
    .unwrap();
    assert_eq!(
        serialized,
        format!("Action: Setvar\r\nVariable: {value}\r\nActionID: 1\r\n\r\n")
    );
}

#[tokio::test]
async fn test_rejected_action_is_not_written_or_left_pending() {
    let manager = Manager::new();
    let (write_tx, mut write_rx) = mpsc::channel(1);
    manager.inner.lock().await.write_tx = Some(write_tx);

    let result = manager
        .send_action(AmiAction::Command {
            command: "core show version\r\n\r\nAction: Logoff".to_string(),
            action_id: None,
        })
        .await;

    assert!(matches!(result, Err(AmiError::SerializeError(_))));
    assert!(write_rx.try_recv().is_err());
    assert!(manager.inner.lock().await.pending_responses.is_empty());
}

#[tokio::test]
async fn test_request_rejects_line_breaks() {
    let manager = Manager::new();
    let (write_tx, mut write_rx) = mpsc::channel(1);
    manager.inner.lock().await.write_tx = Some(write_tx);

    for (action, name, value) in [
        ("Ping\r\nX: y", "Note", "ok"),
        ("Ping", "Note\r\nX", "ok"),
        ("Ping", "Note: x", "ok"),
        ("Ping", "", "ok"),
        ("Ping", "Note", "x\r\n\r\nAction: Logoff"),
        ("Ping", "ActionID", "x\nX: y"),
    ] {
        let request = manager.send(ActionRequest::new(action).header(name, value));
        let result = timeout(Duration::from_millis(200), request).await;
        assert!(
            matches!(
                result,
                Ok(Err(SendError::NotSent(AmiError::SerializeError(_))))
            ),
            "{action:?} {name:?} {value:?} was not rejected"
        );
    }
    assert!(write_rx.try_recv().is_err());
}

fn ping(id: &str) -> ActionRequest {
    ActionRequest::new("Ping")
        .header("ActionID", id)
        .timeout(Duration::from_millis(100))
}

#[tokio::test]
async fn test_action_that_expires_in_the_queue_is_never_sent() {
    let manager = Manager::new();
    let (write_tx, mut write_rx) = mpsc::channel(1);
    manager.inner.lock().await.write_tx = Some(write_tx);

    // Nothing takes messages from the queue, which only has room for the first.
    for id in ["queued", "no-room"] {
        let result = manager.send(ping(id)).await;
        assert!(matches!(result, Err(SendError::NotSent(AmiError::Timeout))));
    }
    assert!(manager.inner.lock().await.pending_responses.is_empty());

    // The writer must skip it.
    let queued = write_rx.recv().await.unwrap();
    assert!(queued.taken.load(Ordering::SeqCst));
    assert!(write_rx.try_recv().is_err());
}

#[tokio::test]
async fn test_writer_skips_messages_that_expired() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap());
    let (client, server) = tokio::join!(client, listener.accept());
    let (_reader, writer) = client.unwrap().into_split();
    let (write_tx, write_rx) = mpsc::channel(2);
    for (message, taken) in [("expired", true), ("current", false)] {
        let outgoing = Outgoing {
            message: message.to_string(),
            taken: Arc::new(AtomicBool::new(taken)),
        };
        write_tx.send(outgoing).await.ok().unwrap();
    }
    drop(write_tx);
    write_messages(Box::new(writer), write_rx).await;

    let mut received = String::new();
    let mut server = server.unwrap().0;
    tokio::io::AsyncReadExt::read_to_string(&mut server, &mut received)
        .await
        .unwrap();
    assert_eq!(received, "current");
}

#[tokio::test]
async fn test_writer_does_not_leave_messages_in_a_buffer() {
    let (client, mut server) = tokio::io::duplex(1024);
    let (write_tx, write_rx) = mpsc::channel(1);
    // As TLS does, this writer may keep the data until it is flushed.
    let writer = tokio::io::BufWriter::new(client);
    let writing = tokio::spawn(write_messages(Box::new(writer), write_rx));
    let outgoing = Outgoing {
        message: "message".to_string(),
        taken: Arc::new(AtomicBool::new(false)),
    };
    write_tx.send(outgoing).await.ok().unwrap();

    let mut received = [0; 7];
    let read = tokio::io::AsyncReadExt::read_exact(&mut server, &mut received);
    timeout(Duration::from_secs(1), read)
        .await
        .expect("the message was not sent")
        .unwrap();
    assert_eq!(&received, b"message");
    assert!(!writing.is_finished());
}

#[tokio::test]
async fn test_action_without_response_may_have_run() {
    let manager = Manager::new();
    let (write_tx, mut write_rx) = mpsc::channel::<Outgoing>(1);
    manager.inner.lock().await.write_tx = Some(write_tx);
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());
    let mut events = manager.all_events_stream().await;

    let (result, _) = tokio::join!(manager.send(ping("late")), async {
        let outgoing = write_rx.recv().await.unwrap();
        outgoing.taken.store(true, Ordering::SeqCst);
    });
    assert!(matches!(
        result,
        Err(SendError::NoResponse(AmiError::Timeout))
    ));
    assert!(manager.inner.lock().await.pending_responses.is_empty());

    // Events of the action still arrive.
    dispatch_tx
        .send("Event: OriginateResponse\r\nActionID: late\r\n\r\n".to_string())
        .await
        .unwrap();
    let event = timeout(Duration::from_secs(2), events.next()).await;
    assert!(matches!(event, Ok(Some(Ok(AmiEvent::UnknownEvent { .. })))));
}

#[tokio::test]
async fn test_action_refused_before_sending_is_not_sent() {
    let manager = Manager::new();
    let result = manager.send(ping("offline")).await;
    assert!(matches!(
        result,
        Err(SendError::NotSent(AmiError::NotConnected))
    ));
    let result = manager.send(ActionRequest::new("Ping\r\n")).await;
    assert!(matches!(
        result,
        Err(SendError::NotSent(AmiError::SerializeError(_)))
    ));
}

#[tokio::test]
async fn test_actions_fail_at_once_when_the_connection_is_lost() {
    let list = "Response: Success\r\nActionID: list\r\nEventList: start\r\n\r\n\
        Event: QueueParams\r\nActionID: list\r\n\r\n";
    for (answer, declared) in [("", false), (list, false), (list, true)] {
        let (manager, server) = connect_to_fake_server().await;
        let mut server = BufReader::new(server);
        let send = tokio::spawn({
            let manager = manager.clone();
            let request = ActionRequest::new("QueueStatus").header("ActionID", "list");
            async move { manager.send(request).await }
        });
        let mut action = String::new();
        while !action.ends_with("\r\n\r\n") {
            server.read_line(&mut action).await.unwrap();
        }
        server.write_all(answer.as_bytes()).await.unwrap();
        while !answer.is_empty() && manager.inner.lock().await.pending_lists.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        if declared {
            // As the heartbeat does, with the connection still open.
            manager.connection_lost(1, "test".to_string()).await;
        } else {
            drop(server);
        }
        let result = timeout(Duration::from_secs(1), send).await;
        let result = result.expect("waited for the timeout").unwrap();
        assert!(
            matches!(
                result,
                Err(SendError::NoResponse(AmiError::ConnectionClosed))
            ),
            "unexpected result: {result:?}"
        );
        assert!(manager.inner.lock().await.pending_responses.is_empty());
    }
}

#[tokio::test]
async fn test_responses_belong_to_their_connection() {
    let (listener, options) = fake_server().await;
    let manager = Manager::new();
    let login = |mut manager: Manager| {
        let options = options.clone();
        tokio::spawn(async move { manager.connect_and_login(options).await })
    };
    let read_login = || async {
        let mut server = BufReader::new(listener.accept().await.unwrap().0);
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            server.read_line(&mut line).await.unwrap();
        }
        server
    };
    let first = login(manager.clone());
    let mut first_server = read_login().await;
    let second = login(manager.clone());
    let mut second_server = read_login().await;

    let respond =
        |response: &str| format!("Response: {response}\r\nActionID: rust-ami-login\r\n\r\n");
    first_server
        .write_all(respond("Error").as_bytes())
        .await
        .unwrap();
    let first = timeout(Duration::from_secs(1), first).await.unwrap();
    assert!(first.unwrap().is_err());
    second_server
        .write_all(respond("Success").as_bytes())
        .await
        .unwrap();
    second.await.unwrap().unwrap();

    // Neither does the loss of the first affect the second.
    let ping = tokio::spawn({
        let manager = manager.clone();
        let request = ActionRequest::new("Ping").header("ActionID", "current");
        async move { manager.send(request).await }
    });
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        second_server.read_line(&mut line).await.unwrap();
    }
    drop(first_server);
    while manager.inner.lock().await.lost_connection == 0 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let response = "Response: Success\r\nActionID: current\r\n\r\n";
    second_server.write_all(response.as_bytes()).await.unwrap();
    ping.await.unwrap().unwrap();
    assert!(manager.is_authenticated().await);
}

/// Reads an action that `manager` sends, which is still waiting.
async fn start_action(
    manager: &Manager,
    server: &mut BufReader<TcpStream>,
    id: &str,
) -> JoinHandle<Result<AmiResponse, SendError>> {
    let manager = manager.clone();
    let request = ActionRequest::new("QueueStatus").header("ActionID", id);
    let action = tokio::spawn(async move { manager.send(request).await });
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        server.read_line(&mut line).await.unwrap();
    }
    action
}

#[tokio::test]
async fn test_slow_server_may_answer_after_the_heartbeat_declares_the_loss() {
    let (manager, server) = connect_to_fake_server().await;
    let mut server = BufReader::new(server);
    let action = start_action(&manager, &mut server, "slow").await;
    manager.connection_lost(1, "test".to_string()).await;
    let response = "Response: Success\r\nActionID: slow\r\n\r\n";
    server.write_all(response.as_bytes()).await.unwrap();
    action.await.unwrap().unwrap();
}

#[tokio::test]
async fn test_list_fails_when_its_replaced_connection_is_lost() {
    let (listener, options) = fake_server().await;
    let mut manager = Manager::new();
    let (login, server) = tokio::join!(
        manager.connect_and_login(options.clone()),
        accept_login(&listener)
    );
    login.unwrap();
    let mut server = BufReader::new(server);
    let list = start_action(&manager, &mut server, "list").await;
    let start = "Response: Success\r\nActionID: list\r\nEventList: start\r\n\r\n";
    server.write_all(start.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (login, _server) =
        tokio::join!(manager.connect_and_login(options), accept_login(&listener));
    login.unwrap();
    assert!(!list.is_finished());
    drop(server);
    let result = timeout(Duration::from_secs(1), list).await;
    let result = result.expect("waited for the timeout").unwrap();
    assert!(matches!(
        result,
        Err(SendError::NoResponse(AmiError::ConnectionClosed))
    ));
    assert!(manager.is_authenticated().await);
}

#[tokio::test]
async fn test_action_without_room_in_the_queue_fails_with_the_connection() {
    let manager = Manager::new();
    let (write_tx, _write_rx) = mpsc::channel(1);
    {
        let mut inner = manager.inner.lock().await;
        inner.connection_id = 1;
        inner.write_tx = Some(write_tx);
    }
    let send = |id: &str| {
        let manager = manager.clone();
        let request = ActionRequest::new("Ping").header("ActionID", id);
        tokio::spawn(async move { manager.send(request).await })
    };
    // The first one fills the queue, and nobody reads it.
    let actions = [send("queued"), send("no-room")];
    while manager.inner.lock().await.pending_responses.len() < 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    manager.inner.lock().await.fail_pending_responses(1);
    for action in actions {
        let result = timeout(Duration::from_secs(1), action).await;
        let result = result.expect("waited for the timeout").unwrap();
        assert!(matches!(
            result,
            Err(SendError::NotSent(AmiError::ConnectionClosed))
        ));
    }
}

#[tokio::test]
async fn test_action_may_wait_forever() {
    let (manager, server) = connect_to_fake_server().await;
    let mut server = BufReader::new(server);
    let request = ActionRequest::new("Ping").timeout(Duration::MAX);
    let (result, _) = tokio::join!(
        manager.send(request),
        answer_actions(&mut server, 1, |_| "Success")
    );
    result.unwrap();
}

#[test]
fn test_only_a_call_without_async_says_how_long_it_takes() {
    let originate = |headers: &[(&str, &str)]| {
        let request = ActionRequest::new("originate");
        headers
            .iter()
            .fold(request, |request, (name, value)| {
                request.header(*name, *value)
            })
            .server_time()
    };
    assert_eq!(originate(&[]), Duration::from_secs(30));
    assert_eq!(originate(&[("timeout", "5000")]), Duration::from_secs(5));
    assert_eq!(originate(&[("Timeout", "-1")]), Duration::MAX);
    assert_eq!(originate(&[("Async", "false")]), Duration::from_secs(30));
    assert_eq!(originate(&[("async", "Yes")]), Duration::ZERO);
    let hangup = ActionRequest::new("Hangup").header("Timeout", "5000");
    assert_eq!(hangup.server_time(), Duration::ZERO);
}
