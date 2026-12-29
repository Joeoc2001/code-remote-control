use crc_protocol::AppEvent;
use parking_lot::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

#[derive(Default)]
pub struct EventBus {
    subscribers: Mutex<Vec<UnboundedSender<AppEvent>>>,
}

impl EventBus {
    pub fn subscribe(&self) -> UnboundedReceiver<AppEvent> {
        let (sender, receiver) = unbounded_channel();
        self.subscribers.lock().push(sender);
        receiver
    }

    pub fn emit(&self, event: AppEvent) {
        self.subscribers.lock().retain(|subscriber| subscriber.send(event.clone()).is_ok());
    }
}
