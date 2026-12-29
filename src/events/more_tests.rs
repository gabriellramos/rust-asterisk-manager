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

#[test]
fn test_record_of_a_call_has_its_times_and_the_headers_of_the_configuration() {
    let cdr = parse!(
        Cdr,
        "Privilege: cdr,all\nTimestamp: 1700000000.5\nAccountCode: \nSource: 100\nDestination: 200\n\
         DestinationContext: internal\nCallerID: \"Ana\" <100>\nChannel: PJSIP/100-01\n\
         DestinationChannel: PJSIP/200-02\nLastApplication: Dial\nLastData: PJSIP/200,,r\n\
         StartTime: 2024-02-29 23:59:58\nAnswerTime: \nEndTime: 2024-03-01 00:00:03\n\
         Duration: 5\nBillableSeconds: 0\nDisposition: NO ANSWER\nAMAFlags: DOCUMENTATION\n\
         UniqueID: 1.1\nUserField: x\nLinkedID: 1.0\nMine: \n"
    );
    assert_eq!((cdr.source, cdr.destination), (some("100"), some("200")));
    assert_eq!(cdr.destination_context, some("internal"));
    assert_eq!(cdr.caller_id, some("\"Ana\" <100>"));
    assert_eq!(
        (cdr.channel.as_str(), cdr.uniqueid),
        ("PJSIP/100-01", some("1.1"))
    );
    assert_eq!(cdr.destination_channel, some("PJSIP/200-02"));
    let last = (cdr.last_application, cdr.last_data);
    assert_eq!(last, (some("Dial"), some("PJSIP/200,,r")));
    assert_eq!((cdr.account_code, cdr.answer), (None, None));
    let (start, end) = (cdr.start.unwrap(), cdr.end.unwrap());
    assert!(start < end);
    assert_eq!(start.to_string(), "2024-02-29 23:59:58");
    assert_eq!((start.year, start.month, start.day), (2024, 2, 29));
    let took = end
        .to_system_time(0)
        .unwrap()
        .duration_since(start.to_system_time(0).unwrap());
    assert_eq!(took.unwrap(), Duration::from_secs(5));
    assert_eq!(cdr.duration, Some(Duration::from_secs(5)));
    assert_eq!(cdr.billable, Some(Duration::ZERO));
    assert_eq!(cdr.disposition, some("NO ANSWER"));
    assert_eq!(
        (cdr.ama_flags, cdr.user_field),
        (some("DOCUMENTATION"), some("x"))
    );
    assert_eq!((cdr.linkedid, cdr.tenant_id), (some("1.0"), None));
    // The ones of `mappings`, in `cdr_manager.conf`.
    let custom = [("LinkedID", "1.0"), ("Mine", "")];
    assert_eq!(
        cdr.custom,
        custom.map(|(name, value)| (name.to_string(), value.to_string()))
    );
}

#[test]
fn test_local_time_needs_the_offset_of_the_server() {
    let time = |text: &str| {
        parse!(
            CEL,
            format!("EventName: ANSWER\nChannel: a\nEventTime: {text}\n")
        )
        .time
    };
    let sao_paulo = time("2023-11-14 19:13:20").unwrap();
    let expected = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert_eq!(sao_paulo.to_system_time(-3 * 3600), Some(expected));
    assert_eq!(
        time("1970-01-01 00:00:00").unwrap().to_system_time(3600),
        None
    );
    assert_eq!(LocalTime::parse(&sao_paulo.to_string()), Some(sao_paulo));
    // The leap second.
    assert!(time("2016-12-31 23:59:60").is_some());
    for invalid in [
        "",
        "x",
        "2024-02-30 00:00:00",
        "2023-02-29 00:00:00",
        "2024-13-01 00:00:00",
        "2024-00-01 00:00:00",
        "2024-01-00 00:00:00",
        "2024-01-01 24:00:00",
        "2024-01-01 00:60:00",
        "2024-01-01 00:00:61",
        "2024-01-01",
        "2024-01-01 00:00",
        "2024-01-01 00:00:00:00",
        "2024-01-01-01 00:00:00",
        "+2024-01-01 00:00:00",
    ] {
        assert_eq!(time(invalid), None, "{invalid}");
    }
}

#[test]
fn test_cel_has_its_names_which_are_not_the_ones_of_the_other_events() {
    let cel = parse!(
        CEL,
        "EventName: USER_DEFINED\nAccountCode: a\nCallerIDnum: 1\nCallerIDname: Ana\nCallerIDani: 2\n\
         CallerIDrdnis: 3\nCallerIDdnid: 4\nExten: 200\nContext: internal\nChannel: PJSIP/1-01\n\
         Application: Dial\nAppData: PJSIP/2\nEventTime: 2024-01-02 03:04:05\nAMAFlags: BILLING\n\
         UniqueID: 1.2\nLinkedID: 1.1\nTenantID: acme\nUserfield: b\nPeer: PJSIP/2-02\n\
         PeerAccount: c\nUserDefType: mine\nExtra: {\"extra\":\"d\"}\n"
    );
    assert_eq!(
        (cel.event_name.as_str(), cel.user_event),
        ("USER_DEFINED", some("mine"))
    );
    assert_eq!(
        (cel.caller_id_number, cel.caller_id_name),
        (some("1"), some("Ana"))
    );
    let numbers = (cel.caller_id_ani, cel.caller_id_rdnis, cel.caller_id_dnid);
    assert_eq!(numbers, (some("2"), some("3"), some("4")));
    assert_eq!(
        (cel.extension, cel.context),
        (some("200"), some("internal"))
    );
    assert_eq!(
        (cel.channel.as_str(), cel.uniqueid),
        ("PJSIP/1-01", some("1.2"))
    );
    assert_eq!((cel.linkedid, cel.tenant_id), (some("1.1"), some("acme")));
    assert_eq!(
        (cel.application, cel.application_data),
        (some("Dial"), some("PJSIP/2"))
    );
    assert_eq!((cel.account_code, cel.user_field), (some("a"), some("b")));
    assert_eq!(
        (cel.peer, cel.peer_account),
        (some("PJSIP/2-02"), some("c"))
    );
    assert_eq!(
        (cel.ama_flags, cel.extra),
        (some("BILLING"), some("{\"extra\":\"d\"}"))
    );
    assert_eq!(cel.time.unwrap().to_string(), "2024-01-02 03:04:05");
}

#[test]
fn test_conference_has_its_bridge_and_its_users() {
    let bridge = "Conference: sales\nBridgeUniqueid: b\nBridgeNumChannels: 2\n";
    let start = parse!(ConfbridgeStart, bridge);
    assert_eq!(
        (
            start.conference.as_str(),
            start.bridge.unwrap().channel_count
        ),
        ("sales", Some(2))
    );
    let text = format!("{bridge}{}Admin: Yes\nMuted: No\n", channel("", "1.1"));
    let join = parse!(ConfbridgeJoin, text);
    assert_eq!(
        (join.conference.as_str(), join.channel.uniqueid.as_str()),
        ("sales", "1.1")
    );
    assert_eq!(
        (join.admin, join.muted, join.talking),
        (Some(true), Some(false), None)
    );
    for (status, expected) in [("on", Some(true)), ("off", Some(false)), ("x", None)] {
        let text = format!(
            "{bridge}{}TalkingStatus: {status}\nAdmin: No\n",
            channel("", "1.1")
        );
        assert_eq!(parse!(ConfbridgeTalking, text).talking, expected);
    }
}

#[test]
fn test_lists_of_the_conferences_have_their_state() {
    let user = parse!(
        ConfbridgeList,
        format!(
            "Conference: sales\nAdmin: No\nMarkedUser: Yes\nWaitMarked: No\nEndMarked: Yes\n\
             EndMarkedAny: No\nWaiting: Yes\nMuted: No\nTalking: Yes\nAnsweredTime: 7\n{}",
            channel("", "1.1")
        )
    );
    assert_eq!(
        (user.conference.as_str(), user.channel.uniqueid.as_str()),
        ("sales", "1.1")
    );
    assert_eq!(
        (user.admin, user.marked, user.waiting),
        (Some(false), Some(true), Some(true))
    );
    let marked = (user.wait_marked, user.end_marked, user.end_marked_any);
    assert_eq!(marked, (Some(false), Some(true), Some(false)));
    assert_eq!((user.muted, user.talking), (Some(false), Some(true)));
    assert_eq!(user.answered_for, Some(Duration::from_secs(7)));

    let rooms = "Conference: sales\nParties: 3\nMarked: 1\nLocked: Yes\nMuted: No\n";
    let room = parse!(ConfbridgeListRooms, rooms);
    assert_eq!(
        (room.conference.as_str(), room.users, room.marked_users),
        ("sales", Some(3), Some(1))
    );
    assert_eq!((room.locked, room.muted), (Some(true), Some(false)));
}

#[test]
fn test_parked_call_has_its_place_and_its_time_limit() {
    let lot = "ParkerDialString: PJSIP/2\nParkinglot: default\nParkingSpace: 701\n";
    // The server sends the time that is left, and a negative one as a huge number.
    for (left, duration, limit) in [
        ("45", 0, Some(45)),
        ("40", 5, Some(45)),
        ("0", 45, Some(45)),
        ("18446744073709551615", 46, Some(45)),
        ("0", 0, None),
        ("18446744073709551611", 5, None),
        // From a server of 32 bits.
        ("4294967295", 46, Some(45)),
        ("4294967266", 30, None),
    ] {
        let text = format!(
            "{}{lot}ParkingTimeout: {left}\nParkingDuration: {duration}\n",
            channel("Parkee", "1.1")
        );
        let call = parse!(ParkedCall, text);
        assert_eq!(call.parkee.uniqueid, "1.1");
        assert_eq!((call.retriever, call.space), (None, Some(701)));
        assert_eq!(call.parking_lot, some("default"));
        assert_eq!(call.parker_dial_string, some("PJSIP/2"));
        assert_eq!(call.duration, Some(Duration::from_secs(duration)));
        assert_eq!(call.time_limit, limit.map(Duration::from_secs), "{left}");
    }
    let text = format!(
        "{}{}{lot}",
        channel("Parkee", "1.1"),
        channel("Retriever", "1.3")
    );
    let call = parse!(UnParkedCall, text);
    assert_eq!(call.retriever.unwrap().uniqueid, "1.3");
    assert_eq!(call.time_limit, None);

    let lot = parse!(
        Parkinglot,
        "Name: default\nStartSpace: 701\nStopSpace: 720\nTimeout: 45\n"
    );
    assert_eq!(lot.name, "default");
    assert_eq!((lot.start_space, lot.stop_space), (Some(701), Some(720)));
    assert_eq!(lot.time_limit, Some(Duration::from_secs(45)));
    let lot = parse!(Parkinglot, "Name: default\nTimeout: 0\n");
    assert_eq!(lot.time_limit, None);
}

#[test]
fn test_registration_of_a_trunk_is_found_by_its_addresses() {
    let text = "ObjectType: registration\nObjectName: provider\nClientUri: sip:me@a\n\
                ServerUri: sip:a\nEndpoint: line\nContactUser: 5550100\nTransport: udp\n\
                Expiration: 3600\nStatus: Registered\nNextReg: 0\n";
    let detail = parse!(OutboundRegistrationDetail, text);
    assert_eq!(
        (detail.name.as_str(), detail.status.as_ref()),
        ("provider", some("Registered").as_ref())
    );
    assert_eq!(
        (&detail.client_uri, &detail.server_uri),
        (&some("sip:me@a"), &some("sip:a"))
    );
    assert_eq!(
        (&detail.endpoint, &detail.contact_user),
        (&some("line"), &some("5550100"))
    );
    assert_eq!(detail.transport, some("udp"));
    assert_eq!(detail.expiration, Some(Duration::from_secs(3600)));
    for (headers, expected) in [
        ("Username: sip:me@a\nDomain: sip:a\n", true),
        ("Username: sip:me@a\nDomain: sip:b\n", false),
        ("Username: sip:you@a\nDomain: sip:a\n", false),
    ] {
        let headers = format!("ChannelType: PJSIP\n{headers}Status: Rejected\nCause: \n");
        let registry = parse!(Registry, headers);
        assert_eq!(
            (registry.status.as_deref(), &registry.cause),
            (Some("Rejected"), &None)
        );
        assert_eq!(detail.is_of(&registry), expected, "{headers}");
    }
    // The one of IAX2 has another meaning.
    let iax = "ChannelType: IAX2\nUsername: sip:me@a\nDomain: sip:a\nStatus: Registered\n";
    assert!(!detail.is_of(&parse!(Registry, iax)));
    // It is not known without the state of the registration.
    let detail = parse!(OutboundRegistrationDetail, "ObjectName: provider\n");
    assert_eq!(detail.status, None);
}

#[test]
fn test_user_event_has_the_fields_of_who_sent_it() {
    let pairs = |event: &UserEvent| {
        let fields = event.fields.iter();
        fields
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
    };
    let of_call = format!(
        "Privilege: user,all\n{}UserEvent: Ticket\nNumber: 7\n Note: a: b\nEmpty: \nnumber: 8\n",
        channel("", "1.1")
    );
    let event = parse!(UserEvent, of_call);
    assert_eq!(
        pairs(&event),
        ["Number=7", "Note=a: b", "Empty=", "number=8"]
    );
    assert_eq!(
        (event.field("NUMBER"), event.field("Other")),
        (Some("8"), None)
    );

    // The server sends back the `ActionID` of the action too.
    let event = parse!(UserEvent, "UserEvent: Ticket\nActionID: x\nNumber: 7\n");
    assert_eq!(pairs(&event), ["Number=7"]);

    // A field is not the channel of the event.
    let of_action = format!("UserEvent: Ticket\n{}", channel("", "1.1"));
    assert_eq!(parse!(UserEvent, of_action).channel, None);
    let both = format!("{}UserEvent: Ticket\nUniqueid: 2.2\n", channel("", "1.1"));
    let event = parse!(UserEvent, both);
    assert_eq!(event.channel.unwrap().uniqueid, "1.1");
}

#[test]
fn test_codes_have_names_and_keep_their_numbers() {
    for number in 0..200 {
        assert_eq!(HangupCause::from_number(number).number(), number);
        assert_eq!(ChannelState::from_number(number).number(), number);
        assert_eq!(OriginateReason::from_number(number).number(), number);
    }
    for (number, cause) in [
        (0, HangupCause::NotDefined),
        (16, HangupCause::NormalClearing),
        (17, HangupCause::UserBusy),
        (19, HangupCause::NoAnswer),
        (20, HangupCause::SubscriberAbsent),
        (34, HangupCause::NormalCircuitCongestion),
        (127, HangupCause::Interworking),
        (4, HangupCause::Other(4)),
    ] {
        assert_eq!(HangupCause::from_number(number), cause);
    }
    // The ones of `causes.h`.
    let named = (0..200).filter(|number| {
        let cause = HangupCause::from_number(*number);
        !matches!(cause, HangupCause::Other(_))
    });
    let causes = [
        0, 1, 2, 3, 5, 6, 7, 8, 14, 16, 17, 18, 19, 20, 21, 22, 23, 26, 27, 28, 29, 30, 31, 34, 38,
        41, 42, 43, 44, 50, 52, 54, 57, 58, 65, 66, 69, 81, 88, 95, 96, 97, 98, 99, 100, 101, 102,
        103, 111, 127,
    ];
    assert_eq!(named.collect::<Vec<u32>>(), causes);
    assert_eq!(ChannelState::from_number(5), ChannelState::Ringing);
    assert_eq!(ChannelState::from_number(6), ChannelState::Up);
    assert_eq!(ChannelState::from_number(10), ChannelState::Other(10));
    let reasons = [0, 1, 3, 4, 5, 8, 2].map(OriginateReason::from_number);
    let expected = [
        OriginateReason::Failed,
        OriginateReason::HungUp,
        OriginateReason::NoAnswer,
        OriginateReason::Answered,
        OriginateReason::Busy,
        OriginateReason::Congestion,
        OriginateReason::Other(2),
    ];
    assert_eq!(reasons, expected);
}

#[test]
fn test_status_of_an_extension_is_several_flags() {
    let status = |status: &str| {
        let event = parse!(ExtensionStatus, format!("Exten: 100\nStatus: {status}\n"));
        let flags = [
            ("idle", event.is_idle()),
            ("in use", event.is_in_use()),
            ("busy", event.is_busy()),
            ("unavailable", event.is_unavailable()),
            ("ringing", event.is_ringing()),
            ("on hold", event.is_on_hold()),
            ("removed", event.is_removed()),
        ];
        let set = flags.into_iter().filter(|(_, is_set)| *is_set);
        set.map(|(name, _)| name).collect::<Vec<_>>().join("+")
    };
    for (number, expected) in [
        ("0", "idle"),
        ("1", "in use"),
        ("2", "busy"),
        ("4", "unavailable"),
        ("8", "ringing"),
        ("9", "in use+ringing"),
        ("17", "in use+on hold"),
        ("-1", "removed"),
        ("-2", "removed"),
        ("", ""),
    ] {
        assert_eq!(status(number), expected, "{number}");
    }
}
