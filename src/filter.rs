use crate::ActionRequest;

/// Which events the server sends. Set it with
/// [`Manager::with_event_filter`](crate::Manager::with_event_filter) or
/// [`ResilientBuilder::event_filter`](crate::resilient::ResilientBuilder::event_filter).
///
/// It is set again in every connection, before any event arrives. The events of a
/// list, such as the ones of `QueueStatus`, always come in its response.
///
/// `only` and `except` use the `Filter` action, which needs the `system` class in
/// the `write` option of the user in `manager.conf`. Without it, the connection
/// fails, instead of receiving every event. They do not work if `manager.conf` has
/// `brokeneventsaction`, because the server does not answer then.
///
/// - Names are case-sensitive.
/// - The user in `manager.conf` may have its own `eventfilter`. The ones that
///   exclude events still apply, but the ones that include them add to `only`.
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
/// ```
#[derive(Debug, Clone)]
pub struct EventFilter {
    names: Vec<String>,
    exclude: bool,
}

impl EventFilter {
    /// Only the events with these names, such as `Hangup`.
    pub fn only(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            names: names.into_iter().map(Into::into).collect(),
            exclude: false,
        }
    }

    /// Every event but the ones with these names.
    pub fn except(names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            exclude: true,
            ..Self::only(names)
        }
    }

    /// No events, for a connection that only sends actions.
    pub fn none() -> Self {
        Self::only([""; 0])
    }

    pub(crate) fn has_events(&self) -> bool {
        self.exclude || !self.names.is_empty()
    }

    /// What to send after a login without events, before asking for them.
    pub(crate) fn requests(&self) -> Vec<ActionRequest> {
        let not = if self.exclude { "!" } else { "" };
        let filter = |name: &String| {
            let escape = |c: char| match c {
                // Before other characters, a backslash has its own meaning.
                '.' | '[' | ']' | '{' | '}' | '(' | ')' | '*' | '+' | '?' | '^' | '$' | '|'
                | '\\' => {
                    vec!['\\', c]
                }
                _ => vec![c],
            };
            let name: String = name.chars().flat_map(escape).collect();
            // The class matches the end of the line.
            ActionRequest::new("Filter")
                .header("Operation", "Add")
                .header("Filter", format!("{not}^Event: {name}[[:cntrl:]]"))
        };
        self.names.iter().map(filter).collect()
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
        // One action for each, because the server limits the length of a line.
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
}
