//! Tests of the types in the other files of this module.

use super::tests::{channel, event};
use super::*;

/// Gets what is inside of the variant that the text should give.
macro_rules! parse {
    ($name:ident, $headers:expr) => {
        match event(&format!("Event: {}\n{}\n", stringify!($name), $headers)) {
            Event::$name(event) => event,
            other => panic!("{other:?}"),
        }
    };
}

fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

#[test]
fn test_queue_status_has_the_state_of_each_queue() {
    let queue = parse!(
        QueueParams,
        "Queue: sales\nMax: 0\nStrategy: ringall\nCalls: 2\nHoldtime: 3\nTalkTime: 4\n\
         Completed: 5\nAbandoned: 6\nServiceLevel: 60\nServicelevelPerf: 83.3\n\
         ServicelevelPerf2: 50.0\nWeight: 7\nActionID: 1\n"
    );
    let seconds = |seconds| Some(Duration::from_secs(seconds));
    let expected = QueueParams {
        queue: "sales".to_string(),
        max_callers: None,
        strategy: some("ringall"),
        callers: Some(2),
        hold_time: seconds(3),
        talk_time: seconds(4),
        completed: Some(5),
        abandoned: Some(6),
        service_level: seconds(60),
        service_level_performance: queue.service_level_performance,
        service_level_performance2: queue.service_level_performance2,
        weight: Some(7),
    };
    assert_eq!(queue, expected);
    let percentages = [
        queue.service_level_performance,
        queue.service_level_performance2,
    ];
    assert_eq!(percentages.map(|p| p.unwrap().value()), [83.3, 50.0]);

    let limited = parse!(QueueParams, "Queue: sales\nMax: 10\n");
    assert_eq!(limited.max_callers, Some(10));
    for invalid in [
        "nan",
        "-nan",
        "1",
        "-1.0",
        "1.23",
        "1.",
        ".5",
        "9999999999.0",
    ] {
        let text = format!("Queue: sales\nServicelevelPerf: {invalid}\n");
        let queue = parse!(QueueParams, text);
        assert_eq!(queue.service_level_performance, None, "{invalid}");
    }
}

#[test]
fn test_summary_has_the_totals() {
    let summary = parse!(
        QueueSummary,
        "Queue: sales\nLoggedIn: 1\nAvailable: 2\nCallers: 3\nHoldTime: 4\nTalkTime: 5\n\
         LongestHoldTime: 6\n"
    );
    let seconds = |seconds| Some(Duration::from_secs(seconds));
    let counts = (summary.logged_in, summary.available, summary.callers);
    assert_eq!(counts, (Some(1), Some(2), Some(3)));
    assert_eq!(
        (summary.hold_time, summary.talk_time),
        (seconds(4), seconds(5))
    );
    assert_eq!(summary.longest_hold_time, seconds(6));
}

#[test]
fn test_member_has_other_headers_in_the_queue_status() {
    let common = "Queue: sales\nStateInterface: PJSIP/2\nMembership: static\nPenalty: 1\n\
                  CallsTaken: 2\nLastCall: 3\nLastPause: 4\nLoginTime: 5\nInCall: 0\nStatus: 6\n\
                  Paused: 1\nPausedReason: lunch\nWrapuptime: 7\n";
    let listed = parse!(
        QueueMember,
        format!("{common}Name: Ana\nLocation: PJSIP/1\n")
    );
    let changed = parse!(
        QueueMemberPause,
        format!("{common}MemberName: Ana\nInterface: PJSIP/1\n")
    );
    assert_eq!(listed.interface, "PJSIP/1");
    assert_eq!(listed.member_name.as_deref(), Some("Ana"));
    assert_eq!(listed, changed);
}

#[test]
fn test_waiting_caller_has_no_unknown_texts() {
    let entry = parse!(
        QueueEntry,
        "Queue: sales\nPosition: 2\nChannel: PJSIP/1-1\nUniqueid: 1.1\nCallerIDNum: 100\n\
         CallerIDName: unknown\nConnectedLineNum: unknown\nConnectedLineName: O'Brien \\n\n\
         Wait: 9\nPriority: 3\n"
    );
    let expected = QueueEntry {
        queue: "sales".to_string(),
        position: Some(2),
        channel: "PJSIP/1-1".to_string(),
        uniqueid: "1.1".to_string(),
        caller_id_number: some("100"),
        caller_id_name: None,
        connected_line_number: None,
        // The server does not escape these.
        connected_line_name: some(r"O'Brien \n"),
        wait: Some(Duration::from_secs(9)),
        priority: Some(3),
    };
    assert_eq!(entry, expected);
}

#[test]
fn test_variable_has_its_original_value_and_its_channel() {
    let caller = channel("", "1.1");
    let set = parse!(
        VarSet,
        format!("{caller}Variable: JSON\nValue: {{\\\"a\\\":\\\"b\\\"}}\n")
    );
    assert_eq!(set.channel.unwrap().uniqueid, "1.1");
    assert_eq!(
        (set.name.as_str(), set.value.as_str()),
        ("JSON", r#"{"a":"b"}"#)
    );

    let global = parse!(
        VarSet,
        "Channel: none\nUniqueid: none\nVariable: A\nValue: \n"
    );
    assert_eq!((global.channel, global.value.as_str()), (None, ""));
}

#[test]
fn test_channel_events_have_their_headers() {
    let caller = channel("", "1.1");
    let step = parse!(
        Newexten,
        format!("{caller}Extension: 200\nApplication: Dial\nAppData: PJSIP/2,30\n")
    );
    assert_eq!(step.channel.extension.as_deref(), Some("200"));
    assert_eq!(step.application, some("Dial"));
    assert_eq!(step.application_data, some("PJSIP/2,30"));

    let account = parse!(NewAccountCode, format!("{caller}OldAccountCode: acme\n"));
    assert_eq!(account.old_account_code, some("acme"));
    let request = parse!(HangupRequest, format!("{caller}Cause: 16\n"));
    assert_eq!(request.cause, Some(16));
    // Here the server sends its own flag, which is not a Q.850 cause.
    let soft = parse!(SoftHangupRequest, format!("{caller}Cause: 32\n"));
    assert_eq!(soft.cause, None);

    let renamed = parse!(
        Rename,
        "Channel: PJSIP/1\nNewname: PJSIP/2\nUniqueid: 1.1\n"
    );
    let names = (renamed.old_name.as_str(), renamed.new_name.as_str());
    assert_eq!(
        (names, renamed.uniqueid.as_str()),
        (("PJSIP/1", "PJSIP/2"), "1.1")
    );

    let key = parse!(
        DTMFEnd,
        format!("{caller}Digit: #\nDurationMs: 120\nDirection: Received\n")
    );
    assert_eq!((key.digit, key.direction), (some("#"), some("Received")));
    assert_eq!(key.duration, Some(Duration::from_millis(120)));
    let music = parse!(MusicOnHoldStart, format!("{caller}Class: default\n"));
    assert_eq!(music.class, some("default"));
    let talked = parse!(ChannelTalkingStop, format!("{caller}Duration: 1500\n"));
    assert_eq!(talked.duration, Some(Duration::from_millis(1500)));

    let pickup = parse!(Pickup, format!("{caller}{}", channel("Target", "2.2")));
    assert_eq!(pickup.channel.uniqueid, "1.1");
    assert_eq!(pickup.target.unwrap().uniqueid, "2.2");
}

#[test]
fn test_listed_channel_has_its_duration() {
    let caller = channel("", "1.1");
    let listed = |duration: &str| {
        parse!(
            CoreShowChannel,
            format!(
                "{caller}Application: Queue\nApplicationData: sales\nDuration: {duration}\n\
                 BridgeId: b1\n"
            )
        )
    };
    let channel = listed("01:02:03");
    assert_eq!(channel.duration, Some(Duration::from_secs(3723)));
    assert_eq!(channel.application, some("Queue"));
    assert_eq!(channel.application_data, some("sales"));
    assert_eq!(channel.bridge_uniqueid, some("b1"));
    assert_eq!(
        listed("100:00:00").duration,
        Some(Duration::from_secs(360_000))
    );
    for invalid in [
        "",
        "1",
        "1:2",
        "a:b:c",
        "-1:00:00",
        "1:2:3:4",
        "99999999999999999999:0:0",
    ] {
        assert_eq!(listed(invalid).duration, None, "{invalid}");
    }
    let huge = format!("{}:59:59", u64::MAX);
    assert_eq!(listed(&huge).duration, None);
}

#[test]
fn test_agent_and_device_events_have_their_headers() {
    let phone = channel("", "1.1");
    let login = parse!(AgentLogin, format!("{phone}Agent: 7\n"));
    assert_eq!(
        (login.agent.as_str(), login.channel.uniqueid.as_str()),
        ("7", "1.1")
    );
    let logoff = parse!(AgentLogoff, format!("{phone}Agent: 7\nLogintime: 60\n"));
    assert_eq!(logoff.login_duration, Some(Duration::from_secs(60)));

    let peer = parse!(
        PeerStatus,
        "ChannelType: PJSIP\nPeer: PJSIP/1\nPeerStatus: Unreachable\nCause: Expired\n\
         Address: 10.0.0.1\n"
    );
    assert_eq!(
        (peer.peer.as_str(), peer.channel_type),
        ("PJSIP/1", some("PJSIP"))
    );
    assert_eq!(
        (peer.status, peer.cause),
        (some("Unreachable"), some("Expired"))
    );
    assert_eq!(peer.address, some("10.0.0.1"));

    let contact = parse!(
        ContactStatus,
        "URI: sip:1@10.0.0.1\nContactStatus: Reachable\nAOR: 1\nEndpointName: one\n\
         RoundtripUsec: 1500\n"
    );
    assert_eq!(
        (contact.aor.as_str(), contact.uri),
        ("1", some("sip:1@10.0.0.1"))
    );
    assert_eq!(
        (contact.status, contact.endpoint),
        (some("Reachable"), some("one"))
    );
    assert_eq!(contact.round_trip, Some(Duration::from_micros(1500)));
    let removed = parse!(
        ContactStatus,
        "ContactStatus: Removed\nAOR: 1\nRoundtripUsec: 0\n"
    );
    assert_eq!(removed.round_trip, None);

    let device = parse!(DeviceStateChange, "Device: PJSIP/1\nState: INUSE\n");
    assert_eq!(
        (device.device.as_str(), device.state),
        ("PJSIP/1", some("INUSE"))
    );
    let extension = parse!(
        ExtensionStatus,
        "Exten: 200\nContext: default\nHint: PJSIP/1\nStatus: -1\nStatusText: Unavailable\n"
    );
    assert_eq!(
        (extension.extension.as_str(), extension.status),
        ("200", Some(-1))
    );
    assert_eq!(
        (extension.context, extension.hint),
        (some("default"), some("PJSIP/1"))
    );
    assert_eq!(extension.status_description, some("Unavailable"));
}

#[test]
fn test_dialplan_has_steps_hints_and_included_contexts() {
    let step = parse!(
        ListDialplan,
        "Context: sales\nExtension: _1XX\nExtensionLabel: ring\nPriority: 2\n\
         Application: Dial\nAppData: PJSIP/1,30\nRegistrar: pbx_config\n"
    );
    assert_eq!(
        (step.context.as_str(), step.extension),
        ("sales", some("_1XX"))
    );
    assert_eq!((step.priority, step.label), (some("2"), some("ring")));
    assert_eq!(step.application, some("Dial"));
    assert_eq!(step.application_data, some("PJSIP/1,30"));
    assert_eq!(
        (step.included_context, step.registrar),
        (None, some("pbx_config"))
    );
    let include = parse!(ListDialplan, "Context: sales\nIncludeContext: common\n");
    assert_eq!(
        (include.extension, include.included_context),
        (None, some("common"))
    );
}

#[test]
fn test_server_and_user_events_have_their_headers() {
    let ready = parse!(
        FullyBooted,
        "Status: Fully Booted\nUptime: 90\nLastReload: 30\n"
    );
    let seconds = |seconds| Some(Duration::from_secs(seconds));
    assert_eq!(
        (ready.uptime, ready.last_reload),
        (seconds(90), seconds(30))
    );
    let stopping = parse!(Shutdown, "Shutdown: Cleanly\nRestart: True\n");
    assert_eq!(
        (stopping.status, stopping.restart),
        (some("Cleanly"), Some(true))
    );

    let of_action = parse!(UserEvent, "UserEvent: Ticket\nNumber: 7\n");
    assert_eq!(
        (of_action.name.as_str(), of_action.channel),
        ("Ticket", None)
    );
    let of_call = parse!(
        UserEvent,
        format!("{}UserEvent: Ticket\n", channel("", "1.1"))
    );
    assert_eq!(of_call.channel.unwrap().uniqueid, "1.1");
}

#[test]
fn test_module_events_have_the_module_and_the_result() {
    let load = parse!(Load, "Module: app_echo.so\nStatus: Success\n");
    assert_eq!(
        (load.module.as_str(), load.status),
        ("app_echo.so", some("Success"))
    );
    assert_eq!(parse!(Unload, "Module: app_echo.so\n").status, None);
}

#[test]
fn test_lists_of_phones_have_who_is_registered() {
    let phone = parse!(
        EndpointList,
        "ObjectType: endpoint\nObjectName: 100\nAor: 100, desk\n\
         Contacts: 100/sip:100@10.0.0.1:5060,100/sip:100@10.0.0.3:5060,\n\
         Contacts: desk/sip:d@10.0.0.2:5060,\nContacts: \n\
         DeviceState: Not in use\nActiveChannels: 2\n"
    );
    assert_eq!(
        (phone.endpoint.as_str(), phone.aors),
        ("100", vec!["100".into(), "desk".into()])
    );
    // The server sends a header for each AOR.
    let contacts = [
        "100/sip:100@10.0.0.1:5060",
        "100/sip:100@10.0.0.3:5060",
        "desk/sip:d@10.0.0.2:5060",
    ];
    assert_eq!(phone.contacts, contacts);
    assert_eq!(
        (phone.device_state, phone.active_channels),
        (some("Not in use"), Some(2))
    );
    let nobody = parse!(EndpointList, "ObjectName: 100\nAor: \nContacts: \n");
    assert!(nobody.aors.is_empty() && nobody.contacts.is_empty());

    let contact = parse!(
        ContactList,
        "ObjectName: 100;@19f8\nEndpoint: 100\nUri: sip:100@10.0.0.1:5060\nUserAgent: Desk 1.0\n\
         ViaAddr: 10.0.0.1\nExpirationTime: 1700000000\nStatus: Reachable\nRoundtripUsec: 1500\n"
    );
    assert_eq!(
        (contact.uri.as_str(), contact.endpoint),
        ("sip:100@10.0.0.1:5060", some("100"))
    );
    assert_eq!(
        (contact.user_agent, contact.status),
        (some("Desk 1.0"), some("Reachable"))
    );
    assert_eq!(contact.round_trip, Some(Duration::from_micros(1500)));
    let expiration = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(
        (contact.expiration, contact.via_address),
        (Some(expiration), some("10.0.0.1"))
    );
    let unknown = parse!(ContactList, "Uri: sip:1\nUserAgent: \nRoundtripUsec: N/A\n");
    assert_eq!((unknown.user_agent, unknown.round_trip), (None, None));
}

#[test]
fn test_supervisor_and_recording_events_have_their_channels() {
    let (spyer, spyee) = (channel("Spyer", "1.1"), channel("Spyee", "2.2"));
    let start = parse!(ChanSpyStart, format!("{spyer}{spyee}"));
    assert_eq!(start.spyer.uniqueid, "1.1");
    assert_eq!(start.spyee.unwrap().uniqueid, "2.2");
    assert_eq!(parse!(ChanSpyStop, spyer).spyee, None);
    let record = parse!(MixMonitorStart, channel("", "3.3"));
    assert_eq!(record.channel.uniqueid, "3.3");
}

#[test]
fn test_new_caller_id_says_whether_it_can_be_shown() {
    let allowed = "0 (Presentation Allowed, Not Screened)";
    let caller = channel("", "1.1");
    let change = parse!(NewCallerid, format!("{caller}CID-CallingPres: {allowed}\n"));
    assert_eq!(
        (change.channel.uniqueid.as_str(), change.presentation),
        ("1.1", some(allowed))
    );
}
