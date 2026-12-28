//! Actions on the conferences of ConfBridge and on the parked calls.

use super::escape;
use crate::ActionRequest;
use std::time::Duration;

/// The server takes these for more than one user, instead of the name of a channel.
const EVERYONE: &str = "all";
/// Everybody but the administrators.
const PARTICIPANTS: &str = "participants";

action! {
    /// Asks for the users of a conference. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`ConfbridgeList`](crate::events::Event::ConfbridgeList). The user needs the
    /// `reporting` class in the `write` option of `manager.conf`.
    ///
    /// **If the conference has nobody, the server refuses it**, because it does not exist.
    ConfbridgeList
}

impl ConfbridgeList {
    /// The users of the conference with this name.
    pub fn new(conference: impl Into<String>) -> Self {
        Self::action().with_required("Conference", conference)
    }
}

action! {
    /// Asks for the conferences that have users. Send it with
    /// [`Manager::list`](crate::Manager::list): the answer has
    /// [`ConfbridgeListRooms`](crate::events::Event::ConfbridgeListRooms). The user needs the
    /// `reporting` class in the `write` option of `manager.conf`.
    ///
    /// **If there is none, the server refuses it.**
    ConfbridgeListRooms
}

impl ConfbridgeListRooms {
    /// Every conference.
    pub fn new() -> Self {
        Self::action()
    }
}

/// The actions on the users of a conference.
macro_rules! on_users {
    ($name:ident, $one:literal, $everyone:literal, $non_admins:literal) => {
        impl $name {
            #[doc = $one]
            pub fn new(conference: impl Into<String>, channel: impl Into<String>) -> Self {
                let channel = channel.into();
                let is_several = [EVERYONE, PARTICIPANTS]
                    .iter()
                    .any(|several| channel.eq_ignore_ascii_case(several));
                let mut action = Self::on(conference, channel);
                if is_several {
                    action
                        .0
                        .refuse("the channel is not of one user".to_string());
                }
                action
            }

            #[doc = $everyone]
            pub fn everyone(conference: impl Into<String>) -> Self {
                Self::on(conference, EVERYONE.to_string())
            }

            #[doc = $non_admins]
            pub fn non_admins(conference: impl Into<String>) -> Self {
                Self::on(conference, PARTICIPANTS.to_string())
            }

            fn on(conference: impl Into<String>, channel: String) -> Self {
                Self::action()
                    .with_required("Conference", conference)
                    .with_required("Channel", channel)
            }
        }
    };
}

action! {
    /// Mutes users of a conference. The user needs the `call` class in the `write` option of
    /// `manager.conf`.
    ConfbridgeMute
}

on_users!(
    ConfbridgeMute,
    "Mutes the user with this channel. Give the whole name, such as `PJSIP/100-00000001`: \
     **the server takes the first one that starts like it**, so `PJSIP/10` can mute \
     `PJSIP/100-00000001`. It does not take a unique ID.",
    "Mutes everybody, also the administrators.",
    "Mutes everybody but the administrators."
);

action! {
    /// Lets muted users of a conference talk again. The user needs the `call` class in the
    /// `write` option of `manager.conf`.
    ConfbridgeUnmute
}

on_users!(
    ConfbridgeUnmute,
    "Lets the user with this channel talk. Give the whole name, such as \
     `PJSIP/100-00000001`: **the server takes the first one that starts like it**. It does \
     not take a unique ID.",
    "Lets everybody talk.",
    "Lets everybody but the administrators talk. They stay as they are."
);

action! {
    /// Takes users out of a conference. The user needs the `call` class in the `write` option
    /// of `manager.conf`.
    ConfbridgeKick
}

on_users!(
    ConfbridgeKick,
    "Takes out the user with this channel, by its whole name, such as `PJSIP/100-00000001`. \
     It does not take a unique ID.",
    "Takes everybody out, which ends the conference.",
    "Takes everybody but the administrators out."
);

action! {
    /// Does not let anybody else enter a conference, apart from the administrators. The user
    /// needs the `call` class in the `write` option of `manager.conf`.
    ConfbridgeLock
}

impl ConfbridgeLock {
    /// Locks the conference with this name.
    pub fn new(conference: impl Into<String>) -> Self {
        Self::action().with_required("Conference", conference)
    }
}

action! {
    /// Lets others enter a conference again. The user needs the `call` class in the `write`
    /// option of `manager.conf`.
    ConfbridgeUnlock
}

impl ConfbridgeUnlock {
    /// Unlocks the conference with this name.
    pub fn new(conference: impl Into<String>) -> Self {
        Self::action().with_required("Conference", conference)
    }
}

action! {
    /// Records a conference. The user needs the `system` class in the `write` option of
    /// `manager.conf`, and the server the module `app_mixmonitor`.
    ConfbridgeStartRecord
}

impl ConfbridgeStartRecord {
    /// Records the conference with this name. The server refuses it if it is being recorded.
    ///
    /// The file is the one of `confbridge.conf`, or `confbridge-` and the name of the
    /// conference, in the `monitor` folder of the server.
    pub fn new(conference: impl Into<String>) -> Self {
        Self::action().with_required("Conference", conference)
    }

    /// The name of the file. Its extension chooses the format, such as `sales.wav`. It is
    /// relative to the `monitor` folder of the server, unless it starts with `/`.
    ///
    /// The server adds the time before the extension, unless `record_file_timestamp` is `no`
    /// in `confbridge.conf`. The next recordings of the same conference use this name too. Do
    /// not use a name that a user typed.
    pub fn file(self, file: impl Into<String>) -> Self {
        // After a comma there would be options, and a command to run in the server.
        self.with_required("RecordFile", escape(&file.into()))
    }
}

action! {
    /// Stops the recording of a conference. The user needs the `system` class in the `write`
    /// option of `manager.conf`.
    ConfbridgeStopRecord
}

impl ConfbridgeStopRecord {
    /// Stops the recording of the conference with this name.
    pub fn new(conference: impl Into<String>) -> Self {
        Self::action().with_required("Conference", conference)
    }
}

action! {
    /// Asks for the parked calls. Send it with [`Manager::list`](crate::Manager::list): the
    /// answer has [`ParkedCall`](crate::events::Event::ParkedCall). The user needs the `call`
    /// class in the `write` option of `manager.conf`.
    ParkedCalls
}

impl ParkedCalls {
    /// The ones of every parking lot. See
    /// [`parking_lot`](Self::parking_lot).
    pub fn new() -> Self {
        Self::action()
    }

    /// Only the ones of the parking lot with this name.
    pub fn parking_lot(self, name: impl Into<String>) -> Self {
        self.with_required("ParkingLot", name)
    }
}

action! {
    /// Asks for the parking lots. Send it with [`Manager::list`](crate::Manager::list): the
    /// answer has [`Parkinglot`](crate::events::Event::Parkinglot). The user needs the `call`
    /// class in the `write` option of `manager.conf`.
    Parkinglots
}

impl Parkinglots {
    /// Every parking lot.
    pub fn new() -> Self {
        Self::action()
    }
}

action! {
    /// Parks a channel, which waits until somebody dials its place. The user needs the `call`
    /// class in the `write` option of `manager.conf`.
    ///
    /// The place comes in the [`ParkedCall`](crate::events::Event::ParkedCall) event. Wait for
    /// it: the server can accept the action and not park the channel, for example if the
    /// parking lot is full.
    Park
}

impl Park {
    /// Parks the channel with this name or unique ID, in the parking lot of the channel or
    /// the default one. It leaves its call, and the other side goes on in the dialplan or
    /// hangs up.
    pub fn new(channel: impl Into<String>) -> Self {
        Self::action().with_required("Channel", channel)
    }

    /// The name of the parking lot.
    pub fn parking_lot(self, name: impl Into<String>) -> Self {
        // After a comma there would be options.
        self.with_one("Parkinglot", name.into(), &[','])
    }

    /// Like `with_required`, for a value that cannot have these.
    fn with_one(mut self, header: &str, value: String, separators: &[char]) -> Self {
        if value.contains(separators) {
            self.0.refuse(format!("header '{header}' has a separator"));
        }
        self.with_required(header, value)
    }

    /// The place. If it is taken, or the parking lot does not have it, the server chooses
    /// another one.
    pub fn space(self, space: u32) -> Self {
        self.with("ParkingSpace", space.to_string())
    }

    /// How long it can wait, in whole seconds and at least one. By default, it is the time of
    /// the parking lot.
    pub fn time_limit(self, limit: Duration) -> Self {
        // The server reads milliseconds, and zero is without a limit.
        let limit = limit.as_millis().clamp(1000, i32::MAX as u128);
        self.with("Timeout", limit.to_string())
    }

    /// It can wait until somebody takes it.
    pub fn without_time_limit(self) -> Self {
        self.with("Timeout", "0")
    }

    /// The channel that gets the call back if nobody takes it, by its whole name, such as
    /// `PJSIP/100-00000001`: the server dials it without what comes after the last hyphen,
    /// here `PJSIP/100`. If it is the other side of the call, it hears the place.
    pub fn return_to(self, channel: impl Into<String>) -> Self {
        // These would dial more devices, or give options to `Dial`.
        self.with_one("TimeoutChannel", channel.into(), &[',', '&'])
    }

    /// Another channel that hears the place.
    pub fn announce_to(self, channel: impl Into<String>) -> Self {
        self.with_required("AnnounceChannel", channel)
    }
}

default_is_new!(ConfbridgeListRooms, ParkedCalls, Parkinglots);

into_request!(
    ConfbridgeList,
    ConfbridgeListRooms,
    ConfbridgeMute,
    ConfbridgeUnmute,
    ConfbridgeKick,
    ConfbridgeLock,
    ConfbridgeUnlock,
    ConfbridgeStartRecord,
    ConfbridgeStopRecord,
    ParkedCalls,
    Parkinglots,
    Park
);
