use crate::ModelUsage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Totals {
    pub requests: u64,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub nano_usd: Option<u64>,
    pub estimated: bool,
}

impl Totals {
    fn add(&mut self, usage: ModelUsage) {
        let sum = |previous: Option<u64>, next: Option<u64>| {
            if self.requests == 0 {
                next
            } else {
                previous?.checked_add(next?)
            }
        };
        self.input = sum(self.input, usage.input_tokens);
        self.output = sum(self.output, usage.output_tokens);
        self.cached = sum(self.cached, usage.cached_tokens);
        self.nano_usd = sum(self.nano_usd, usage.nano_usd);
        self.estimated |= usage.estimated;
        self.requests = self.requests.saturating_add(1);
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Billing {
    pub last: Totals,
    pub turn: Totals,
    pub session: Totals,
}

impl Billing {
    pub fn begin_turn(&mut self) {
        self.turn = Totals::default();
        self.last = Totals::default();
    }

    pub fn record(&mut self, usage: Option<ModelUsage>) {
        let usage = usage.unwrap_or_default();
        self.last = Totals::default();
        self.last.add(usage);
        self.turn.add(usage);
        self.session.add(usage);
    }
}

#[test]
fn missing_usage_never_becomes_free_or_carries_across_turns() {
    let mut b = Billing::default();
    let usage = ModelUsage {
        input_tokens: Some(30),
        output_tokens: Some(5),
        cached_tokens: Some(10),
        nano_usd: Some(20),
        estimated: true,
    };
    b.record(Some(usage));
    b.record(Some(usage));
    assert_eq!(b.turn.input, Some(60));
    assert_eq!(b.turn.cached, Some(20));
    assert_eq!(b.turn.nano_usd, Some(40));
    b.begin_turn();
    b.record(None);
    assert_eq!(b.session.nano_usd, None);
    assert_eq!(b.turn.input, None);
    b.record(Some(usage));
    assert_eq!(b.last.input, Some(30));
    assert_eq!(b.session.input, None);
    assert_eq!(b.session.requests, 4);
}
