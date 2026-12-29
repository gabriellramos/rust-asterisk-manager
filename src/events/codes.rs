//! Names for the codes that the server sends as numbers.

/// An enum with a name for each number, which keeps the numbers without one.
macro_rules! codes {
    ($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $code:ident = $number:literal,)* }) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum $name {
            $($(#[$about])* $code,)*
            /// A number without a name here. A later version can give it one, so to find a number
            /// compare [`number`](Self::number).
            Other(u32),
        }

        impl $name {
            /// The name of a number, or `Other` with it.
            pub fn from_number(number: u32) -> Self {
                match number {
                    $($number => Self::$code,)*
                    other => Self::Other(other),
                }
            }

            /// The number of the server.
            pub fn number(self) -> u32 {
                match self {
                    $(Self::$code => $number,)*
                    Self::Other(other) => other,
                }
            }
        }
    };
}

codes! {
    /// Why a channel ended, for the number of [`ChannelHangup::cause`](super::ChannelHangup::cause),
    /// [`HangupRequest::cause`](super::HangupRequest::cause) and
    /// [`CallChannel::cause`](crate::live::CallChannel::cause). They are the causes of Q.850, and
    /// a few of the server. For a SIP phone, the server makes them from the SIP response.
    ///
    /// ```rust
    /// use asterisk_manager::events::HangupCause;
    ///
    /// let text = match HangupCause::from_number(17) {
    ///     HangupCause::NormalClearing => "ended",
    ///     HangupCause::UserBusy => "busy",
    ///     HangupCause::NoAnswer | HangupCause::NoUserResponse => "not answered",
    ///     _ => "another reason",
    /// };
    /// assert_eq!(text, "busy");
    /// ```
    HangupCause {
        /// The server does not say why, for example when the dialplan has nothing else to do.
        NotDefined = 0,
        /// The number does not exist.
        Unallocated = 1,
        /// No route to the network that was asked for.
        NoRouteTransitNet = 2,
        /// No route to the destination.
        NoRouteDestination = 3,
        /// The prefix of the trunk is wrong.
        MisdialledTrunkPrefix = 5,
        /// The channel is not acceptable.
        ChannelUnacceptable = 6,
        /// The call was given to a channel that was already in use for it.
        CallAwardedDelivered = 7,
        /// A call with a higher priority took its place.
        PreEmpted = 8,
        /// The number was ported to another network.
        NumberPortedNotHere = 14,
        /// A normal end: somebody hung up.
        NormalClearing = 16,
        /// It is busy.
        UserBusy = 17,
        /// The device did not respond.
        NoUserResponse = 18,
        /// It rang, and nobody answered.
        NoAnswer = 19,
        /// The device is not reachable. For a PJSIP phone that is not registered, the server uses
        /// `NoRouteDestination` instead.
        SubscriberAbsent = 20,
        /// The call was refused.
        CallRejected = 21,
        /// The number changed.
        NumberChanged = 22,
        /// The call was sent to another destination.
        RedirectedToNewDestination = 23,
        /// Another device answered it.
        AnsweredElsewhere = 26,
        /// The destination does not work.
        DestinationOutOfOrder = 27,
        /// The number is not complete, or its format is wrong.
        InvalidNumberFormat = 28,
        /// The network refused a facility.
        FacilityRejected = 29,
        /// The response to a question about the status.
        ResponseToStatusEnquiry = 30,
        /// A normal end, without another reason.
        NormalUnspecified = 31,
        /// There are no free lines.
        NormalCircuitCongestion = 34,
        /// The network does not work.
        NetworkOutOfOrder = 38,
        /// A failure that should not last.
        NormalTemporaryFailure = 41,
        /// The equipment of the network has too many calls.
        SwitchCongestion = 42,
        /// Some information was discarded.
        AccessInfoDiscarded = 43,
        /// The channel that was asked for is not available.
        RequestedChannelUnavailable = 44,
        /// The facility is not in the contract.
        FacilityNotSubscribed = 50,
        /// Outgoing calls are not allowed.
        OutgoingCallBarred = 52,
        /// Incoming calls are not allowed.
        IncomingCallBarred = 54,
        /// The type of the call is not authorized.
        BearerCapabilityNotAuthorized = 57,
        /// The type of the call is not available now. The server also uses it when both sides have
        /// no codec in common.
        BearerCapabilityNotAvailable = 58,
        /// The type of the call is not implemented.
        BearerCapabilityNotImplemented = 65,
        /// The type of the channel is not implemented.
        ChannelNotImplemented = 66,
        /// The facility is not implemented.
        FacilityNotImplemented = 69,
        /// The reference of the call is not valid.
        InvalidCallReference = 81,
        /// The destination cannot take this type of call.
        IncompatibleDestination = 88,
        /// A message is not valid.
        InvalidMessageUnspecified = 95,
        /// A message has no mandatory element.
        MandatoryElementMissing = 96,
        /// The type of a message does not exist.
        MessageTypeNonexistent = 97,
        /// A message is not the one that was expected.
        WrongMessage = 98,
        /// An element of a message does not exist.
        ElementNonexistent = 99,
        /// An element of a message is not valid.
        InvalidElementContents = 100,
        /// A message is not valid in the state of the call.
        WrongCallState = 101,
        /// Something took too long, such as the response of a provider.
        RecoveryOnTimerExpire = 102,
        /// The length of a mandatory element is wrong.
        MandatoryElementLengthError = 103,
        /// An error in the protocol.
        ProtocolError = 111,
        /// Another network ended it, and did not say why.
        Interworking = 127,
    }
}

codes! {
    /// What a channel does, for the number of [`Channel::state`](super::Channel::state).
    ChannelState {
        /// It is not in use.
        Down = 0,
        /// It is not in use, but it is reserved.
        Reserved = 1,
        /// It is off the hook.
        OffHook = 2,
        /// It is dialing.
        Dialing = 3,
        /// The other end rings. Many new channels also start with it.
        Ring = 4,
        /// It rings.
        Ringing = 5,
        /// It was answered.
        Up = 6,
        /// It is busy.
        Busy = 7,
        /// It is dialing, off the hook.
        DialingOffHook = 8,
        /// A call comes in, and it does not ring yet.
        PreRing = 9,
    }
}

codes! {
    /// How an `Originate` ended, for the number of
    /// [`OriginateResponse::reason`](super::OriginateResponse::reason).
    ///
    /// **It does not tell a busy phone from one that does not exist**: with PJSIP, both are
    /// `Failed`. To know why, use the [`HangupCause`] of the [`Hangup`](super::Event::Hangup) of
    /// the channel, if there was one.
    OriginateReason {
        /// It was not answered, for a reason that the server does not say here. For example, the
        /// phone is busy, refused the call or is not registered, or the number does not exist.
        Failed = 0,
        /// The caller hung up. An `Originate` has no caller, so do not expect it.
        HungUp = 1,
        /// Nobody answered before the `Timeout` of the action, also if it did not ring.
        NoAnswer = 3,
        /// It was answered.
        Answered = 4,
        /// The channel said that it is busy. A PJSIP phone is `Failed` instead.
        Busy = 5,
        /// The channel said that there are no free lines. A PJSIP trunk is `Failed` instead.
        Congestion = 8,
    }
}
