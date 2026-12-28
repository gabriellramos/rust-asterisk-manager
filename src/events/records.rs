//! The records of the calls: CDR and CEL.

use super::{seconds, text, three_numbers};
use crate::AmiMessage;
use std::fmt;
use std::time::{Duration, SystemTime};

/// A date and a time in the time zone of the server, which does not say what zone it is.
///
/// To compare it with the time of another place, use
/// [`to_system_time`](Self::to_system_time). Two of them are not always in order: when the
/// summer time ends, an hour comes twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct LocalTime {
    /// The year.
    pub year: u16,
    /// From 1.
    pub month: u8,
    /// From 1.
    pub day: u8,
    /// From 0 to 23.
    pub hour: u8,
    /// From 0 to 59.
    pub minute: u8,
    /// From 0 to 59, or 60 in a leap second.
    pub second: u8,
}

impl LocalTime {
    /// Reads a time such as `2024-01-31 23:59:59`, as [`Display`](fmt::Display) writes it.
    pub fn parse(text: &str) -> Option<Self> {
        let (date, time) = text.split_once(' ')?;
        let [year, month, day] = three_numbers::<u16>(date, '-')?;
        let [hour, minute, second] = three_numbers(time, ':')?;
        let (month, day) = (u8::try_from(month).ok()?, u8::try_from(day).ok()?);
        let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            4 | 6 | 9 | 11 => 30,
            2 if is_leap => 29,
            2 => 28,
            1..=12 => 31,
            _ => return None,
        };
        let is_valid = (1..=days).contains(&day) && hour < 24 && minute < 60 && second <= 60;
        is_valid.then_some(Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        })
    }

    /// `offset` is how many seconds the server is ahead of UTC at this time: -10800 for
    /// UTC-3. It changes with the summer time. `None` for a time before 1970.
    pub fn to_system_time(&self, offset: i32) -> Option<SystemTime> {
        // The years start in March, so that the leap day is the last one.
        let (year, month) = match self.month {
            1 | 2 => (i64::from(self.year) - 1, i64::from(self.month) + 9),
            _ => (i64::from(self.year), i64::from(self.month) - 3),
        };
        let leap_days = year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400);
        let day_of_year = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        // From March of the year 0 to 1970.
        let days = year * 365 + leap_days + day_of_year - 719_468;
        let minutes = (days * 24 + i64::from(self.hour)) * 60 + i64::from(self.minute);
        let seconds = minutes * 60 + i64::from(self.second) - i64::from(offset);
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds.try_into().ok()?))
    }
}

/// Such as `2024-01-31 23:59:59`.
impl fmt::Display for LocalTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        } = self;
        write!(
            f,
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
        )
    }
}

fn local_time(message: &AmiMessage, name: &str) -> Option<LocalTime> {
    message.get(name).and_then(LocalTime::parse)
}

/// The record of a call, when it ends. See [`Event::Cdr`](super::Event::Cdr).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cdr {
    /// The account code of the channel.
    pub account_code: Option<String>,
    /// The number of the caller.
    pub source: Option<String>,
    /// The extension that was called.
    pub destination: Option<String>,
    /// The context of that extension.
    pub destination_context: Option<String>,
    /// The name and the number of the caller, such as `"Ana" <100>`.
    pub caller_id: Option<String>,
    /// The name of the channel of the caller.
    pub channel: String,
    /// The name of the channel that was called.
    pub destination_channel: Option<String>,
    /// The last application, such as `Dial`.
    pub last_application: Option<String>,
    /// The arguments of the last application.
    pub last_data: Option<String>,
    /// When it started.
    pub start: Option<LocalTime>,
    /// When it was answered. `None` if it was not.
    pub answer: Option<LocalTime>,
    /// When it ended.
    pub end: Option<LocalTime>,
    /// From the start to the end, in whole seconds.
    pub duration: Option<Duration>,
    /// From the answer to the end, in whole seconds.
    pub billable: Option<Duration>,
    /// `ANSWERED`, `NO ANSWER`, `BUSY`, `FAILED` or `CONGESTION`.
    pub disposition: Option<String>,
    /// `DOCUMENTATION`, `BILLING` or `OMIT`.
    pub ama_flags: Option<String>,
    /// The ID of the channel of the caller. Several records can have the same one.
    pub uniqueid: Option<String>,
    /// What the dialplan wrote in `CDR(userfield)`.
    pub user_field: Option<String>,
    /// The ID of the first channel of the call, as [`Call::id`](crate::live::Call::id). The
    /// server only sends it with `linkedid => LinkedID` in the `[mappings]` of
    /// `cdr_manager.conf`.
    pub linkedid: Option<String>,
    /// The tenant of the channel, for a server that several customers share. The server only
    /// sends it with `tenantid => TenantID` in the `[mappings]` of `cdr_manager.conf`.
    pub tenant_id: Option<String>,
    /// The names and the values of all the `[mappings]` of `cdr_manager.conf`, also the two
    /// above. The server cuts them after about 1,000 bytes.
    pub custom: Vec<(String, String)>,
}

/// The headers of a `Cdr` without the ones of the configuration, and the ones that the server
/// can add to every event. Do not add others, also if they get a field: applications may read
/// them in [`Cdr::custom`].
const CDR_HEADERS: [&str; 26] = [
    "Event",
    "Privilege",
    "SequenceNumber",
    "File",
    "Line",
    "Func",
    "Timestamp",
    "SystemName",
    "AccountCode",
    "Source",
    "Destination",
    "DestinationContext",
    "CallerID",
    "Channel",
    "DestinationChannel",
    "LastApplication",
    "LastData",
    "StartTime",
    "AnswerTime",
    "EndTime",
    "Duration",
    "BillableSeconds",
    "Disposition",
    "AMAFlags",
    "UniqueID",
    "UserField",
];

impl Cdr {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let text = |name| text(message, name);
        let is_custom = |name: &str| {
            let mut headers = CDR_HEADERS.iter();
            !headers.any(|header| header.eq_ignore_ascii_case(name))
        };
        let custom = message.headers().filter(|(name, _)| is_custom(name));
        Some(Self {
            account_code: text("AccountCode"),
            source: text("Source"),
            destination: text("Destination"),
            destination_context: text("DestinationContext"),
            caller_id: text("CallerID"),
            channel: text("Channel")?,
            destination_channel: text("DestinationChannel"),
            last_application: text("LastApplication"),
            last_data: text("LastData"),
            start: local_time(message, "StartTime"),
            answer: local_time(message, "AnswerTime"),
            end: local_time(message, "EndTime"),
            duration: seconds(message, "Duration"),
            billable: seconds(message, "BillableSeconds"),
            disposition: text("Disposition"),
            ama_flags: text("AMAFlags"),
            uniqueid: text("UniqueID"),
            user_field: text("UserField"),
            linkedid: text("LinkedID"),
            tenant_id: text("TenantID"),
            custom: custom
                .map(|(name, value)| (name.to_string(), value.to_string()))
                .collect(),
        })
    }
}

/// A step of a call, for its record. See [`Event::CEL`](super::Event::CEL).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cel {
    /// Such as `CHAN_START`, `ANSWER`, `BRIDGE_ENTER`, `HANGUP` or `LINKEDID_END`. The server
    /// only sends the ones of `events` in `cel.conf`.
    ///
    /// For an event of the dialplan, it is its name, or `USER_DEFINED` with
    /// `show_user_defined = yes`.
    pub event_name: String,
    /// The name of an event of the dialplan, only with `show_user_defined = yes`.
    pub user_event: Option<String>,
    /// When it happened.
    pub time: Option<LocalTime>,
    /// The name of the channel.
    pub channel: String,
    /// The ID of the channel.
    pub uniqueid: Option<String>,
    /// The ID of the first channel of the call.
    pub linkedid: Option<String>,
    /// The tenant of the channel, for a server that several customers share. The header is
    /// `TenantID`, and not `Tenantid` as in the other events.
    pub tenant_id: Option<String>,
    /// The number of the channel.
    pub caller_id_number: Option<String>,
    /// The name of the channel for the other side.
    pub caller_id_name: Option<String>,
    /// The number that pays for the call.
    pub caller_id_ani: Option<String>,
    /// The number that forwarded the call.
    pub caller_id_rdnis: Option<String>,
    /// The number that was dialed.
    pub caller_id_dnid: Option<String>,
    /// The extension in the dialplan.
    pub extension: Option<String>,
    /// The context in the dialplan.
    pub context: Option<String>,
    /// The application that the channel runs.
    pub application: Option<String>,
    /// The arguments of the application.
    pub application_data: Option<String>,
    /// The account code of the channel.
    pub account_code: Option<String>,
    /// `DOCUMENTATION`, `BILLING` or `OMIT`.
    pub ama_flags: Option<String>,
    /// What the dialplan wrote in `CHANNEL(userfield)`.
    pub user_field: Option<String>,
    /// The name of the other channel, such as the one that is in the bridge.
    pub peer: Option<String>,
    /// The account code of the other channel.
    pub peer_account: Option<String>,
    /// More about some events, in JSON, such as the cause of a `HANGUP`.
    pub extra: Option<String>,
}

impl Cel {
    pub(super) fn parse(message: &AmiMessage) -> Option<Self> {
        let text = |name| text(message, name);
        Some(Self {
            event_name: text("EventName")?,
            user_event: text("UserDefType"),
            time: local_time(message, "EventTime"),
            channel: text("Channel")?,
            uniqueid: text("UniqueID"),
            linkedid: text("LinkedID"),
            tenant_id: text("TenantID"),
            caller_id_number: text("CallerIDnum"),
            caller_id_name: text("CallerIDname"),
            caller_id_ani: text("CallerIDani"),
            caller_id_rdnis: text("CallerIDrdnis"),
            caller_id_dnid: text("CallerIDdnid"),
            extension: text("Exten"),
            context: text("Context"),
            application: text("Application"),
            application_data: text("AppData"),
            account_code: text("AccountCode"),
            ama_flags: text("AMAFlags"),
            user_field: text("Userfield"),
            peer: text("Peer"),
            peer_account: text("PeerAccount"),
            extra: text("Extra"),
        })
    }
}
