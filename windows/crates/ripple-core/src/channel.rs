//! Unbounded channels between ripple's actors. Each message carries the tracing span it was sent
//! from, so the receiver's logs nest under the sender's.

use tokio::sync::mpsc::error::SendError;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::Span;

/// The sending half of an actor channel.
pub struct Sender<Event>(UnboundedSender<(Span, Event)>);

/// The receiving half of an actor channel.
pub type Receiver<Event> = UnboundedReceiver<(Span, Event)>;

/// A new channel.
pub fn channel<Event>() -> (Sender<Event>, Receiver<Event>) {
    let (tx, rx) = unbounded_channel();
    (Sender(tx), rx)
}

impl<Event> Sender<Event> {
    /// Whether both send to the same receiver.
    pub fn same_channel(&self, other: &Self) -> bool { self.0.same_channel(&other.0) }

    /// Sends `event`, dropping it if the receiver is gone, which only happens while ripple
    /// shuts down.
    pub fn send(&self, event: Event) { _ = self.try_send(event); }

    /// Whether the receiver is gone.
    pub fn is_closed(&self) -> bool { self.0.is_closed() }

    /// Sends `event`.
    ///
    /// # Errors
    ///
    /// Gives the event back when the receiver is gone.
    pub fn try_send(&self, event: Event) -> Result<(), SendError<(Span, Event)>> {
        self.0.send((Span::current(), event))
    }
}

impl<Event> Clone for Sender<Event> {
    fn clone(&self) -> Self { Self(self.0.clone()) }
}

impl<Event> std::fmt::Debug for Sender<Event> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("channel::Sender(...)")
    }
}
