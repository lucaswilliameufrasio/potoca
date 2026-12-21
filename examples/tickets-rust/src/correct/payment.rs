//! Payment-provider webhooks: events can be duplicated, reordered and retried.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Pending,
    Authorized,
    Captured,
    Refunded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Authorized,
    Captured,
    Refunded,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Payment {
    pub state: State,
    pub last_seq: u32,
    pub captures: u32,
    pub refunds: u32,
    /// Money currently held: +1 per capture, -1 per refund.
    pub balance: i64,
}

impl Payment {
    /// Applies the event numbered `seq`. Duplicates and stale events (any
    /// `seq` not newer than the last applied one) are ignored.
    pub fn handle(&mut self, seq: u32, event: Event) {
        if seq <= self.last_seq {
            return;
        }
        self.last_seq = seq;
        match event {
            Event::Authorized => {
                if self.state == State::Pending {
                    self.state = State::Authorized;
                }
            }
            Event::Captured => {
                if matches!(self.state, State::Pending | State::Authorized) {
                    self.state = State::Captured;
                    self.captures += 1;
                    self.balance += 1;
                }
            }
            Event::Refunded => {
                if self.state == State::Captured {
                    self.state = State::Refunded;
                    self.refunds += 1;
                    self.balance -= 1;
                }
            }
        }
    }
}
