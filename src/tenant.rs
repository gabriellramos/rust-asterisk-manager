use crate::actions::{escape, is_digit, SpyMode, RECORDING_ID, TENANT_VARIABLE};
use crate::events::Channel;
use crate::{ActionRequest, AmiMessage, EventFilter};

/// One of the customers of a server that several share, each as if it had its own PBX.
///
/// It is optional: an application that does not use it needs nothing here.
///
/// It tells whose an event is, and refuses an action on something of another customer.
/// It keeps an application from mixing them by mistake, but it is **not a security
/// limit**: the user of AMI can still read and do everything.
///
/// # What the server needs
///
/// - Names that start with a prefix, for the endpoints, the queues and the contexts of the
///   dialplan, such as `acme-100`, `acme-sales` and `acme-internal`. The registrations and
///   the pauses only have names. See [`prefix`](Self::prefix).
/// - A context for each customer. Only the dialplan stops one from calling another.
/// - `tenantid = acme` in each PJSIP endpoint, and `Set(CHANNEL(tenantid)=acme)` in the
///   dialplan for the calls of a line that they share. Needs Asterisk 20.10, 21.5 or 22.
///
/// ```rust,no_run
/// # async fn example(
/// #     manager: asterisk_manager::Manager,
/// #     message: asterisk_manager::AmiMessage,
/// # ) -> Result<(), asterisk_manager::SendError> {
/// use asterisk_manager::{actions::QueuePause, Tenant};
///
/// let acme = Tenant::new("acme");
/// if acme.owns(&message) == Some(true) {
///     println!("{} is of acme", message.name());
/// }
/// // Refused before it is sent if it is of another customer
/// let pause = QueuePause::pause("PJSIP/acme-100").queue("acme-sales");
/// manager.send(acme.restrict(pause)).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tenant {
    id: String,
    prefix: String,
}

/// How the headers of the events with the name of a channel or a context end, such as
/// `DestChannel`.
const ENDINGS: [&str; 2] = ["Channel", "Context"];

/// The other headers of the events with a name.
const NAMES: [&str; 12] = [
    "Queue",
    "Interface",
    "EndpointName",
    "Endpoint",
    "ObjectName",
    "AOR",
    "Aor",
    "Peer",
    "Device",
    "AccountID",
    "Conference",
    "Parkinglot",
];

/// The ones of `NAMES` that are never of a line that the customers share.
const NOT_SHARED: [&str; 3] = ["Queue", "Interface", "Conference"];

/// Parts of the names of the variables that the server uses by itself, to go to a context,
/// to run something, to call back who transferred, or to let the caller do it. For example, `TRANSFER_CONTEXT`.
const SERVER_VARIABLES: [&str; 7] = [
    "CONTEXT", "SEND_SUB", "EXEC", "GOTO_ON", "FEATURES", "PARKING", "TRANSFER",
];

/// What a header of an action can have.
#[derive(Clone, Copy)]
enum Allowed {
    /// The name of a queue, of a context or of a conference of the customer.
    Name,
    /// The same, for a parking lot, which can be one argument of an application.
    Lot,
    /// The name of a channel or of a phone of the customer.
    Channel,
    /// The whole name of a channel of the customer. The server dials what comes before the
    /// last hyphen.
    WholeChannel,
    /// The same, for a member of a queue.
    Member,
    /// An extension to transfer to. The server can call it as a `Local` channel.
    Extension,
    /// The digits of an extension.
    Digits,
    /// About a member of a queue.
    MemberText,
    /// `NAME=value`, for a channel.
    Variables,
    /// The name of a variable to read, and not a function, which can reach anything.
    Variable,
    /// The name of a variable to change.
    NewVariable,
    /// One argument of an application.
    Argument,
    /// The options that [`MixMonitor`](crate::actions::MixMonitor) has.
    RecordingOptions,
    /// Does not say on what the action acts.
    Anything,
}
use Allowed::*;

/// An action, the headers that it needs, and the other ones that it can have.
type Rule = (
    &'static str,
    &'static [(&'static str, Allowed)],
    &'static [(&'static str, Allowed)],
);

/// The actions that [`Tenant::restrict`] accepts. Everything that is not here is refused,
/// also what a later version of the server adds.
#[rustfmt::skip]
const RULES: [Rule; 36] = [
    ("QueueStatus", &[("Queue", Name)], &[("Member", Anything)]),
    ("QueueSummary", &[("Queue", Name)], &[]),
    ("QueueAdd", &[("Queue", Name), ("Interface", Member)], &[
        ("StateInterface", Member), ("MemberName", MemberText), ("Penalty", Anything),
        ("Paused", Anything), ("Reason", MemberText), ("Wrapuptime", Anything),
    ]),
    ("QueueRemove", &[("Queue", Name), ("Interface", Member)], &[]),
    ("QueuePause", &[("Interface", Member), ("Paused", Anything)], &[
        ("Queue", Name), ("Reason", MemberText),
    ]),
    ("QueuePenalty", &[("Interface", Member), ("Penalty", Anything)], &[("Queue", Name)]),
    ("QueueMemberRingInUse", &[("Interface", Member), ("RingInUse", Anything)], &[
        ("Queue", Name),
    ]),
    ("QueueReset", &[("Queue", Name)], &[]),
    // The caller has to be in the queue.
    ("QueueWithdrawCaller", &[("Queue", Name), ("Caller", Anything)], &[
        ("WithdrawInfo", Anything),
    ]),
    ("QueueChangePriorityCaller", &[("Queue", Name), ("Caller", Anything)], &[
        ("Priority", Anything), ("Immediate", Anything),
    ]),
    // What it needs is also in `check_destination`.
    ("Originate", &[("Channel", Channel)], &[
        ("Context", Name), ("Exten", Anything), ("Priority", Anything),
        ("Application", Anything), ("Data", Anything), ("Variable", Variables),
        ("CallerID", Anything), ("Account", Anything), ("Timeout", Anything),
        ("Codecs", Anything), ("EarlyMedia", Anything), ("Async", Anything),
        ("ChannelId", Anything), ("OtherChannelId", Anything),
    ]),
    ("Hangup", &[("Channel", Channel)], &[("Cause", Anything)]),
    ("Redirect", &[("Channel", Channel), ("Context", Name)], &[
        ("Exten", Anything), ("Priority", Anything), ("ExtraChannel", Channel),
        ("ExtraContext", Name), ("ExtraExten", Anything), ("ExtraPriority", Anything),
    ]),
    // Without a context, the server would choose one.
    ("BlindTransfer", &[("Channel", Channel), ("Context", Name)], &[("Exten", Extension)]),
    ("Atxfer", &[("Channel", Channel), ("Context", Name)], &[("Exten", Digits)]),
    ("CancelAtxfer", &[("Channel", Channel)], &[]),
    ("MuteAudio", &[("Channel", Channel)], &[("Direction", Anything), ("State", Anything)]),
    ("PlayDTMF", &[("Channel", Channel)], &[
        ("Digit", Anything), ("Duration", Anything), ("Receive", Anything),
    ]),
    ("Getvar", &[("Channel", Channel), ("Variable", Variable)], &[]),
    ("Setvar", &[("Channel", Channel), ("Variable", NewVariable)], &[("Value", Anything)]),
    ("MixMonitor", &[("Channel", Channel), ("File", Argument)], &[
        ("Options", RecordingOptions),
    ]),
    ("StopMixMonitor", &[("Channel", Channel)], &[("MixMonitorID", Anything)]),
    ("ExtensionState", &[("Context", Name)], &[("Exten", Anything)]),
    ("ShowDialPlan", &[("Context", Name)], &[("Extension", Anything)]),
    ("ConfbridgeList", &[("Conference", Name)], &[]),
    // The channel has to be in the conference.
    ("ConfbridgeMute", &[("Conference", Name), ("Channel", Anything)], &[]),
    ("ConfbridgeUnmute", &[("Conference", Name), ("Channel", Anything)], &[]),
    ("ConfbridgeKick", &[("Conference", Name), ("Channel", Anything)], &[]),
    ("ConfbridgeLock", &[("Conference", Name)], &[]),
    ("ConfbridgeUnlock", &[("Conference", Name)], &[]),
    ("ConfbridgeStartRecord", &[("Conference", Name)], &[("RecordFile", Argument)]),
    ("ConfbridgeStopRecord", &[("Conference", Name)], &[]),
    ("ParkedCalls", &[("ParkingLot", Lot)], &[]),
    ("PJSIPRegister", &[("Registration", Name)], &[]),
    ("PJSIPUnregister", &[("Registration", Name)], &[]),
    // Without a parking lot, the server would choose one.
    ("Park", &[("Channel", Channel), ("Parkinglot", Lot)], &[
        ("Timeout", Anything), ("ParkingSpace", Digits), ("TimeoutChannel", WholeChannel),
    ]),
];

impl Tenant {
    /// `id` is the `tenantid` of the server. The names start with it and a hyphen, such as
    /// `acme-100`, unless you choose another [`prefix`](Self::prefix).
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        let prefix = format!("{id}-");
        Self { id, prefix }
    }

    /// What the names of its endpoints, queues and contexts start with. It is
    /// case-sensitive.
    ///
    /// The prefix of one customer cannot be the start of the one of another. For example,
    /// `acme-2-100` also starts with `acme-`. Check them with [`overlaps`](Self::overlaps).
    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// The `tenantid`.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether something of one could be taken for something of the other. Do not use two
    /// customers for which this is true.
    pub fn overlaps(&self, other: &Self) -> bool {
        // The server finds a queue in any case.
        let [prefix, other_prefix] = [self, other].map(|tenant| tenant.prefix.to_lowercase());
        self.id == other.id
            || prefix.starts_with(&other_prefix)
            || other_prefix.starts_with(&prefix)
    }

    /// Whether an event is of this customer, by the tenant of its channels or by the names
    /// that it has. An event between two customers is of both.
    ///
    /// `Some(false)` if it is of another one. `None` if it does not say: it has no names, such
    /// as `FullyBooted`, or only the one of a phone or a channel that could be of a line that
    /// the customers share. The registration of a phone of another customer is also `None`.
    ///
    /// To keep only its part of a list:
    ///
    /// ```rust,no_run
    /// # async fn example(
    /// #     manager: asterisk_manager::Manager,
    /// #     acme: asterisk_manager::Tenant,
    /// # ) -> Result<(), asterisk_manager::SendError> {
    /// use asterisk_manager::actions::CoreShowChannels;
    ///
    /// let mut channels = manager.list(CoreShowChannels::new()).await?;
    /// channels.retain(|message| acme.owns(message) == Some(true));
    /// # Ok(())
    /// # }
    /// ```
    pub fn owns(&self, message: &AmiMessage) -> Option<bool> {
        let mut of_others = false;
        for (header, value) in message.headers() {
            let is_tenant = ends_with_ignore_case(header, "Tenantid");
            let is_lot = header == "Name" && message.name() == "Parkinglot";
            let is_name = is_lot || NAMES.contains(&header);
            let is_channel = ENDINGS.iter().any(|name| header.ends_with(name));
            if value.is_empty() || !(is_tenant || is_name || is_channel) {
                continue;
            }
            if (is_tenant && value == self.id) || (!is_tenant && self.owns_name(value)) {
                return Some(true);
            }
            of_others |= is_tenant || NOT_SHARED.contains(&header);
        }
        of_others.then_some(false)
    }

    /// Whether a channel is of this customer, by its tenant or by its name. The channel of a
    /// line that the customers share is not, unless it has the tenant.
    pub fn owns_channel(&self, channel: &Channel) -> bool {
        self.owns_named(channel.tenant_id.as_ref(), &channel.name)
    }

    pub(crate) fn owns_named(&self, tenant_id: Option<&String>, name: &str) -> bool {
        tenant_id == Some(&self.id) || self.owns_name(name)
    }

    /// The events of this customer, also its registrations and the pauses of its agents. An
    /// event without a name or a tenant does not arrive.
    pub fn filter(&self) -> EventFilter {
        let tenant = EventFilter::tenants([self.id.as_str()]);
        if self.prefix.is_empty() {
            return tenant;
        }
        tenant.or(EventFilter::with_names(&ENDINGS, &NAMES, &self.prefix))
    }

    /// The same action, which is refused with
    /// [`SendError::NotSent`](crate::SendError::NotSent) when it is sent, unless it is only
    /// about this customer. The headers that you add later count too.
    ///
    /// It decides by the names, so give a channel by its name and not by its unique ID. It
    /// refuses what has a name of another one, what acts on everything, such as
    /// [`QueueReset::every_queue`](crate::actions::QueueReset::every_queue), and what
    /// it does not know:
    ///
    /// - It accepts the actions on queues, members, channels, conferences, parking lots and
    ///   registrations of [`actions`](crate::actions), and the ones that read a context, with
    ///   the headers that those types have.
    /// - The channels and the members have to be `PJSIP` or `Local`, with less than 80 bytes.
    /// - The name of a member and the reason of a pause cannot have a comma, `|` or `;`,
    ///   which the server uses to keep the members of a queue.
    /// - A transfer needs its context, and `Park` its parking lot.
    /// - An `Originate` has to go to a context, or be
    ///   [`to_spy`](crate::actions::Originate::to_spy). Another application could call
    ///   anyone.
    /// - A variable cannot be a function, such as `QUEUE_MEMBER(...)`, except for
    ///   [`Originate::tenant`](crate::actions::Originate::tenant). The name of one to change
    ///   can only have letters, digits and `_`, and cannot be of one that the server uses by
    ///   itself, such as `TRANSFER_CONTEXT` or `MONITOR_EXEC`. Any name with `CONTEXT`,
    ///   `SEND_SUB`, `EXEC`, `GOTO_ON`, `FEATURES`, `PARKING` or `TRANSFER` is refused.
    ///
    /// It does not look at the names of the files of the recordings, nor at what the
    /// dialplan does with a variable or an extension. A `Getvar` reads a global variable if
    /// the channel does not have it.
    pub fn restrict(&self, action: impl Into<ActionRequest>) -> ActionRequest {
        let mut request = action.into();
        request.restrict_to(self.clone());
        request
    }

    /// The reason does not have the values, which can be secret.
    pub(crate) fn check(&self, request: &ActionRequest) -> Result<(), String> {
        let refused = self.refusal(request).err();
        refused.map_or(Ok(()), |reason| {
            Err(format!("not of the tenant '{}': {reason}", self.id))
        })
    }

    fn refusal(&self, request: &ActionRequest) -> Result<(), String> {
        let name = request.name();
        let rule = RULES.iter().find(|(action, ..)| *action == name);
        let (_, needed, others) = rule.ok_or_else(|| format!("cannot check '{name}'"))?;
        for (header, value) in request.headers() {
            if header.eq_ignore_ascii_case("ActionID") {
                continue;
            }
            let mut allowed = needed.iter().chain(*others);
            let known = allowed.find(|(name, _)| header.eq_ignore_ascii_case(name));
            let (_, allowed) = known.ok_or_else(|| format!("cannot check '{header}'"))?;
            if !self.allows(*allowed, value) {
                return Err(format!("header '{header}'"));
            }
        }
        for (name, _) in *needed {
            if request.values(name).next().is_none() {
                return Err(format!("no header '{name}'"));
            }
        }
        if name == "Originate" {
            self.check_destination(request)?;
        }
        Ok(())
    }

    fn allows(&self, allowed: Allowed, value: &str) -> bool {
        match allowed {
            Name => self.has_prefix(value),
            Lot => self.has_prefix(value) && !value.contains(','),
            Channel => self.has_channel(value),
            WholeChannel => self.has_whole_channel(value),
            Member => self.has_channel(value) && is_member_text(value),
            Extension => value.len() < 80 && !value.contains(['@', '/']),
            Digits => value.chars().all(is_digit),
            MemberText => is_member_text(value),
            Variables => {
                let (name, value) = value.split_once('=').unwrap_or((value, ""));
                let is_tenant = name == escape(TENANT_VARIABLE) && value == escape(&self.id);
                is_tenant || (self.allows(NewVariable, name) && is_one_argument(value))
            }
            Variable => !value.contains('('),
            NewVariable => {
                // The server takes some other characters out of the name.
                let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let name = value.to_ascii_uppercase();
                name.chars().all(is_plain)
                    && !SERVER_VARIABLES.iter().any(|part| name.contains(part))
            }
            Argument => is_one_argument(value),
            RecordingOptions => {
                let options = value.strip_prefix(RECORDING_ID).unwrap_or(value);
                options.chars().all(|option| "ab".contains(option))
            }
            Anything => true,
        }
    }

    /// The other side of a call is a context, which is checked, or a channel to spy on.
    fn check_destination(&self, request: &ActionRequest) -> Result<(), String> {
        let spies_ours = |data: &str| {
            let (spied, options) = data.split_once(',').unwrap_or((data, ""));
            // The ones of `to_spy`, which are for the exact channel.
            let modes = [SpyMode::Listen, SpyMode::Whisper, SpyMode::Barge];
            self.has_channel(spied) && modes.iter().any(|mode| mode.options() == options)
        };
        let is_known = if request.values("Application").next().is_none() {
            request.values("Context").next().is_some()
        } else {
            request.values("Application").all(|name| name == "ChanSpy")
                && request.values("Data").next().is_some()
                && request.values("Data").all(spies_ours)
        };
        if is_known {
            Ok(())
        } else {
            Err("the call can go to anyone".to_string())
        }
    }

    fn has_prefix(&self, name: &str) -> bool {
        !self.prefix.is_empty() && name.starts_with(&self.prefix)
    }

    /// Whether an action on this channel or phone is only about this customer:
    /// `PJSIP/acme-100`, `PJSIP/acme-100-00000001`, `PJSIP/5551234@acme-line`,
    /// `Local/100@acme-internal/n`.
    fn has_channel(&self, name: &str) -> bool {
        // The server cuts a longer one, and a `Local` could lose its context.
        if name.len() >= 80 {
            return false;
        }
        let (name, needs_context) = match name.split_once('/') {
            // After another `/` there would be an address to call.
            Some(("PJSIP", rest)) if !rest.contains('/') => (rest, false),
            // And here, options. Without a context, it is the default one.
            Some(("Local", rest)) => (rest.split('/').next().unwrap_or(rest), true),
            _ => return false,
        };
        (!needs_context || name.contains('@')) && self.has_place(name)
    }

    /// Such as `PJSIP/acme-100-00000001` or `Local/100@acme-internal-00000001;1`. What is
    /// before the last hyphen has to be of the customer too, and only one device.
    fn has_whole_channel(&self, name: &str) -> bool {
        let Some((device, id)) = name.rsplit_once('-') else {
            return false;
        };
        let id = id.trim_end_matches([';', '1', '2']);
        let is_id = id.chars().all(|c| c.is_ascii_hexdigit());
        // The server dials it from the dialplan, where others have a meaning.
        let is_plain = |c: char| c.is_alphanumeric() || "-_./@+*#".contains(c);
        let is_one = device.chars().all(is_plain) && device.matches('/').count() == 1;
        is_id && is_one && self.has_channel(device)
    }

    /// Whether a name is of this customer, such as the one of a queue, `acme-sales`, of a
    /// channel, `PJSIP/acme-100-00000001`, or of the halves of a `Local`,
    /// `Local/100@acme-internal-00000001;1`.
    ///
    /// To keep only its part of a [`State`](crate::live::State), use it with the names of the
    /// queues and of the phones, and [`owns_channel`](Self::owns_channel) with the channels.
    // `EventFilter::with_names` does the same in the server.
    pub fn owns_name(&self, name: &str) -> bool {
        let name = match name.split_once(['/', ':']) {
            Some((kind, rest)) if kind.chars().all(|c| c.is_ascii_alphanumeric()) => rest,
            _ => name,
        };
        let name = name.split('/').next().unwrap_or(name);
        self.has_place(name)
    }

    /// What comes after an `@` is the endpoint or the context.
    fn has_place(&self, name: &str) -> bool {
        match name.split_once('@') {
            Some((_, place)) => !place.contains('@') && self.has_prefix(place),
            None => self.has_prefix(name),
        }
    }
}

/// The server keeps the members of a queue in one text, with these as separators.
fn is_member_text(value: &str) -> bool {
    !value.contains([',', '|', ';'])
}

/// Whether there is no comma without a backslash, which would start another argument.
fn is_one_argument(value: &str) -> bool {
    let mut is_escaped = false;
    value.chars().all(|c| {
        let is_separator = c == ',' && !is_escaped;
        is_escaped = c == '\\' && !is_escaped;
        !is_separator
    })
}

fn ends_with_ignore_case(text: &str, end: &str) -> bool {
    let start = text.len().checked_sub(end.len());
    let found = start.and_then(|start| text.get(start..));
    found.is_some_and(|found| found.eq_ignore_ascii_case(end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::*;
    use crate::events::Event;
    use std::time::Duration;

    fn message(headers: &str) -> AmiMessage {
        AmiMessage::parse(&format!(
            "Event: X\r\n{}\r\n\r\n",
            headers.replace('|', "\r\n")
        ))
    }

    const EVENTS: &[(&str, Option<bool>)] = &[
        ("Tenantid: acme|Channel: PJSIP/line-1", Some(true)),
        ("DestTenantid: acme|Tenantid: beta", Some(true)),
        ("TenantID: acme", Some(true)),
        ("Tenantid: acme-2", Some(false)),
        ("Tenantid: beta|Channel: PJSIP/beta-1-01", Some(false)),
        ("Channel: Local/9@acme-internal-0001;1", Some(true)),
        ("DestChannel: PJSIP/acme-1-01", Some(true)),
        // A line that they share does not say whose the call is.
        ("Channel: PJSIP/line-01|Context: incoming", None),
        ("Queue: acme-sales|Interface: PJSIP/beta-1", Some(true)),
        ("Queue: sales|Interface: PJSIP/beta-1", Some(false)),
        ("Queue: my-acme-sales", Some(false)),
        ("EndpointName: acme-1|AOR: acme-1", Some(true)),
        ("Device: Queue:acme-sales_avail", Some(true)),
        ("Device: Queue:acme-sales_pause_Local/9@beta-a", Some(true)),
        ("Device: Queue:beta-sales_pause_PJSIP/acme-1", None),
        ("ObjectName: acme-1|Aor: acme-1", Some(true)),
        ("ObjectName: acme-1;@19f8|Endpoint: acme-1", Some(true)),
        ("Interface: PJSIP/acme-1/sip:1@10.0.0.1", Some(true)),
        ("Interface: Local/acme-1@beta-internal/n", Some(false)),
        ("Peer: PJSIP/acme-1", Some(true)),
        (
            "AccountID: acme-1|RemoteAddress: IPV4/UDP/10.0.0.1/5060",
            Some(true),
        ),
        // It could be of a line that they share.
        ("Peer: PJSIP/beta-1", None),
        ("EndpointName: line|AOR: line", None),
        ("Conference: acme-a|Channel: PJSIP/line-1", Some(true)),
        ("Conference: beta-a|Channel: PJSIP/line-1", Some(false)),
        ("ParkeeChannel: PJSIP/line-1|Parkinglot: acme-a", Some(true)),
        (
            "ParkeeChannel: PJSIP/acme-1-01|Parkinglot: default",
            Some(true),
        ),
        ("ParkeeChannel: PJSIP/line-1|Parkinglot: default", None),
        ("Name: acme-a|StartSpace: 701", None),
        // The records.
        (
            "Channel: PJSIP/line-1|DestinationChannel: PJSIP/acme-1-01",
            Some(true),
        ),
        ("Channel: PJSIP/line-1|TenantID: acme", Some(true)),
        ("CallerIDName: acme-1|Uniqueid: acme-1", None),
        ("Tenantid: |Status: Fully Booted", None),
    ];

    #[test]
    fn test_event_is_of_the_tenant_of_its_channels_or_of_its_names() {
        let acme = Tenant::new("acme");
        for (headers, expected) in EVENTS {
            assert_eq!(acme.owns(&message(headers)), *expected, "{headers}");
        }
    }

    #[test]
    fn test_names_that_start_the_same_overlap() {
        let acme = Tenant::new("acme");
        assert!(acme.overlaps(&Tenant::new("acme-2")));
        assert!(Tenant::new("acme-2").overlaps(&acme));
        // The server finds a queue in any case.
        assert!(acme.overlaps(&Tenant::new("Acme")));
        assert!(!acme.overlaps(&Tenant::new("acme2")));
        let second = Tenant::new("acme-2").prefix("a2_");
        assert!(!acme.overlaps(&second));
        assert_eq!(second.owns(&message("Queue: a2_sales")), Some(true));
        assert_eq!(second.id(), "acme-2");
        assert!(acme.overlaps(&Tenant::new("beta").prefix("")));
        // Without a prefix, only the tenant tells.
        let no_prefix = Tenant::new("acme").prefix("");
        assert_eq!(no_prefix.owns(&message("Queue: acme-1")), Some(false));
        assert_eq!(no_prefix.owns(&message("Tenantid: acme")), Some(true));
    }

    #[test]
    fn test_action_is_refused_unless_it_is_only_of_the_tenant() {
        let acme = Tenant::new("acme");
        let is_sent = |action: ActionRequest| acme.restrict(action).serialize().is_ok();
        let (ours, theirs) = ("PJSIP/acme-1", "PJSIP/beta-1");
        for action in [
            QueueStatus::new().queue("acme-a").into(),
            QueuePause::pause(ours).into(),
            QueuePause::pause(ours).queue("acme-a").into(),
            QueueReset::queue("acme-a").into(),
            Hangup::new("PJSIP/acme-1-0001").into(),
            Originate::to_extension(ours, "acme-internal", "9").into(),
            Originate::to_extension("PJSIP/9@acme-line", "acme-internal", "9").into(),
            Originate::to_extension("Local/9@acme-internal/n", "acme-internal", "9").into(),
            Originate::to_spy(ours, "PJSIP/acme-2-01", SpyMode::Whisper).into(),
            ActionRequest::new("Hangup").header("channel", "PJSIP/acme-1-0001"),
            Hangup::new("Local/9@acme-internal-0001;1").into(),
            BlindTransfer::new("PJSIP/acme-1-01", "9")
                .context("acme-internal")
                .into(),
            Atxfer::new("PJSIP/acme-1-01", "9")
                .context("acme-internal")
                .into(),
            CancelAtxfer::new("PJSIP/acme-1-01").into(),
            MuteAudio::mute("PJSIP/acme-1-01", MutedAudio::Both).into(),
            PlayDTMF::new("PJSIP/acme-1-01", '1').received().into(),
            Originate::to_extension(ours, "acme-internal", "9")
                .variable("NAME", "Ana (VIP), 2")
                .tenant("acme")
                .wait_for_answer()
                .into(),
            QueueAdd::new("acme-a", ours)
                .penalty(1)
                .member_name("Ana")
                .into(),
            Setvar::of_channel("PJSIP/acme-1-01", "NAME", "f(x), y").into(),
            Getvar::of_channel("PJSIP/acme-1-01", "CONTEXT").into(),
            QueueStatus::new().queue("acme-a").member("Ana").into(),
            MixMonitor::new("PJSIP/acme-1-01", "a, (b.wav")
                .append()
                .into(),
            Park::new("PJSIP/acme-1-01")
                .parking_lot("acme-a")
                .return_to("Local/9@acme-internal-0000000a;2")
                .into(),
        ] {
            let text = format!("{action:?}");
            assert!(is_sent(action), "{text}");
        }
        let mut accepted = Vec::new();
        let return_to = |channel: &str| {
            ActionRequest::new("Park")
                .header("Channel", "PJSIP/acme-1-01")
                .header("Parkinglot", "acme-a")
                .header("TimeoutChannel", channel)
        };
        for action in [
            QueueStatus::new().into(),
            QueueStatus::new().queue("beta-a").into(),
            QueuePause::pause(theirs).queue("acme-a").into(),
            QueuePause::pause(ours).queue("beta-a").into(),
            QueueReset::every_queue().into(),
            // It could be of anyone.
            Hangup::new("1700000000.1").into(),
            Hangup::new("/PJSIP/acme-.*/").into(),
            Hangup::new("/acme-.*/").into(),
            Originate::to_extension(theirs, "acme-internal", "9").into(),
            Originate::to_extension(ours, "beta-internal", "9").into(),
            Originate::to_extension("PJSIP/acme-1@beta-line", "acme-internal", "9").into(),
            Originate::to_extension("Local/acme-1@beta-internal", "acme-internal", "9").into(),
            Originate::to_extension("PJSIP/a@beta-1@acme-1", "acme-internal", "9").into(),
            Originate::to_application(ours, "Dial", "PJSIP/beta-1").into(),
            Originate::to_spy(ours, "PJSIP/beta-1-01", SpyMode::Listen).into(),
            Originate::to_spy(ours, "1700000000.1", SpyMode::Listen).into(),
            // Without the options, it is every channel that starts like this.
            Originate::to_application(ours, "ChanSpy", "PJSIP/acme-1").into(),
            ActionRequest::new("Originate").header("Channel", ours),
            Originate::to_application(ours, "System", "PJSIP/acme-1,uqE").into(),
            Originate::to_extension("Local/9@acme-a@beta-a", "acme-internal", "9").into(),
            Redirect::new("PJSIP/acme-1-01", "acme-internal", "9")
                .extra_channel("PJSIP/beta-1-01")
                .into(),
            Redirect::new("PJSIP/acme-1-01", "acme-internal", "9")
                .extra_channel_to("PJSIP/acme-2-01", "beta-internal", "9", "1")
                .into(),
            // The server runs these, or reads something else than the name says.
            ActionRequest::from(MixMonitor::new("PJSIP/acme-1-01", "a.wav"))
                .header("Command", "touch /tmp/x"),
            ActionRequest::new("MixMonitor")
                .header("Channel", "PJSIP/acme-1-01")
                .header("File", "a.wav,,touch /tmp/x"),
            ActionRequest::new("MixMonitor")
                .header("Channel", "PJSIP/acme-1-01")
                .header("File", "a.wav")
                .header("Options", "b,touch /tmp/x"),
            Setvar::of_channel("PJSIP/acme-1-01", "QUEUE_MEMBER(beta-a,paused,x)", "1").into(),
            Getvar::of_channel("PJSIP/acme-1-01", "SHARED(X,PJSIP/beta-1-01)").into(),
            Originate::to_extension(ours, "acme-internal", "9")
                .variable("QUEUE_MEMBER(beta-a,paused,x)", "1")
                .into(),
            Originate::to_extension(ours, "acme-internal", "9")
                .tenant("beta")
                .into(),
            ActionRequest::from(Originate::to_extension(ours, "acme-internal", "9"))
                .header("Variable", "A=1,DB(a/b)=1"),
            // The server takes these characters out of the name.
            ActionRequest::from(Originate::to_extension(ours, "acme-internal", "9"))
                .header("Variable", r"TRANSFER_CON\TEXT=beta-a"),
            ActionRequest::from(Originate::to_extension(ours, "acme-internal", "9"))
                .header("Variable", "TRANSFER_CON\"\"TEXT=beta-a"),
            ActionRequest::from(Originate::to_extension(ours, "acme-internal", "9"))
                .header("Variable", r"A,TRANSFER_CON\TEXT=beta-a"),
            Originate::to_application(ours, "ChanSpy", "PJSIP/acme-1,uqEx").into(),
            ActionRequest::from(Originate::to_extension(ours, "acme-internal", "9"))
                .header("PreDialGoSub", "beta-internal,s,1"),
            ActionRequest::new("QueueStatus").header("Queue ", "acme-a"),
            Originate::to_extension("PJSIP/acme-1/beta-1", "acme-internal", "9").into(),
            Originate::to_extension("PJSIP/acme-1/sip:x@y", "acme-internal", "9").into(),
            Originate::to_extension("Local/acme-1", "acme-internal", "9").into(),
            Originate::to_extension("DAHDI/acme-1", "acme-internal", "9").into(),
            QueueAdd::new("acme-a", ours).state_interface(theirs).into(),
            // The server keeps the members in one text, and would read another one there.
            QueueAdd::new("acme-a", ours)
                .member_name("x,PJSIP/beta-1")
                .into(),
            QueueAdd::new("acme-a", ours)
                .reason("x|PJSIP/beta-1")
                .into(),
            QueueAdd::new("acme-a", "PJSIP/acme-1|x").into(),
            QueuePause::pause(ours).reason("x;PJSIP/beta-1").into(),
            // It would cut the context.
            QueueAdd::new("acme-a", format!("Local/{}@acme-b", "1".repeat(70))).into(),
            Originate::to_extension(format!("Local/{}@acme-b", "1".repeat(250)), "acme-b", "9")
                .into(),
            // The server uses these by itself.
            Originate::to_extension(ours, "acme-internal", "9")
                .variable("__TRANSFER_CONTEXT", "beta-internal")
                .into(),
            Setvar::of_channel("PJSIP/acme-1-01", "FORWARD_CONTEXT", "beta-a").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "MONITOR_EXEC", "touch /tmp/x").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "GOTO_ON_BLINDXFR", "beta-a^1^1").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "REDIRECTING_SEND_SUB", "beta-a,1,1").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "PARKINGLOT", "beta-lot").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "DYNAMIC_FEATURES", "x").into(),
            BlindTransfer::new("PJSIP/acme-1-01", "9").into(),
            BlindTransfer::new("PJSIP/acme-1-01", "9")
                .context("beta-a")
                .into(),
            BlindTransfer::new("PJSIP/beta-1-01", "9")
                .context("acme-a")
                .into(),
            // The server can call it as a `Local`, which has options and a context.
            ActionRequest::new("BlindTransfer")
                .header("Channel", "PJSIP/acme-1-01")
                .header("Context", "acme-a")
                .header("Exten", "9@beta-a/n"),
            BlindTransfer::new("PJSIP/acme-1-01", "9".repeat(80))
                .context("acme-a")
                .into(),
            ActionRequest::new("Atxfer")
                .header("Channel", "PJSIP/acme-1-01")
                .header("Context", "acme-a")
                .header("Exten", "9@beta-a"),
            Atxfer::new("PJSIP/acme-1-01", "9").into(),
            Atxfer::new("PJSIP/acme-1-01", "9").context("beta-a").into(),
            CancelAtxfer::new("PJSIP/beta-1-01").into(),
            MuteAudio::mute("PJSIP/beta-1-01", MutedAudio::Both).into(),
            PlayDTMF::new("PJSIP/beta-1-01", '1').into(),
            PJSIPShowEndpoints::new().into(),
            CoreShowChannels::new().into(),
            ConfbridgeListRooms::new().into(),
            ConfbridgeKick::everyone("beta-a").into(),
            ActionRequest::new("ConfbridgeStartRecord")
                .header("Conference", "acme-a")
                .header("RecordFile", "a.wav,,touch /tmp/x"),
            Parkinglots::new().into(),
            PJSIPShowRegistrationsOutbound::new().into(),
            PJSIPUnregister::every_registration().into(),
            PJSIPUnregister::new("beta-a").into(),
            ParkedCalls::new().into(),
            ParkedCalls::new().parking_lot("beta-a").into(),
            Park::new("PJSIP/acme-1-01").into(),
            Park::new("PJSIP/acme-1-01").parking_lot("beta-a").into(),
            Park::new("PJSIP/beta-1-01").parking_lot("acme-a").into(),
            Park::new("PJSIP/acme-1-01")
                .parking_lot("acme-a")
                .return_to("PJSIP/beta-1-01")
                .into(),
            ActionRequest::new("Park")
                .header("Channel", "PJSIP/acme-1-01")
                .header("Parkinglot", "acme-a,c(beta-a^1^1)"),
            // The server dials these, without what comes after the last hyphen.
            return_to("Local/1@acme-a/n&PJSIP/beta-1-0"),
            return_to("Local/1@acme-a/n-0"),
            return_to("Local/100@acme-internal"),
            return_to("PJSIP/acme-100"),
            return_to("PJSIP/acme-1&PJSIP-0"),
            return_to("PJSIP/acme-1,30,U(x)-1"),
            return_to("PJSIP/acme-1-x"),
            // And it runs the functions of the dialplan that they have.
            return_to("PJSIP/acme-1${SHELL(touch x)}-0"),
            return_to("PJSIP/acme-1${X}-0"),
            ActionRequest::new("Park")
                .header("Channel", "PJSIP/acme-1-01")
                .header("Parkinglot", "acme-a")
                .header("AnnounceChannel", "PJSIP/acme-1-02"),
            // A parked call goes back to these.
            Setvar::of_channel("PJSIP/acme-1-01", "BLINDTRANSFER", "PJSIP/beta-1-0").into(),
            Setvar::of_channel("PJSIP/acme-1-01", "attendedtransfer", "PJSIP/beta-1-0").into(),
            Originate::to_extension(ours, "acme-internal", "9")
                .variable("_BLINDTRANSFER", "PJSIP/beta-1-0")
                .into(),
            Reload::dialplan().into(),
            Reload::every_module().into(),
            ActionRequest::new("Hangup")
                .header("Channel", "PJSIP/acme-1-01")
                .header(" channel", "PJSIP/beta-1-01"),
        ] {
            let text = format!("{action:?}");
            if is_sent(action) {
                accepted.push(text);
            }
        }
        assert!(accepted.is_empty(), "{accepted:#?}");
    }

    #[test]
    fn test_headers_added_after_the_restriction_are_checked() {
        let acme = Tenant::new("acme");
        let hangup = acme.restrict(Hangup::new("PJSIP/acme-1-01"));
        assert!(hangup.clone().header("Cause", "16").serialize().is_ok());
        let error = hangup.header("Channel", "PJSIP/beta-1-01").serialize();
        // The value could be a secret.
        let error = error.unwrap_err().to_string();
        assert!(
            error.contains("Channel") && !error.contains("beta"),
            "{error}"
        );

        // Another restriction does not take the place of the first one.
        let beta = Tenant::new("beta");
        for queue in ["acme-a", "beta-a"] {
            let status = || QueueStatus::new().queue(queue);
            assert!(beta.restrict(acme.restrict(status())).serialize().is_err());
            assert!(acme.restrict(beta.restrict(status())).serialize().is_err());
        }
    }

    /// When an action gets another option, add it here and to `RULES`.
    #[test]
    fn test_every_option_of_the_actions_is_accepted() {
        // Its ID has what the server needs escaped.
        let acme = Tenant::new("acme, (br)").prefix("acme-");
        let (channel, phone, second) = ("PJSIP/acme-1-01", "PJSIP/acme-1", Duration::from_secs(1));
        let call = |call: Originate| {
            call.caller_id("Ana <1>")
                .account("a")
                .variable("A", "1")
                .tenant("acme, (br)")
                .ring_timeout(second)
                .codecs("ulaw,alaw")
                .channel_id("a.1")
                .other_channel_id("a.2")
        };
        let to_extension = Originate::to_extension(phone, "acme-internal", "9");
        let actions: Vec<ActionRequest> = vec![
            call(to_extension).priority("1").early_media().into(),
            call(Originate::to_spy(phone, channel, SpyMode::Listen)).into(),
            call(Originate::to_spy(phone, channel, SpyMode::Whisper)).into(),
            call(Originate::to_spy(phone, channel, SpyMode::Barge)).into(),
            Hangup::new(channel).cause(16).into(),
            Redirect::new(channel, "acme-a", "9")
                .priority("1")
                .extra_channel(channel)
                .into(),
            Redirect::new(channel, "acme-a", "9")
                .extra_channel_to(channel, "acme-b", "8", "1")
                .into(),
            QueueAdd::new("acme-a", phone)
                .penalty(1)
                .paused()
                .reason("lunch")
                .member_name("Ana")
                .state_interface(phone)
                .wrapup_time(second)
                .into(),
            QueueRemove::new("acme-a", phone).into(),
            QueuePause::pause(phone)
                .queue("acme-a")
                .reason("lunch")
                .into(),
            QueueStatus::new().queue("acme-a").member("Ana").into(),
            QueueSummary::new().queue("acme-a").into(),
            QueuePenalty::new(phone, 1).queue("acme-a").into(),
            QueueMemberRingInUse::new(phone, true)
                .queue("acme-a")
                .into(),
            QueueReset::queue("acme-a").into(),
            QueueWithdrawCaller::new("acme-a", "SIP/line-1")
                .info("x")
                .into(),
            QueueChangePriorityCaller::new("acme-a", "SIP/line-1", 1)
                .immediately()
                .into(),
            BlindTransfer::new(channel, "9").context("acme-a").into(),
            Atxfer::new(channel, "9").context("acme-a").into(),
            CancelAtxfer::new(channel).into(),
            MuteAudio::unmute(channel, MutedAudio::Heard).into(),
            PlayDTMF::new(channel, '1')
                .duration(second)
                .received()
                .into(),
            Getvar::of_channel(channel, "A").into(),
            Setvar::of_channel(channel, "A", "1").into(),
            MixMonitor::new(channel, "a.wav")
                .append()
                .only_bridged()
                .into(),
            StopMixMonitor::new(channel).recording("0x1").into(),
            ExtensionState::new("acme-a", "9").into(),
            ShowDialPlan::new().context("acme-a").extension("9").into(),
            ConfbridgeList::new("acme-a").into(),
            ConfbridgeMute::new("acme-a", "SIP/line-1").into(),
            ConfbridgeUnmute::everyone("acme-a").into(),
            ConfbridgeKick::non_admins("acme-a").into(),
            ConfbridgeLock::new("acme-a").into(),
            ConfbridgeUnlock::new("acme-a").into(),
            ConfbridgeStartRecord::new("acme-a").file("a, b.wav").into(),
            ConfbridgeStopRecord::new("acme-a").into(),
            ParkedCalls::new().parking_lot("acme-a").into(),
            PJSIPRegister::new("acme-a").into(),
            PJSIPUnregister::new("acme-a").into(),
            Park::new(channel)
                .parking_lot("acme-a")
                .space(701)
                .time_limit(second)
                .return_to(channel)
                .into(),
        ];
        for (action, ..) in RULES {
            assert!(
                actions.iter().any(|request| request.name() == action),
                "{action}"
            );
        }
        for action in actions {
            let result = acme.restrict(action.clone()).serialize();
            assert!(result.is_ok(), "{action:?}: {result:?}");
        }
    }

    /// The server uses the filter, and the application uses `owns`.
    #[test]
    fn test_filter_receives_what_the_tenant_owns() {
        let acme = Tenant::new("acme");
        let requests = acme.filter().requests();
        let expressions = requests.iter().map(|request| {
            let filter = request.headers().find(|(name, _)| *name == "Filter");
            regex::Regex::new(filter.unwrap().1).unwrap()
        });
        let expressions: Vec<_> = expressions.collect();
        for (headers, _) in EVENTS {
            let text = format!("Event: X\r\n{}\r\n\r\n", headers.replace('|', "\r\n"));
            let is_received = expressions
                .iter()
                .any(|expression| expression.is_match(&text));
            let is_owned = acme.owns(&message(headers)) == Some(true);
            assert_eq!(is_received, is_owned, "{headers}");
        }
    }

    #[test]
    fn test_channel_is_of_its_tenant_or_of_its_name() {
        let acme = Tenant::new("acme");
        for (headers, expected) in [
            ("Channel: PJSIP/acme-1-01", true),
            ("Channel: PJSIP/line-01|Tenantid: acme", true),
            ("Channel: PJSIP/line-01", false),
            ("Channel: PJSIP/beta-1-01|Tenantid: beta", false),
        ] {
            let text = format!("Event: Newchannel\r\n{headers}\r\nUniqueid: 1\r\n\r\n");
            let event = AmiMessage::parse(&text.replace('|', "\r\n"));
            let Event::Newchannel(event) = Event::from(&event) else {
                panic!("no type");
            };
            assert_eq!(acme.owns_channel(&event.channel), expected, "{headers}");
        }
        assert!(acme.owns_name("acme-sales") && !acme.owns_name("beta-sales"));
        // Only here, the name is the one of a parking lot, which may be shared.
        for (name, expected) in [("acme-a", Some(true)), ("beta-a", None)] {
            let lot = AmiMessage::parse(&format!("Event: Parkinglot\r\nName: {name}\r\n\r\n"));
            assert_eq!(acme.owns(&lot), expected, "{name}");
        }
    }
}
