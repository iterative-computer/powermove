//! Shared process-local effect ticket and single-flight tracker for service models.
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// Process-local effect identity, deliberately not a durable resume credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ticket(u64);

pub(crate) fn next_ticket() -> Ticket {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .expect("surface ticket space exhausted");
    Ticket(id)
}

#[derive(Debug, Default)]
pub struct Flight(Option<Ticket>);

impl Flight {
    pub fn start(&mut self) -> Ticket {
        let ticket = next_ticket();
        self.0 = Some(ticket);
        ticket
    }
    pub fn current(&self) -> Option<Ticket> {
        self.0
    }
    pub fn accepts(&self, ticket: Ticket) -> bool {
        self.0 == Some(ticket)
    }
    pub fn finish(&mut self, ticket: Ticket) -> bool {
        if !self.accepts(ticket) {
            return false;
        }
        self.0 = None;
        true
    }
    pub fn cancel(&mut self) -> Option<Ticket> {
        self.0.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tickets_do_not_repeat_between_controllers() {
        assert_ne!(next_ticket(), next_ticket());
    }

    #[test]
    fn tickets_reject_replacement_replay_and_recreated_controller() {
        let mut flight = Flight::default();
        let first = flight.start();
        let second = flight.start();
        assert!(!flight.finish(first));
        assert!(flight.finish(second));
        assert!(!flight.finish(second));
        let mut next = Flight::default();
        assert_ne!(next.start(), second);
        assert!(!next.accepts(second));
        let cancelled = next.cancel().unwrap();
        assert!(!next.finish(cancelled));
    }
}
