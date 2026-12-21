//! Defective copy of `correct::payment`.

pub use crate::correct::payment::{Event, State};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Payment {
    pub state: State,
    pub last_seq: u32,
    pub captures: u32,
    pub refunds: u32,
    pub balance: i64,
}

impl Payment {
    pub fn handle(&mut self, seq: u32, event: Event) {
        // BUG: only an immediate redelivery is detected; a retry that arrives
        // after a newer event is applied again.
        if seq == self.last_seq {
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
                // BUG: a capture arriving after a refund re-captures.
                if self.state != State::Captured {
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
