//! Ledger event volume and indexing-cost auditing.
//!
//! [`EventVolumeAuditor`] measures contract events emitted during an invocation:
//! event count, per-event XDR byte size, total event bytes, and the largest
//! offending topic/payload. It checks configurable [`EventVolumeLimits`] and
//! flags repetitive high-frequency topic bursts that indicate unbatched loop
//! emissions.

use std::collections::BTreeMap;
use std::fmt;

use soroban_sdk::xdr::{ContractEventBody, ContractEventType, Limits, ScVal, WriteXdr};
use soroban_sdk::Env;

/// Configurable volume limits for emitted contract events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventVolumeLimits {
    /// Maximum number of contract events in one invocation.
    pub max_count: usize,
    /// Maximum XDR bytes for a single event.
    pub max_single_event_bytes: usize,
    /// Maximum total XDR bytes across all events in one invocation.
    pub max_total_bytes: usize,
    /// Maximum occurrences of the same topic signature before it counts as a burst.
    pub burst_threshold: usize,
}

impl Default for EventVolumeLimits {
    fn default() -> Self {
        Self {
            max_count: 64,
            max_single_event_bytes: 4_096,
            max_total_bytes: 16_384,
            burst_threshold: 8,
        }
    }
}

/// One measured contract event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventMeasurement {
    /// 1-based event index in the observed invocation.
    pub index: usize,
    /// Rendered topics.
    pub topics: Vec<String>,
    /// Short topic summary for reports.
    pub topic_summary: String,
    /// Payload XDR bytes.
    pub payload_bytes: usize,
    /// Full event XDR bytes.
    pub total_bytes: usize,
}

/// A limit breach found by the auditor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventVolumeBreach {
    /// Too many events in one invocation.
    Count {
        /// Observed event count.
        observed: usize,
        /// Configured maximum.
        limit: usize,
    },
    /// One event exceeds the single-event byte limit.
    SingleEventBytes {
        /// 1-based event index.
        index: usize,
        /// Observed event bytes.
        bytes: usize,
        /// Configured maximum.
        limit: usize,
        /// Topic summary of the offending event.
        topic: String,
    },
    /// Total bytes across events exceed the limit.
    TotalBytes {
        /// Observed total bytes.
        observed: usize,
        /// Configured maximum.
        limit: usize,
    },
    /// A repetitive topic burst indicates unbatched loop emissions.
    TopicBurst {
        /// Topic summary that repeated.
        topic: String,
        /// Number of occurrences.
        occurrences: usize,
        /// Configured burst threshold.
        threshold: usize,
    },
}

impl fmt::Display for EventVolumeBreach {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EventVolumeBreach::Count { observed, limit } => write!(
                f,
                "event count {observed} exceeds limit {limit}"
            ),
            EventVolumeBreach::SingleEventBytes {
                index,
                bytes,
                limit,
                topic,
            } => write!(
                f,
                "event #{index} ({topic}) is {bytes} bytes, exceeding single-event limit {limit}"
            ),
            EventVolumeBreach::TotalBytes { observed, limit } => write!(
                f,
                "total event bytes {observed} exceed limit {limit}"
            ),
            EventVolumeBreach::TopicBurst {
                topic,
                occurrences,
                threshold,
            } => write!(
                f,
                "topic {topic} emitted {occurrences} times, exceeding burst threshold {threshold} (possible unbatched loop)"
            ),
        }
    }
}

/// Report produced by [`EventVolumeAuditor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventVolumeReport {
    /// Number of contract events observed.
    pub event_count: usize,
    /// Total XDR bytes across all contract events.
    pub total_bytes: usize,
    /// Per-event measurements.
    pub events: Vec<EventMeasurement>,
    /// Largest single event, if any.
    pub largest_event: Option<EventMeasurement>,
    /// Detected topic bursts.
    pub bursts: Vec<EventVolumeBreach>,
    /// All limit breaches.
    pub breaches: Vec<EventVolumeBreach>,
    /// Limits used for the audit.
    pub limits: EventVolumeLimits,
}

impl EventVolumeReport {
    /// True when no breaches were found.
    pub fn is_clean(&self) -> bool {
        self.breaches.is_empty()
    }

    /// Render a text report with top offenders.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        out.push_str("EVENT VOLUME AUDIT\n");
        out.push_str(&format!(
            "events={} total_bytes={} limits(count={}, single={}, total={}, burst={})\n",
            self.event_count,
            self.total_bytes,
            self.limits.max_count,
            self.limits.max_single_event_bytes,
            self.limits.max_total_bytes,
            self.limits.burst_threshold
        ));
        if let Some(largest) = &self.largest_event {
            out.push_str(&format!(
                "largest_event=#{} topic={} bytes={} payload={}\n",
                largest.index, largest.topic_summary, largest.total_bytes, largest.payload_bytes
            ));
        }
        if self.breaches.is_empty() {
            out.push_str("Result: PASS\n");
        } else {
            out.push_str("Result: FAIL\n");
            for breach in &self.breaches {
                out.push_str(&format!("  - {breach}\n"));
            }
        }
        out
    }
}

/// Audits Soroban contract event volume against per-invocation limits.
#[derive(Debug, Clone, Default)]
pub struct EventVolumeAuditor {
    limits: EventVolumeLimits,
}

impl EventVolumeAuditor {
    /// Create an auditor with default limits.
    pub fn new() -> Self {
        Self::default()
    }

    /// Use a complete set of limits.
    pub fn with_limits(mut self, limits: EventVolumeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the maximum event count per invocation.
    pub fn with_max_count(mut self, max_count: usize) -> Self {
        self.limits.max_count = max_count;
        self
    }

    /// Set the maximum XDR bytes for one event.
    pub fn with_max_single_event_bytes(mut self, max_bytes: usize) -> Self {
        self.limits.max_single_event_bytes = max_bytes;
        self
    }

    /// Set the maximum total XDR bytes per invocation.
    pub fn with_max_total_bytes(mut self, max_bytes: usize) -> Self {
        self.limits.max_total_bytes = max_bytes;
        self
    }

    /// Set the repetition threshold for topic burst detection.
    pub fn with_burst_threshold(mut self, threshold: usize) -> Self {
        self.limits.burst_threshold = threshold;
        self
    }

    /// Measure contract events recorded in `env` and return a report.
    pub fn report(&self, env: &Env) -> EventVolumeReport {
        let host_events = match env.host().get_events() {
            Ok(events) => events.0,
            Err(_) => return self.build_report(Vec::new()),
        };

        let mut measurements = Vec::new();
        for host_event in host_events.iter() {
            let event = &host_event.event;
            if event.type_ != ContractEventType::Contract {
                continue;
            }
            let total_bytes = event.to_xdr(Limits::none()).map_or(0, |bytes| bytes.len());

            let (topics, payload_bytes) = match &event.body {
                ContractEventBody::V0(body) => {
                    let topics = body.topics.iter().map(render_scval).collect::<Vec<_>>();
                    let payload_bytes = body
                        .data
                        .to_xdr(Limits::none())
                        .map_or(0, |bytes| bytes.len());
                    (topics, payload_bytes)
                }
            };

            let topic_summary = topics
                .first()
                .cloned()
                .unwrap_or_else(|| "<none>".to_string());
            measurements.push(EventMeasurement {
                index: measurements.len() + 1,
                topics,
                topic_summary,
                payload_bytes,
                total_bytes,
            });
        }

        self.build_report(measurements)
    }

    /// Panic with the report when any volume limit is breached.
    #[track_caller]
    pub fn assert_within_limits(&self, env: &Env) -> EventVolumeReport {
        let report = self.report(env);
        assert!(
            report.is_clean(),
            "event volume audit failed:\n{}",
            report.to_text()
        );
        report
    }

    fn build_report(&self, events: Vec<EventMeasurement>) -> EventVolumeReport {
        let event_count = events.len();
        let total_bytes = events.iter().map(|event| event.total_bytes).sum();
        let largest_event = events.iter().max_by_key(|event| event.total_bytes).cloned();

        let mut breaches = Vec::new();
        if event_count > self.limits.max_count {
            breaches.push(EventVolumeBreach::Count {
                observed: event_count,
                limit: self.limits.max_count,
            });
        }
        if total_bytes > self.limits.max_total_bytes {
            breaches.push(EventVolumeBreach::TotalBytes {
                observed: total_bytes,
                limit: self.limits.max_total_bytes,
            });
        }

        let mut topic_counts: BTreeMap<String, usize> = BTreeMap::new();
        for event in &events {
            if event.total_bytes > self.limits.max_single_event_bytes {
                breaches.push(EventVolumeBreach::SingleEventBytes {
                    index: event.index,
                    bytes: event.total_bytes,
                    limit: self.limits.max_single_event_bytes,
                    topic: event.topic_summary.clone(),
                });
            }
            *topic_counts.entry(event.topic_summary.clone()).or_insert(0) += 1;
        }

        let mut bursts = Vec::new();
        for (topic, occurrences) in topic_counts {
            if occurrences > self.limits.burst_threshold {
                let burst = EventVolumeBreach::TopicBurst {
                    topic,
                    occurrences,
                    threshold: self.limits.burst_threshold,
                };
                bursts.push(burst.clone());
                breaches.push(burst);
            }
        }

        EventVolumeReport {
            event_count,
            total_bytes,
            events,
            largest_event,
            bursts,
            breaches,
            limits: self.limits,
        }
    }
}

fn render_scval(value: &ScVal) -> String {
    match value {
        ScVal::Symbol(symbol) => String::from_utf8_lossy(symbol.0.as_slice()).into_owned(),
        ScVal::String(string) => String::from_utf8_lossy(string.0.as_slice()).into_owned(),
        ScVal::U32(number) => number.to_string(),
        ScVal::I32(number) => number.to_string(),
        ScVal::U64(number) => number.to_string(),
        ScVal::I64(number) => number.to_string(),
        ScVal::Bool(flag) => flag.to_string(),
        ScVal::Void => "void".to_string(),
        other => format!("{other:?}"),
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    use super::*;
    use soroban_sdk::{contract, contractimpl, symbol_short, Env, String as SorobanString};

    #[contract]
    pub struct EventEmitter;

    #[contractimpl]
    impl EventEmitter {
        pub fn silent(_env: Env) {}

        pub fn normal(env: Env) {
            env.events().publish((symbol_short!("Deposit"),), 1_000i128);
        }

        pub fn burst(env: Env, n: u32) {
            for i in 0..n {
                env.events().publish((symbol_short!("Loop"),), i);
            }
        }

        pub fn oversized(env: Env) {
            let payload = SorobanString::from_str(&env, &"x".repeat(512));
            env.events().publish((symbol_short!("Huge"),), payload);
        }
    }

    #[test]
    fn silent_call_has_no_events() {
        let env = Env::default();
        let id = env.register(EventEmitter, ());
        let client = EventEmitterClient::new(&env, &id);
        client.silent();

        let report = EventVolumeAuditor::new().assert_within_limits(&env);
        assert_eq!(report.event_count, 0);
        assert_eq!(report.total_bytes, 0);
        assert!(report.is_clean());
        assert!(report.largest_event.is_none());
    }

    #[test]
    fn normal_event_is_measured() {
        let env = Env::default();
        let id = env.register(EventEmitter, ());
        let client = EventEmitterClient::new(&env, &id);
        client.normal();

        let report = EventVolumeAuditor::new().assert_within_limits(&env);
        assert_eq!(report.event_count, 1);
        assert!(report.total_bytes > 0);
        let largest = report.largest_event.expect("one event");
        assert_eq!(largest.topic_summary, "Deposit");
        assert_eq!(largest.total_bytes, report.total_bytes);
        assert!(largest.payload_bytes > 0);
    }

    #[test]
    fn burst_events_are_flagged() {
        let env = Env::default();
        let id = env.register(EventEmitter, ());
        let client = EventEmitterClient::new(&env, &id);
        client.burst(&10);

        let auditor = EventVolumeAuditor::new()
            .with_max_count(5)
            .with_max_single_event_bytes(128)
            .with_max_total_bytes(100)
            .with_burst_threshold(4);
        let report = auditor.report(&env);

        assert_eq!(report.event_count, 10);
        assert!(report
            .breaches
            .iter()
            .any(|breach| matches!(breach, EventVolumeBreach::Count { .. })));
        assert!(report
            .breaches
            .iter()
            .any(|breach| matches!(breach, EventVolumeBreach::TotalBytes { .. })));
        assert!(report.bursts.iter().any(|burst| matches!(
            burst,
            EventVolumeBreach::TopicBurst { topic, .. } if topic == "Loop"
        )));
        assert!(report.to_text().contains("largest_event"));
        assert!(report.to_text().contains("Result: FAIL"));
    }

    #[test]
    fn oversized_event_is_flagged() {
        let env = Env::default();
        let id = env.register(EventEmitter, ());
        let client = EventEmitterClient::new(&env, &id);
        client.oversized();

        let auditor = EventVolumeAuditor::new().with_max_single_event_bytes(128);
        let report = auditor.report(&env);

        assert_eq!(report.event_count, 1);
        assert!(report.breaches.iter().any(|breach| matches!(
            breach,
            EventVolumeBreach::SingleEventBytes { topic, .. } if topic == "Huge"
        )));
        assert!(report.to_text().contains("Result: FAIL"));
    }

    #[test]
    #[should_panic(expected = "event volume audit failed")]
    fn assert_panics_on_breach() {
        let env = Env::default();
        let id = env.register(EventEmitter, ());
        let client = EventEmitterClient::new(&env, &id);
        client.normal();
        EventVolumeAuditor::new()
            .with_max_count(0)
            .assert_within_limits(&env);
    }
}
