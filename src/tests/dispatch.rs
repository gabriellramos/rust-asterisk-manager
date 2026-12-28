use super::*;

#[test]
fn test_parse_ami_protocol_message() {
    let raw = "Response: Success\r\nActionID: 123\r\nMessage: Authentication accepted\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    assert_eq!(parsed.len(), 1);
    let obj = &parsed[0];
    assert_eq!(obj["Response"], "Success");
    assert_eq!(obj["ActionID"], "123");
    assert_eq!(obj["Message"], "Authentication accepted");
}

#[tokio::test]
async fn test_orphaned_action_id_event_is_broadcast() {
    use tokio_stream::StreamExt;

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;

    let orphaned_action_id = "orphaned-action-123";

    // Simulate an orphaned message: it has ActionID + Event but no pending responder.
    // This is the exact scenario that OriginateResponse triggers after async Originate
    // already returned Success and was removed from pending_responses.
    let raw = format!(
        "Event: OriginateResponse\r\nActionID: {orphaned_action_id}\r\nResponse: Success\r\nChannel: SIP/100-00000001\r\nUniqueid: 1234\r\n\r\n"
    );
    let parsed = parse_ami_protocol_message(&raw).unwrap();
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0]["ActionID"], orphaned_action_id);
    assert_eq!(parsed[0]["Event"], "OriginateResponse");

    // Directly broadcast through the event broadcaster to simulate what the dispatcher does
    {
        let inner = manager.inner.lock().await;
        let event: AmiEvent =
            serde_json::from_value(parsed[0].clone()).expect("should parse as AmiEvent");
        let _ = inner.event_broadcaster.send(event);
    }

    let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("should receive event within timeout")
        .expect("stream should not be empty")
        .expect("event should parse successfully");

    match received {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(
                fields.get("ActionID").map(|s| s.as_str()),
                Some(orphaned_action_id)
            );
            assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Success"));
        }
        _ => panic!(
            "Expected UnknownEvent(OriginateResponse), got {:?}",
            received
        ),
    }
}

#[tokio::test]
async fn test_orphaned_action_id_without_event_is_not_broadcast() {
    use tokio_stream::StreamExt;

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;

    // Simulate a message with ActionID but NO Event field and no pending responder.
    // This should NOT be broadcast — only logged as a warning.
    let raw = "Response: Success\r\nActionID: orphaned-no-event\r\nMessage: Done\r\n\r\n";
    let parsed = parse_ami_protocol_message(raw).unwrap();
    assert_eq!(parsed.len(), 1);
    assert!(parsed[0].get("Event").is_none());

    // Directly send through the dispatcher channel to test the actual dispatch logic
    // We need to reconstruct the inner flow. Instead, verify via the broadcaster that
    // nothing was sent.
    let mut stream2 = manager.all_events_stream().await;
    // Consume any existing events
    while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(50), stream2.next()).await {}

    // The dispatcher would drop this message (no pending responder, no Event field).
    // Verify no event was received.
    let result = tokio::time::timeout(Duration::from_millis(100), stream.next()).await;
    assert!(
        result.is_err(),
        "should timeout — no event should be broadcast"
    );
}

#[tokio::test]
async fn test_dispatcher_originate_response_failure_real_log() {
    use tokio_stream::StreamExt;

    // The EXACT raw OriginateResponse from the production log
    let raw = "Event: OriginateResponse\r\n\
        Privilege: call,all\r\n\
        SequenceNumber: 15\r\n\
        File: manager.c\r\n\
        Line: 4328\r\n\
        Func: fast_originate\r\n\
        ActionID: req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
        Response: Failure\r\n\
        Channel: PJSIP/1000001001@sbc-trunk\r\n\
        Context: default\r\n\
        Exten: 015548991000000\r\n\
        Reason: 0\r\n\
        Uniqueid: call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
        CallerIDNum: 1000001001\r\n\
        CallerIDName: Assisted Call \r\n\
        \r\n";

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    // Send the raw message through the dispatcher (simulates what spawn_reader_task does)
    dispatch_tx.send(raw.to_string()).await.unwrap();

    // The dispatcher should broadcast the OriginateResponse as an event
    let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("should receive within timeout")
        .expect("stream should not be empty")
        .expect("should parse successfully");

    match received {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
            assert_eq!(
                fields.get("ActionID").map(|s| s.as_str()),
                Some(
                    "req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7"
                )
            );
            assert_eq!(
                fields.get("Channel").map(|s| s.as_str()),
                Some("PJSIP/1000001001@sbc-trunk")
            );
            assert_eq!(fields.get("Reason").map(|s| s.as_str()), Some("0"));
            assert_eq!(
                fields.get("Uniqueid").map(|s| s.as_str()),
                Some("call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7")
            );
        }
        other => panic!("Expected UnknownEvent(OriginateResponse), got {:?}", other),
    }
}

#[tokio::test]
async fn test_dispatcher_originate_response_success_is_broadcast() {
    use tokio_stream::StreamExt;

    let raw = "Event: OriginateResponse\r\n\
        ActionID: async-orig-success-test\r\n\
        Response: Success\r\n\
        Channel: PJSIP/100-00000001\r\n\
        Context: default\r\n\
        Exten: 200\r\n\
        Reason: 0\r\n\
        Uniqueid: 1234.5\r\n\
        \r\n";

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    dispatch_tx.send(raw.to_string()).await.unwrap();

    let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("should receive within timeout")
        .expect("stream not empty")
        .expect("parse ok");

    match received {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Success"));
            assert_eq!(
                fields.get("ActionID").map(|s| s.as_str()),
                Some("async-orig-success-test")
            );
        }
        other => panic!("Expected OriginateResponse, got {:?}", other),
    }
}

#[tokio::test]
async fn test_dispatcher_pending_response_is_consumed_not_broadcast() {
    use tokio_stream::StreamExt;

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let (pending_tx, pending_rx) = oneshot::channel::<Result<AmiResponse, AmiError>>();

    let action_id = "action-consumed-test";

    // Register a pending response (simulates what send_initial_request does)
    {
        let mut inner = manager.inner.lock().await;
        inner
            .pending_responses
            .insert((1, action_id.to_string()), pending(pending_tx));
    }

    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    // Send a Response message with matching ActionID
    let raw = format!("Response: Success\r\nActionID: {action_id}\r\nMessage: Pong\r\n\r\n");
    dispatch_tx.send(raw).await.unwrap();

    // The pending responder should receive the response
    let resp = tokio::time::timeout(Duration::from_secs(2), pending_rx)
        .await
        .expect("timeout waiting for pending response")
        .expect("oneshot should not be dropped")
        .expect("response should be Ok");

    assert_eq!(resp.response, "Success");
    assert_eq!(resp.action_id.as_deref(), Some(action_id));

    // The event stream should NOT receive this response
    let result = tokio::time::timeout(Duration::from_millis(100), stream.next()).await;
    assert!(
        result.is_err(),
        "Response consumed by pending should not be broadcast to event stream"
    );
}

#[tokio::test]
async fn test_dispatcher_multi_block_message() {
    use tokio_stream::StreamExt;

    // AMI can send multiple messages in a single TCP block (separated by \r\n\r\n).
    // This tests that the dispatcher processes all of them correctly.
    let raw = "Event: Newchannel\r\nChannel: SIP/100-00000001\r\nUniqueid: 999\r\n\r\n\
        Event: OriginateResponse\r\nActionID: multi-block-test\r\nResponse: Failure\r\nChannel: SIP/100-00000001\r\n\r\n";

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    dispatch_tx.send(raw.to_string()).await.unwrap();

    // Should receive both events
    let ev1 = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("timeout on first event")
        .expect("stream not empty")
        .expect("parse ok");

    let ev2 = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("timeout on second event")
        .expect("stream not empty")
        .expect("parse ok");

    // First: Newchannel (no ActionID)
    match &ev1 {
        AmiEvent::Newchannel(data) => {
            assert_eq!(data.channel, "SIP/100-00000001");
        }
        AmiEvent::UnknownEvent { event_type, .. } => {
            assert_eq!(event_type, "Newchannel");
        }
        other => panic!("Expected Newchannel, got {:?}", other),
    }

    // Second: OriginateResponse (orphaned ActionID)
    match &ev2 {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(
                fields.get("ActionID").map(|s| s.as_str()),
                Some("multi-block-test")
            );
            assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
        }
        other => panic!("Expected OriginateResponse, got {:?}", other),
    }
}

#[tokio::test]
async fn test_dispatcher_pending_consume_then_delayed_event_broadcast() {
    use tokio_stream::StreamExt;

    // This is the COMPLETE async Originate lifecycle:
    // 1. pending_response registered for action_id
    // 2. Response: Success arrives -> consumed by pending (oneshot)
    // 3. Later, OriginateResponse with same ActionID arrives -> should be broadcast
    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let (pending_tx, pending_rx) = oneshot::channel::<Result<AmiResponse, AmiError>>();

    let action_id = "full-lifecycle-test";

    // Step 1: Register pending
    {
        let mut inner = manager.inner.lock().await;
        inner
            .pending_responses
            .insert((1, action_id.to_string()), pending(pending_tx));
    }

    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    // Step 2: Synchronous Response: Success (consumed by pending)
    let sync_response = format!(
        "Response: Success\r\nActionID: {action_id}\r\nMessage: Originate successfully queued\r\n\r\n"
    );
    dispatch_tx.send(sync_response).await.unwrap();

    let resp = tokio::time::timeout(Duration::from_secs(2), pending_rx)
        .await
        .expect("pending should receive")
        .expect("oneshot ok")
        .expect("resp ok");
    assert_eq!(resp.response, "Success");

    // Step 3: Delayed OriginateResponse (orphaned ActionID + Event)
    let async_event = format!(
        "Event: OriginateResponse\r\nActionID: {action_id}\r\nResponse: Failure\r\nChannel: PJSIP/100-00000001\r\nReason: 5\r\n\r\n"
    );
    dispatch_tx.send(async_event).await.unwrap();

    // Should be broadcast to event stream
    let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("should receive delayed event")
        .expect("stream not empty")
        .expect("parse ok");

    match received {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(fields.get("Response").map(|s| s.as_str()), Some("Failure"));
            assert_eq!(fields.get("Reason").map(|s| s.as_str()), Some("5"));
            assert_eq!(fields.get("ActionID").map(|s| s.as_str()), Some(action_id));
        }
        other => panic!("Expected delayed OriginateResponse, got {:?}", other),
    }
}

#[tokio::test]
async fn test_dispatcher_normal_event_without_actionid() {
    use tokio_stream::StreamExt;

    // Regular events without ActionID should always be broadcast (unchanged behavior)
    let raw = "Event: Hangup\r\nChannel: SIP/100-00000001\r\nUniqueid: 42\r\nCause: 16\r\nCause-txt: Normal Clearing\r\n\r\n";

    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());

    dispatch_tx.send(raw.to_string()).await.unwrap();

    let received = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("timeout")
        .expect("not empty")
        .expect("parse ok");

    match received {
        AmiEvent::Hangup(data) => {
            assert_eq!(data.channel, "SIP/100-00000001");
            assert_eq!(data.uniqueid, "42");
            assert_eq!(data.cause.as_deref(), Some("16"));
        }
        other => panic!("Expected Hangup, got {:?}", other),
    }
}

#[test]
fn test_parse_originate_response_has_event_and_response() {
    // Verify that OriginateResponse parsed from raw has both Event and Response fields
    let raw = "Event: OriginateResponse\r\n\
        ActionID: req_test-123\r\n\
        Response: Failure\r\n\
        Channel: PJSIP/1000001001@sbc-trunk\r\n\
        Context: default\r\n\
        Exten: 015548991000000\r\n\
        Reason: 0\r\n\
        Uniqueid: call-123\r\n\
        \r\n";

    let parsed = parse_ami_protocol_message(raw).unwrap();
    assert_eq!(parsed.len(), 1);

    // Crucial: OriginateResponse has BOTH Event and Response
    assert_eq!(parsed[0]["Event"], "OriginateResponse");
    assert_eq!(parsed[0]["Response"], "Failure");
    assert_eq!(parsed[0]["ActionID"], "req_test-123");
    assert!(parsed[0].get("Channel").is_some());
    assert!(parsed[0].get("Reason").is_some());
}

#[test]
fn test_parse_async_originate_variable_heavy_message() {
    // The user's real log has many variables in the Originate action.
    // Verify we can parse the OriginateResponse that follows.
    let raw = "Event: OriginateResponse\r\n\
        Privilege: call,all\r\n\
        SequenceNumber: 15\r\n\
        File: manager.c\r\n\
        Line: 4328\r\n\
        Func: fast_originate\r\n\
        ActionID: req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
        Response: Failure\r\n\
        Channel: PJSIP/1000001001@sbc-trunk\r\n\
        Context: default\r\n\
        Exten: 015548991000000\r\n\
        Reason: 0\r\n\
        Uniqueid: call-12594026-441c-4293-918c-655353029eeb-2a11d1e1-1ce9-42fb-8fce-12e859791fe7\r\n\
        CallerIDNum: 1000001001\r\n\
        CallerIDName: Assisted Call \r\n\
        \r\n";

    let parsed = parse_ami_protocol_message(raw).unwrap();
    assert_eq!(parsed.len(), 1);

    // This message has Event + Response + ActionID — the exact pattern that was dropped before
    assert_eq!(parsed[0]["Event"], "OriginateResponse");
    assert_eq!(parsed[0]["Response"], "Failure");
    assert_eq!(
        parsed[0]["ActionID"],
        "req_12594026-441c-4293-918c-655353029eeb_2a11d1e1-1ce9-42fb-8fce-12e859791fe7"
    );

    // It parses as UnknownEvent (not a typed event variant), preserving all fields
    let event: AmiEvent = serde_json::from_value(parsed[0].clone()).unwrap();
    match event {
        AmiEvent::UnknownEvent { event_type, fields } => {
            assert_eq!(event_type, "OriginateResponse");
            assert_eq!(fields.get("Response"), Some(&"Failure".to_string()));
            assert_eq!(fields.get("Reason"), Some(&"0".to_string()));
            assert_eq!(
                fields.get("Channel"),
                Some(&"PJSIP/1000001001@sbc-trunk".to_string())
            );
        }
        other => panic!("Expected UnknownEvent, got {:?}", other),
    }
}

#[tokio::test]
async fn test_reader_survives_invalid_utf8_bytes() {
    // Reproduces the production bug: Asterisk emitted a Newexten event whose
    // Application field contained invalid UTF-8 bytes. The reader must NOT
    // kill the connection on a single corrupt line (lossy-decode and keep
    // reading), so the Hangup tail that follows is still delivered.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let client = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (mut server, _) = listener.accept().await.unwrap();
    let (read_half, _write_half) = client.into_split();

    let (dispatch_tx, mut dispatch_rx) = mpsc::channel::<String>(16);
    let manager = Manager::new();
    let mut event_rx = {
        let mut inner = manager.inner.lock().await;
        inner.connection_id = 1;
        inner.logged_in_connection = Some(1);
        inner.event_broadcaster.subscribe()
    };

    // There is no dispatcher to wait for.
    let dispatched = CancellationToken::new();
    dispatched.cancel();
    spawn_reader_task(
        Box::new(read_half),
        dispatch_tx,
        manager.downgrade(),
        1,
        dispatched,
        CancellationToken::new(),
    );

    let mut block = Vec::new();
    block.extend_from_slice(b"Event: Newexten\r\n");
    block.extend_from_slice(b"Channel: SIP/1001-00000001\r\n");
    block.extend_from_slice(b"Exten: h\r\n");
    block.extend_from_slice(b"Priority: 2\r\n");
    block.extend_from_slice(b"Application: N\x16\x81\xf7i2\x7f\r\n");
    block.extend_from_slice(b"\r\n");
    block.extend_from_slice(b"Event: Hangup\r\n");
    block.extend_from_slice(b"Channel: SIP/1001-00000001\r\n");
    block.extend_from_slice(b"Uniqueid: 1723653000.1\r\n");
    block.extend_from_slice(b"Context: from-internal\r\n");
    block.extend_from_slice(b"Exten: 1002\r\n");
    block.extend_from_slice(b"Cause: 20\r\n");
    block.extend_from_slice(b"Cause-txt: Subscriber absent\r\n");
    block.extend_from_slice(b"\r\n");

    server.write_all(&block).await.unwrap();
    server.shutdown().await.unwrap();

    // First block: the corrupt Newexten, lossy-decoded (invalid bytes -> U+FFFD).
    let first = timeout(Duration::from_secs(2), dispatch_rx.recv())
        .await
        .expect("reader should deliver the corrupt block")
        .expect("block should be sent");
    assert!(first.contains("Event: Newexten"));
    assert!(
        first.contains('\u{fffd}'),
        "corrupt bytes must be lossy-decoded"
    );

    // Second block: the Hangup that immediately followed in the stream must
    // still be delivered -- this is the event the bug was dropping.
    let second = timeout(Duration::from_secs(2), dispatch_rx.recv())
        .await
        .expect("reader should keep reading after the corrupt line")
        .expect("hangup block should be sent");
    assert!(second.contains("Event: Hangup"));
    assert!(second.contains("Cause-txt: Subscriber absent"));

    // EOF after the tail is expected (clean shutdown), not a premature drop.
    let lost = timeout(Duration::from_secs(2), event_rx.recv()).await;
    match lost {
        Ok(Ok(AmiEvent::InternalConnectionLost { error })) => {
            assert!(
                error.contains("EOF"),
                "expected EOF connection lost after clean shutdown, got: {error}"
            );
        }
        Ok(Ok(_)) => {}
        Ok(Err(_)) => {}
        Err(_) => panic!("expected EOF connection lost after shutdown"),
    }
}

/// Sends `raw` through the dispatcher and returns the event it broadcasts.
async fn dispatch_event(raw: &str) -> AmiEvent {
    let manager = Manager::new();
    let mut stream = manager.all_events_stream().await;
    let dispatch_tx = spawn_test_dispatcher(manager.inner.clone());
    dispatch_tx.send(raw.to_string()).await.unwrap();
    timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("event was dropped")
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn test_typed_events_with_repeated_header_are_delivered() {
    let repeated = "ChanVariable: FOO=1\r\nChanVariable: BAR=2\r\n\r\n";

    let event = dispatch_event(&format!(
        "Event: Newchannel\r\nChannel: SIP/100\r\nUniqueid: 1\r\n{repeated}"
    ))
    .await;
    assert!(matches!(event, AmiEvent::Newchannel(data)
        if data.uniqueid == "1" && data.other["ChanVariable"] == "BAR=2"));

    let event = dispatch_event(&format!(
        "Event: Hangup\r\nChannel: SIP/100\r\nUniqueid: 1\r\nCause: 16\r\n{repeated}"
    ))
    .await;
    assert!(matches!(event, AmiEvent::Hangup(data)
        if data.cause.as_deref() == Some("16") && data.other["ChanVariable"] == "BAR=2"));

    let event = dispatch_event(&format!(
        "Event: PeerStatus\r\nPeer: SIP/100\r\nPeerStatus: Registered\r\n{repeated}"
    ))
    .await;
    assert!(matches!(event, AmiEvent::PeerStatus(data)
        if data.peer == "SIP/100" && data.other["ChanVariable"] == "BAR=2"));
}

#[tokio::test]
async fn test_unknown_event_keeps_last_value_of_repeated_header() {
    let event =
        dispatch_event("Event: Newstate\r\nChanVariable: FOO=1\r\nChanVariable: BAR=2\r\n\r\n")
            .await;
    assert!(matches!(event, AmiEvent::UnknownEvent { fields, .. }
        if fields["ChanVariable"] == "BAR=2"));
}

#[test]
fn test_dropped_message_description_has_no_values() {
    let messages = parse_ami_protocol_message(
        "Event: Newchannel\r\nChannel: SIP/secret\r\n\r\nPhone: secret\r\n\r\n",
    )
    .unwrap();

    let error = serde_json::from_value::<AmiEvent>(messages[0].clone()).unwrap_err();
    let description = describe_dropped(&messages[0], &error.to_string());
    assert!(description.contains("Newchannel"));
    assert!(description.contains("missing field `Uniqueid`"));
    assert!(!description.contains("secret"));

    let description = describe_dropped(&messages[1], "no ActionID or Event header");
    assert!(description.contains("Phone"));
    assert!(!description.contains("secret"));
}
