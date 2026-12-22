//! S070 consent spec at 78294c4c9: one native-profile question, recorded before
//! any external settings mutation.
use super::Ticket;
use crate::Result;
use serde::{Deserialize, Serialize};

pub const STORE_KEY: &str = "externalClients.claudeDesktop";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Answer {
    Added,
    Declined,
    Skipped,
}

pub struct RecordWork {
    pub ticket: Ticket,
    pub answer: Answer,
}

pub struct Recorded {
    pub answer: Answer,
    pub fresh: bool,
}

pub struct RecordReply {
    pub ticket: Ticket,
    pub result: Result<Recorded>,
}

pub trait ConsentStore: Send + 'static {
    /// Kernel-owned durable compare-and-set from absent. `fresh=false` if another
    /// window already answered; return that stored answer without changing it.
    fn record_once(&mut self, key: &str, answer: Answer) -> Result<Recorded>;
}

impl RecordWork {
    pub fn run(self, store: &mut impl ConsentStore) -> RecordReply {
        RecordReply {
            ticket: self.ticket,
            result: store.record_once(STORE_KEY, self.answer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surfaces::Flight;

    #[derive(Default)]
    struct Store {
        answer: Option<Answer>,
    }
    impl ConsentStore for Store {
        fn record_once(&mut self, key: &str, answer: Answer) -> Result<Recorded> {
            assert_eq!(key, STORE_KEY);
            if let Some(answer) = self.answer {
                Ok(Recorded {
                    answer,
                    fresh: false,
                })
            } else {
                self.answer = Some(answer);
                Ok(Recorded {
                    answer,
                    fresh: true,
                })
            }
        }
    }

    #[test]
    fn record_work_records_once_and_preserves_prior_answer() {
        let mut store = Store::default();
        let ticket = Flight::default().start();
        let first = RecordWork {
            ticket,
            answer: Answer::Added,
        }
        .run(&mut store);
        assert_eq!(first.ticket, ticket);
        let first_res = first.result.unwrap();
        assert!(first_res.fresh);
        assert_eq!(first_res.answer, Answer::Added);

        let second = RecordWork {
            ticket: Flight::default().start(),
            answer: Answer::Declined,
        }
        .run(&mut store);
        let second_res = second.result.unwrap();
        assert!(!second_res.fresh);
        assert_eq!(second_res.answer, Answer::Added);
    }
}
