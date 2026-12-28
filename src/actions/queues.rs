//! Actions for a panel of queues: their state, their members and their callers.

use crate::ActionRequest;

action! {
    /// Asks for the queues, their members and the callers that wait. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`QueueParams`](crate::events::Event::QueueParams),
    /// [`QueueMember`](crate::events::Event::QueueMember) and
    /// [`QueueEntry`](crate::events::Event::QueueEntry).
    QueueStatus
}

impl QueueStatus {
    /// Every queue.
    pub fn new() -> Self {
        Self::action()
    }

    /// Only this queue.
    pub fn queue(self, queue: impl Into<String>) -> Self {
        self.with_required("Queue", queue)
    }

    /// Only this member, such as `PJSIP/100`. Still has the queues and the callers.
    pub fn member(self, interface: impl Into<String>) -> Self {
        self.with_required("Member", interface)
    }
}

impl Default for QueueStatus {
    fn default() -> Self {
        Self::new()
    }
}

action! {
    /// Asks for the totals of the queues. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`QueueSummary`](crate::events::Event::QueueSummary).
    QueueSummary
}

impl QueueSummary {
    /// Every queue.
    pub fn new() -> Self {
        Self::action()
    }

    /// Only this queue.
    pub fn queue(self, queue: impl Into<String>) -> Self {
        self.with_required("Queue", queue)
    }
}

impl Default for QueueSummary {
    fn default() -> Self {
        Self::new()
    }
}

action! {
    /// Changes the penalty of a member. Acts on every queue of the member, unless
    /// [`queue`](Self::queue) chooses one.
    QueuePenalty
}

impl QueuePenalty {
    /// `interface` is what the queue calls, such as `PJSIP/100`. The queue calls the
    /// members with a lower penalty first.
    pub fn new(interface: impl Into<String>, penalty: u32) -> Self {
        Self::action()
            .with_required("Interface", interface)
            .with("Penalty", penalty.min(i32::MAX as u32).to_string())
    }

    /// Only in this queue.
    pub fn queue(self, queue: impl Into<String>) -> Self {
        self.with_required("Queue", queue)
    }
}

action! {
    /// Chooses whether the queue calls a member during another call. Acts on every
    /// queue of the member, unless [`queue`](Self::queue) chooses one.
    QueueMemberRingInUse
}

impl QueueMemberRingInUse {
    /// `interface` is what the queue calls, such as `PJSIP/100`.
    pub fn new(interface: impl Into<String>, ring_in_use: bool) -> Self {
        Self::action()
            .with_required("Interface", interface)
            .with("RingInUse", if ring_in_use { "yes" } else { "no" })
    }

    /// Only in this queue.
    pub fn queue(self, queue: impl Into<String>) -> Self {
        self.with_required("Queue", queue)
    }
}

action! {
    /// Sets the statistics to zero: the completed and the abandoned calls, the average
    /// times, and the calls of each member. They cannot be recovered.
    ///
    /// It also ends the wrap-up time of the members, and the server forgets that they
    /// are in a call of the queue.
    QueueReset
}

impl QueueReset {
    /// The statistics of one queue. The server also accepts a queue that does not
    /// exist, and does nothing.
    pub fn of_queue(queue: impl Into<String>) -> Self {
        Self::action().with_required("Queue", queue)
    }

    /// The statistics of every queue.
    pub fn of_every_queue() -> Self {
        Self::action()
    }
}

action! {
    /// Takes a caller out of a queue. The call goes on in the dialplan, after `Queue`,
    /// with `QUEUESTATUS` as `WITHDRAW`.
    QueueWithdrawCaller
}

impl QueueWithdrawCaller {
    /// `caller` is the name of the channel, as in
    /// [`QueueEntry::channel`](crate::events::QueueEntry::channel). The server does not
    /// accept its unique ID here.
    pub fn new(queue: impl Into<String>, caller: impl Into<String>) -> Self {
        Self::action()
            .with_required("Queue", queue)
            .with_required("Caller", caller)
    }

    /// A text for the dialplan, which gets it in `QUEUE_WITHDRAW_INFO`.
    pub fn info(self, info: impl Into<String>) -> Self {
        self.with("WithdrawInfo", info)
    }
}

action! {
    /// Changes the priority of a caller that waits in a queue.
    QueueChangePriorityCaller
}

impl QueueChangePriorityCaller {
    /// `caller` is the name of the channel, as in
    /// [`QueueEntry::channel`](crate::events::QueueEntry::channel). The server does not
    /// accept its unique ID here. The ones with a higher priority are answered first.
    ///
    /// The caller keeps its place, unless you also use
    /// [`immediately`](Self::immediately). The priority counts for who enters later.
    pub fn new(queue: impl Into<String>, caller: impl Into<String>, priority: i32) -> Self {
        Self::action()
            .with_required("Queue", queue)
            .with_required("Caller", caller)
            .with("Priority", priority.to_string())
    }

    /// Also moves the caller to its new place now.
    pub fn immediately(self) -> Self {
        self.with("Immediate", "yes")
    }
}

into_request!(
    QueueStatus,
    QueueSummary,
    QueuePenalty,
    QueueMemberRingInUse,
    QueueReset,
    QueueWithdrawCaller,
    QueueChangePriorityCaller
);
