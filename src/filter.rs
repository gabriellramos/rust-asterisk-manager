use crate::ActionRequest;

/// Which events the server sends. Set it with
/// [`Manager::with_event_filter`](crate::Manager::with_event_filter) or
/// [`ResilientBuilder::event_filter`](crate::resilient::ResilientBuilder::event_filter).
///
/// It is set again in every connection, before any event arrives. The events of a
/// list, such as the ones of `QueueStatus`, always come in its response.
///
/// All of them but `none` use the `Filter` action, which needs the `system` class in
/// the `write` option of the user in `manager.conf`. Without it, the connection
/// fails, instead of receiving every event. They do not work if `manager.conf` has
/// `brokeneventsaction`, because the server does not answer then.
///
/// - Names are case-sensitive.
/// - The user in `manager.conf` may have its own `eventfilter`. The ones that
///   exclude events still apply, but the ones that include them add to yours.
/// - The server sends `FullyBooted` during a login only if there is no filter. To
///   know when the connection is ready, use
///   [`Update::Connected`](crate::Update::Connected).
///
/// ```rust
/// use asterisk_manager::EventFilter;
///
/// let calls = EventFilter::only(["Newchannel", "Hangup"]);
/// let without_noise = EventFilter::except(["VarSet", "RTCPSent", "RTCPReceived"]);
/// let only_actions = EventFilter::none();
/// let two_queues = EventFilter::queues(["sales", "support"]);
/// let customer = EventFilter::tenants(["acme"]).without(["VarSet"]);
/// ```
#[derive(Debug, Clone)]
pub struct EventFilter {
    /// Regular expressions of the server, for the whole text of an event. `None` is
    /// every event.
    include: Option<Vec<String>>,
    exclude: Vec<String>,
}

/// Ends a line. The server has no other way to write it.
const END: &str = "[[:cntrl:]]";

fn by_name(name: String) -> String {
    format!("^Event: {name}{END}")
}

/// The text itself, in a regular expression of the server.
fn literal(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        // Before other characters, a backslash has its own meaning.
        if r".[]{}()*+?^$|\".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

impl EventFilter {
    /// Only the events with these names, such as `Hangup`.
    pub fn only(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::including(names, by_name)
    }

    /// Every event but the ones with these names.
    pub fn except(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let every = Self {
            include: None,
            exclude: Vec::new(),
        };
        every.without(names)
    }

    /// No events, for a connection that only sends actions.
    pub fn none() -> Self {
        Self::only([""; 0])
    }

    /// Only the events that have this header with one of these values. The header and
    /// the values are case-sensitive, and compared whole.
    ///
    /// An event without the header does not arrive. To also receive others, use
    /// [`or`](Self::or).
    pub fn with_value(
        header: impl AsRef<str>,
        values: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let header = literal(header.as_ref());
        Self::including(values, |value| format!("(^|{END}){header}: {value}{END}"))
    }

    /// Only the events of these queues: the ones about their callers, their members, and
    /// what their agents do with each caller. It is what a panel of queues needs.
    ///
    /// The events of the channels, such as `Hangup`, do not have a queue.
    pub fn queues(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::with_value("Queue", names)
    }

    /// The events of every queue, and no others.
    pub fn every_queue() -> Self {
        Self::including([""], |_| format!("{END}Queue: "))
    }

    /// Only the events with a channel of these tenants, on any side of a call. See
    /// [`Channel::tenant_id`](crate::events::Channel::tenant_id).
    ///
    /// Some events do not have the tenant: the ones without a channel, such as the pause
    /// of a member of a queue, and also `Rename`, and `Cdr` if the
    /// configuration does not add [its tenant](crate::events::Cdr::tenant_id). To receive others, use
    /// [`or`](Self::or).
    ///
    /// This saves work, but does not separate the tenants for security: the same user
    /// can read and do everything without the filter.
    pub fn tenants(ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        // Such as `DestTenantid`, for the channel that a `DialBegin` calls, or `TenantID` in `CEL`.
        Self::including(ids, |id| {
            format!("{END}[[:alnum:]]*Tenant[Ii][Dd]: {id}{END}")
        })
    }

    /// The events that this filter or the other includes: it adds events, and never
    /// narrows them. What [`except`](Self::except) or [`without`](Self::without) names in
    /// one of them does not arrive.
    ///
    /// ```rust
    /// use asterisk_manager::EventFilter;
    ///
    /// // The queue and the calls of a customer, without the variables.
    /// let filter = EventFilter::queues(["acme-sales"])
    ///     .or(EventFilter::tenants(["acme"]))
    ///     .without(["VarSet"]);
    /// ```
    pub fn or(mut self, other: Self) -> Self {
        self.include = match (self.include, other.include) {
            (Some(include), Some(more)) => Some([include, more].concat()),
            _ => None,
        };
        self.exclude.extend(other.exclude);
        self
    }

    /// Takes away the events with these names.
    pub fn without(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        let names = Self::only(names).include;
        self.exclude.extend(names.into_iter().flatten());
        self
    }

    /// The events with a name that starts with `prefix`, such as `PJSIP/acme-100`, in one
    /// of the headers `names`, or in one that ends with one of `endings`.
    pub(crate) fn with_names(endings: &[&str], names: &[&str], prefix: &str) -> Self {
        // The technology, and the number that is dialed, come before the name.
        let before = "([[:alnum:]]*[/:])?([^[:cntrl:]/@]*@)?";
        // There is no other `@` in it.
        let after = format!("[^[:cntrl:]/@]*(/[^[:cntrl:]]*)?{END}");
        let (endings, names) = (endings.join("|"), names.join("|"));
        let header = format!("([[:alnum:]]*({endings})|{names})");
        Self::including([prefix], |prefix| {
            format!("{END}{header}: {before}{prefix}{after}")
        })
    }

    fn including(
        values: impl IntoIterator<Item = impl Into<String>>,
        expression: impl Fn(String) -> String,
    ) -> Self {
        let values = values.into_iter().map(Into::into);
        Self {
            include: Some(values.map(|value| expression(literal(&value))).collect()),
            exclude: Vec::new(),
        }
    }

    pub(crate) fn has_events(&self) -> bool {
        !self.include.as_ref().is_some_and(Vec::is_empty)
    }

    /// What to send after a login without events, before asking for them.
    ///
    /// One action for each expression, because the server limits the length of a line.
    pub(crate) fn requests(&self) -> Vec<ActionRequest> {
        let include = self.include.iter().flatten().cloned();
        let exclude = self
            .exclude
            .iter()
            .map(|expression| format!("!{expression}"));
        let filter = |expression| {
            ActionRequest::new("Filter")
                .header("Operation", "Add")
                .header("Filter", expression)
        };
        include.chain(exclude).map(filter).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filters(filter: EventFilter) -> Vec<String> {
        let lines = filter.requests().into_iter().map(|request| {
            let (message, _) = request.serialize().unwrap();
            let mut lines = message.lines();
            assert_eq!(lines.next(), Some("Action: Filter"));
            assert_eq!(lines.next(), Some("Operation: Add"));
            lines.next().unwrap().to_string()
        });
        lines.collect()
    }

    #[test]
    fn test_filter_matches_complete_names() {
        assert_eq!(
            filters(EventFilter::only(["Hangup", "a.b<'é"])),
            [
                "Filter: ^Event: Hangup[[:cntrl:]]",
                r"Filter: ^Event: a\.b<'é[[:cntrl:]]"
            ]
        );
        assert_eq!(
            filters(EventFilter::except(["VarSet"])),
            ["Filter: !^Event: VarSet[[:cntrl:]]"]
        );
        assert!(EventFilter::only(["Hangup"]).has_events());
        assert!(EventFilter::except(["Hangup"]).has_events());
        assert!(EventFilter::except([""; 0]).has_events());
        assert!(!EventFilter::none().has_events());
    }

    #[test]
    fn test_filter_compares_the_whole_value_of_a_header() {
        assert_eq!(
            filters(EventFilter::queues(["a.b", "c"])),
            [
                r"Filter: (^|[[:cntrl:]])Queue: a\.b[[:cntrl:]]",
                "Filter: (^|[[:cntrl:]])Queue: c[[:cntrl:]]"
            ]
        );
        // Some events write it as `TenantID`.
        assert_eq!(
            filters(EventFilter::tenants(["a|b"])),
            [r"Filter: [[:cntrl:]][[:alnum:]]*Tenant[Ii][Dd]: a\|b[[:cntrl:]]"]
        );
        let every_queue = filters(EventFilter::every_queue());
        assert_eq!(every_queue, ["Filter: [[:cntrl:]]Queue: "]);
        // Without a value there is nothing to receive, instead of everything.
        assert!(!EventFilter::queues([""; 0]).has_events());
        let line_break = EventFilter::queues(["a\r\nOperation: x"]).requests();
        assert!(line_break[0].serialize().is_err());
    }

    #[test]
    fn test_filters_add_up_and_what_is_taken_away_stays_so() {
        let both = EventFilter::only(["A"]).or(EventFilter::only(["B"]));
        assert_eq!(
            filters(both.without(["C"])),
            [
                "Filter: ^Event: A[[:cntrl:]]",
                "Filter: ^Event: B[[:cntrl:]]",
                "Filter: !^Event: C[[:cntrl:]]"
            ]
        );
        // To include something would leave out everything else.
        for all in [
            EventFilter::except(["C"]).or(EventFilter::only(["A"])),
            EventFilter::only(["A"]).or(EventFilter::except(["C"])),
        ] {
            assert!(all.has_events());
            assert_eq!(filters(all), ["Filter: !^Event: C[[:cntrl:]]"]);
        }
        assert!(!EventFilter::none().or(EventFilter::none()).has_events());
        assert!(!EventFilter::none().without(["A"]).has_events());
        assert!(EventFilter::none()
            .or(EventFilter::only(["A"]))
            .has_events());
    }
}
