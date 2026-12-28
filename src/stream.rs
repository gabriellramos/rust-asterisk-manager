use crate::connection::InnerManager;
use crate::manager::InUse;
use crate::{AmiError, AmiEvent, Update};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::broadcast;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::Stream;

/// What the streams of a manager return.
pub(crate) trait Broadcast: Clone + Send + 'static {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self>;

    /// Why the connection was lost, if this tells that.
    fn loss(&self) -> Option<&str>;

    /// The name and the `ActionID`, if this can belong to a list.
    fn list_item(&self) -> Option<(&str, &str)>;

    /// Reports that a slow reader lost this many.
    fn lagged(count: u64) -> Result<Self, AmiError>;
}

impl Broadcast for AmiEvent {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self> {
        &inner.event_broadcaster
    }

    fn loss(&self) -> Option<&str> {
        match self {
            AmiEvent::InternalConnectionLost { error } => Some(error),
            _ => None,
        }
    }

    fn list_item(&self) -> Option<(&str, &str)> {
        match self {
            AmiEvent::UnknownEvent { event_type, fields } => {
                Some((event_type, fields.get("ActionID")?))
            }
            _ => None,
        }
    }

    fn lagged(count: u64) -> Result<Self, AmiError> {
        Err(broadcast::error::RecvError::Lagged(count).into())
    }
}

impl Broadcast for Update {
    fn channel(inner: &InnerManager) -> &broadcast::Sender<Self> {
        inner
            .update_broadcaster
            .get_or_init(|| broadcast::channel(inner.buffer_size).0)
    }

    fn loss(&self) -> Option<&str> {
        match self {
            Update::Disconnected { reason } => Some(reason),
            _ => None,
        }
    }

    fn list_item(&self) -> Option<(&str, &str)> {
        match self {
            Update::Message(message) => Some((message.name(), message.get("ActionID")?)),
            _ => None,
        }
    }

    fn lagged(count: u64) -> Result<Self, AmiError> {
        Ok(Update::Missed(count))
    }
}

pub(crate) struct Subscription<T> {
    pub(crate) items: BroadcastStream<T>,
    pub(crate) _in_use: Arc<InUse>,
}

impl Subscription<Update> {
    pub(crate) fn into_updates(self) -> impl Stream<Item = Update> + Send + Unpin {
        tokio_stream::StreamExt::map(self, |item| match item {
            Ok(update) => update,
            Err(BroadcastStreamRecvError::Lagged(count)) => Update::Missed(count),
        })
    }
}

impl<T: Broadcast> Stream for Subscription<T> {
    type Item = Result<T, BroadcastStreamRecvError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.items).poll_next(cx)
    }
}
