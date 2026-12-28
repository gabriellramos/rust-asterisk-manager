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

/// The headers of the events with the name of a channel, which can be of a line that the
/// customers share. Others end with them, such as `DestChannel`.
const CHANNELS: [&str; 2] = ["Channel", "Context"];

/// The headers of the events with a name that is always of one customer.
const NAMES: [&str; 6] = [
    "Queue",
    "Interface",
    "EndpointName",
    "AOR",
    "Peer",
    "Device",
];

/// The headers of the actions with a name of a customer.
const TARGETS: [&str; 7] = [
    "Queue",
    "Interface",
    "Member",
    "Channel",
    "ExtraChannel",
    "Context",
    "ExtraContext",
];

/// The actions that [`Tenant::restrict`] accepts, and the header that each one needs to not
/// act on everything.
const ACTIONS: [(&str, &str); 19] = [
    ("QueueStatus", "Queue"),
    ("QueueSummary", "Queue"),
    ("QueueAdd", "Queue"),
    ("QueueRemove", "Queue"),
    ("QueuePause", "Interface"),
    ("QueuePenalty", "Interface"),
    ("QueueMemberRingInUse", "Interface"),
    ("QueueReset", "Queue"),
    ("QueueWithdrawCaller", "Queue"),
    ("QueueChangePriorityCaller", "Queue"),
    ("Originate", "Channel"),
    ("Hangup", "Channel"),
    ("Redirect", "Context"),
    ("Getvar", "Channel"),
    ("Setvar", "Channel"),
    ("MixMonitor", "Channel"),
    ("StopMixMonitor", "Channel"),
    ("ExtensionState", "Context"),
    ("ShowDialPlan", "Context"),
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
        self.id == other.id
            || self.prefix.starts_with(&other.prefix)
            || other.prefix.starts_with(&self.prefix)
    }

    /// Whether an event is of this customer, by the tenant of its channels or by the names
    /// that it has. An event between two customers is of both.
    ///
    /// `None` if it does not say: it has no names, such as `FullyBooted`, or only the ones
    /// of channels without a tenant, such as the ones of a line that the customers share.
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
            let is_name = NAMES.contains(&header);
            let is_channel = CHANNELS.iter().any(|name| header.ends_with(name));
            if value.is_empty() || !(is_tenant || is_name || is_channel) {
                continue;
            }
            if (is_tenant && value == self.id) || (!is_tenant && self.has_name(value)) {
                return Some(true);
            }
            of_others |= !is_channel;
        }
        of_others.then_some(false)
    }

    /// The events of this customer, also its registrations and the pauses of its agents. An
    /// event without a name or a tenant does not arrive.
    pub fn filter(&self) -> EventFilter {
        let tenant = EventFilter::tenants([self.id.as_str()]);
        if self.prefix.is_empty() {
            return tenant;
        }
        tenant.or(EventFilter::with_names(&CHANNELS, &NAMES, &self.prefix))
    }

    /// The same action, which is refused with
    /// [`SendError::NotSent`](crate::SendError::NotSent) when it is sent, unless it is only
    /// about this customer.
    ///
    /// It decides by the names, so give a channel by its name and not by its unique ID. It
    /// refuses what has a name of another one, what acts on everything, such as
    /// [`QueueReset::of_every_queue`](crate::actions::QueueReset::of_every_queue), and what
    /// it does not know:
    ///
    /// - It accepts the actions on queues, members and channels of [`actions`](crate::actions),
    ///   and the ones that read a context.
    /// - An `Originate` has to go to a context, or be
    ///   [`to_spy`](crate::actions::Originate::to_spy). Another application could call
    ///   anyone.
    /// - It does not look at the values of variables, nor at the names of files.
    ///
    /// Use it last: it does not see the headers that you add after it.
    pub fn restrict(&self, action: impl Into<ActionRequest>) -> ActionRequest {
        let mut request = action.into();
        if let Err(reason) = self.check(&request) {
            request.refuse(format!("not of the tenant '{}': {reason}", self.id));
        }
        request
    }

    fn check(&self, request: &ActionRequest) -> Result<(), String> {
        let name = request.name();
        let known = ACTIONS.iter().find(|(action, _)| *action == name);
        let (_, needed) = known.ok_or_else(|| format!("cannot check the action '{name}'"))?;
        for (header, value) in request.headers() {
            if TARGETS.iter().any(|target| is(header, target)) && !self.has_name(value) {
                return Err(format!("header '{header}' is '{value}'"));
            }
        }
        let find = |name| request.headers().find(|(header, _)| is(header, name));
        if find(needed).is_none() {
            return Err(format!("no header '{needed}'"));
        }
        if name == "Originate" {
            self.check_destination(request)?;
        }
        Ok(())
    }

    /// The other side of a call is a context, which is checked, or a channel to spy on.
    fn check_destination(&self, request: &ActionRequest) -> Result<(), String> {
        let values = |name: &'static str| {
            let found = request.headers().filter(move |(h, _)| is(h, name));
            found.map(|(_, value)| value)
        };
        let spies_ours = |data: &str| {
            let (spied, options) = data.split_once(',').unwrap_or((data, ""));
            // The ones of `to_spy`, which are for the exact channel.
            self.has_name(spied) && ["uqE", "uqEw", "uqEB"].contains(&options)
        };
        let is_known = if values("Application").next().is_none() {
            values("Context").next().is_some()
        } else {
            values("Application").all(|name| name == "ChanSpy")
                && values("Data").next().is_some()
                && values("Data").all(spies_ours)
        };
        if is_known {
            Ok(())
        } else {
            Err("the call can go to anyone".to_string())
        }
    }

    /// Whether a name is of this customer: `acme-sales`, `PJSIP/acme-100`,
    /// `PJSIP/acme-100-00000001`, `PJSIP/5551234@acme-line`, `Local/100@acme-internal/n`.
    fn has_name(&self, name: &str) -> bool {
        let name = match name.split_once('/') {
            Some((technology, rest)) => {
                if technology.is_empty() || !technology.chars().all(|c| c.is_ascii_alphanumeric()) {
                    return false;
                }
                rest.split('/').next().unwrap_or(rest)
            }
            None => name,
        };
        // In a name with an `@`, what comes after it is the endpoint or the context.
        let name = match name.split_once('@') {
            Some((_, rest)) if rest.contains('@') => return false,
            Some((_, rest)) => rest,
            None => name,
        };
        !self.prefix.is_empty() && name.starts_with(&self.prefix)
    }
}

/// The names of the headers are not case-sensitive in the server.
fn is(header: &str, name: &str) -> bool {
    header.trim().eq_ignore_ascii_case(name)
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

    fn message(headers: &str) -> AmiMessage {
        AmiMessage::parse(&format!(
            "Event: X\r\n{}\r\n\r\n",
            headers.replace('|', "\r\n")
        ))
    }

    #[test]
    fn test_event_is_of_the_tenant_of_its_channels_or_of_its_names() {
        let acme = Tenant::new("acme");
        for (headers, expected) in [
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
            ("Peer: PJSIP/acme-1", Some(true)),
            ("Peer: PJSIP/beta-1", Some(false)),
            ("CallerIDName: acme-1|Uniqueid: acme-1", None),
            ("Tenantid: |Status: Fully Booted", None),
        ] {
            assert_eq!(acme.owns(&message(headers)), expected, "{headers}");
        }
    }

    #[test]
    fn test_names_that_start_the_same_overlap() {
        let acme = Tenant::new("acme");
        assert!(acme.overlaps(&Tenant::new("acme-2")));
        assert!(Tenant::new("acme-2").overlaps(&acme));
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
            QueueReset::of_queue("acme-a").into(),
            Hangup::new("PJSIP/acme-1-0001").into(),
            Originate::to_extension(ours, "acme-internal", "9").into(),
            Originate::to_extension("PJSIP/9@acme-line", "acme-internal", "9").into(),
            Originate::to_extension("Local/9@acme-internal/n", "acme-internal", "9").into(),
            Originate::to_spy(ours, "PJSIP/acme-2-01", SpyMode::Whisper).into(),
            ActionRequest::new("Hangup").header("channel", "PJSIP/acme-1-0001"),
        ] {
            let text = format!("{action:?}");
            assert!(is_sent(action), "{text}");
        }
        for action in [
            QueueStatus::new().into(),
            QueueStatus::new().queue("beta-a").into(),
            QueuePause::pause(theirs).queue("acme-a").into(),
            QueuePause::pause(ours).queue("beta-a").into(),
            QueueReset::of_every_queue().into(),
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
            QueueStatus::new().queue("acme-a").member(theirs).into(),
            CoreShowChannels::new().into(),
            DialplanReload::new().into(),
            Reload::every_module().into(),
            ActionRequest::new("Hangup")
                .header("Channel", "PJSIP/acme-1-01")
                .header(" channel", "PJSIP/beta-1-01"),
        ] {
            let text = format!("{action:?}");
            assert!(!is_sent(action), "{text}");
        }
    }
}
