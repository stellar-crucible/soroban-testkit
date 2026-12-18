//! Proptest strategies for DAO governance voting distributions, quorum
//! boundaries, delegation graphs and timelock proposal lifecycles.

use proptest::prelude::*;

/// One voter's weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoterWeight {
    pub voter: u32,
    pub weight: u128,
}

/// A generated voter weight distribution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WeightDistribution {
    pub weights: Vec<VoterWeight>,
    pub total: u128,
}

/// A ballot with quorum and tie-breaking inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ballot {
    pub votes_for: u128,
    pub votes_against: u128,
    pub quorum_bps: u32,
    pub total_supply: u128,
}

/// Outcome of tallying a ballot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BallotOutcome {
    Passed,
    QuorumNotMet,
    Tie,
    Rejected,
}

/// A directed delegation edge `voter -> delegate`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DelegationEdge {
    pub voter: u32,
    pub delegate: u32,
}

/// A generated acyclic delegation graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegationGraph {
    pub voters: u32,
    pub edges: Vec<DelegationEdge>,
}

/// One step in a proposal lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalEvent {
    Propose,
    VoteFor,
    VoteAgainst,
    Queue,
    Execute,
    Cancel,
    AdvanceTime,
}

/// Generates a voter weight distribution with `2..=voters` voters.
///
/// Includes a 100% whale, exact 50/50 ties, zero-weight voters and random
/// weights summing to a realistic total supply without overflow.
pub fn voter_weight_distribution(voters: usize) -> impl Strategy<Value = WeightDistribution> {
    let max_voters = voters.max(2);
    let count = 2usize..=max_voters;
    prop_oneof![
        1 => count.clone().prop_map(|n| {
            let weights: Vec<VoterWeight> = (0..n)
                .map(|index| VoterWeight {
                    voter: index as u32,
                    weight: if index == 0 { 1_000_000_000 } else { 0 },
                })
                .collect();
            WeightDistribution { weights, total: 1_000_000_000 }
        }),
        1 => count.clone().prop_map(|n| {
            let half = 500_000_000u128;
            let weights: Vec<VoterWeight> = (0..n)
                .map(|index| VoterWeight {
                    voter: index as u32,
                    weight: if index % 2 == 0 { half } else { half },
                })
                .collect();
            let total = weights.iter().map(|w| w.weight).sum();
            WeightDistribution { weights, total }
        }),
        1 => count.clone().prop_map(|n| {
            let weights: Vec<VoterWeight> = (0..n)
                .map(|index| VoterWeight {
                    voter: index as u32,
                    weight: if index == 0 { 1_000_000_000 } else { 0 },
                })
                .collect();
            WeightDistribution { weights, total: 1_000_000_000 }
        }),
        3 => proptest::collection::vec(0u128..=1_000_000u128, 2..=max_voters).prop_map(|raw| {
            let weights: Vec<VoterWeight> = raw
                .into_iter()
                .enumerate()
                .map(|(index, weight)| VoterWeight {
                    voter: index as u32,
                    weight,
                })
                .collect();
            let total = weights.iter().map(|w| w.weight).sum();
            WeightDistribution { weights, total }
        }),
    ]
}

/// Generates a ballot sitting at, one stroop below, or one stroop above quorum.
pub fn quorum_boundary_ballot(quorum_bps: u32) -> impl Strategy<Value = Ballot> {
    let quorum = quorum_bps.min(10_000);
    (
        1_000_000u128..=1_000_000_000u128,
        -1i32..=1i32,
        any::<bool>(),
    )
        .prop_map(move |(total_supply, offset, tie)| {
            let required = total_supply * u128::from(quorum) / 10_000;
            let votes_for = if tie {
                total_supply / 2
            } else if offset >= 0 {
                required.saturating_add(offset as u128)
            } else {
                required.saturating_sub(offset.unsigned_abs() as u128)
            };
            let votes_against = total_supply.saturating_sub(votes_for);
            Ballot {
                votes_for,
                votes_against,
                quorum_bps: quorum,
                total_supply,
            }
        })
}

/// Generates an acyclic delegation graph where each voter delegates only to a
/// lower-indexed voter.
pub fn delegation_graph(voters: usize) -> impl Strategy<Value = DelegationGraph> {
    let count = voters.max(2) as u32;
    proptest::collection::vec(
        (1u32..count).prop_flat_map(|voter| {
            (0u32..voter).prop_map(move |delegate| DelegationEdge { voter, delegate })
        }),
        0..=voters.max(2),
    )
    .prop_map(move |edges| DelegationGraph {
        voters: count,
        edges,
    })
}

/// Generates a proposal lifecycle event sequence of `2..=8` steps.
pub fn proposal_lifecycle_sequence() -> impl Strategy<Value = Vec<ProposalEvent>> {
    proptest::collection::vec(
        proptest::sample::select(vec![
            ProposalEvent::Propose,
            ProposalEvent::VoteFor,
            ProposalEvent::VoteAgainst,
            ProposalEvent::Queue,
            ProposalEvent::Execute,
            ProposalEvent::Cancel,
            ProposalEvent::AdvanceTime,
        ]),
        2..=8,
    )
}

/// True when `votes_for` reaches the quorum threshold.
pub fn quorum_met(ballot: &Ballot) -> bool {
    let required = ballot.total_supply * u128::from(ballot.quorum_bps) / 10_000;
    ballot.votes_for >= required
}

/// Tallies a ballot, treating exact ties as `Tie`.
pub fn tally_ballot(ballot: &Ballot) -> BallotOutcome {
    if !quorum_met(ballot) {
        return BallotOutcome::QuorumNotMet;
    }
    if ballot.votes_for == ballot.votes_against {
        BallotOutcome::Tie
    } else if ballot.votes_for > ballot.votes_against {
        BallotOutcome::Passed
    } else {
        BallotOutcome::Rejected
    }
}

/// True when a delegation graph contains no cycles.
pub fn is_acyclic(graph: &DelegationGraph) -> bool {
    graph
        .edges
        .iter()
        .all(|edge| edge.voter < graph.voters && edge.delegate < edge.voter)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::strategy::{Strategy as _, ValueTree as _};
    use proptest::test_runner::TestRunner;

    #[test]
    fn distributions_conserve_weight_and_cover_edge_cases() {
        let mut runner = TestRunner::deterministic();
        let mut saw_whale = false;
        let mut saw_zero = false;
        let mut saw_tie = false;
        for _ in 0..100 {
            let distribution = voter_weight_distribution(5)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let sum: u128 = distribution.weights.iter().map(|w| w.weight).sum();
            assert_eq!(sum, distribution.total);
            assert!(distribution.weights.len() >= 2);
            if distribution
                .weights
                .iter()
                .any(|w| w.weight == distribution.total)
            {
                saw_whale = true;
            }
            if distribution.weights.iter().any(|w| w.weight == 0) {
                saw_zero = true;
            }
            if distribution.weights.len() >= 2
                && distribution.weights[0].weight == distribution.weights[1].weight
                && distribution.weights[0].weight > 0
            {
                saw_tie = true;
            }
        }
        assert!(saw_whale && saw_zero && saw_tie);
    }

    #[test]
    fn quorum_boundaries_and_ties_are_classified() {
        let mut runner = TestRunner::deterministic();
        let mut saw_below = false;
        let mut saw_exact = false;
        let mut saw_above = false;
        let mut saw_tie = false;
        for _ in 0..200 {
            let ballot = quorum_boundary_ballot(5_000)
                .new_tree(&mut runner)
                .unwrap()
                .current();
            let required = ballot.total_supply * 5_000 / 10_000;
            if ballot.votes_for < required {
                saw_below = true;
                assert_eq!(tally_ballot(&ballot), BallotOutcome::QuorumNotMet);
            } else if ballot.votes_for == required {
                saw_exact = true;
                assert!(quorum_met(&ballot));
            } else {
                saw_above = true;
                assert!(quorum_met(&ballot));
            }
            if ballot.votes_for == ballot.votes_against {
                saw_tie = true;
                assert_eq!(tally_ballot(&ballot), BallotOutcome::Tie);
            }
        }
        assert!(saw_below && saw_exact && saw_above && saw_tie);
    }

    #[test]
    fn delegation_graphs_are_acyclic_and_lifecycles_are_bounded() {
        let mut runner = TestRunner::deterministic();
        for _ in 0..20 {
            let graph = delegation_graph(6).new_tree(&mut runner).unwrap().current();
            assert!(is_acyclic(&graph));
            let lifecycle = proposal_lifecycle_sequence()
                .new_tree(&mut runner)
                .unwrap()
                .current();
            assert!(lifecycle.len() >= 2 && lifecycle.len() <= 8);
        }
    }

    proptest! {
        #[test]
        fn vote_tally_conservation_and_quorum_decisions(
            distribution in voter_weight_distribution(8),
            ballot in quorum_boundary_ballot(6_667),
            graph in delegation_graph(8),
        ) {
            let sum: u128 = distribution.weights.iter().map(|w| w.weight).sum();
            prop_assert_eq!(sum, distribution.total);
            let required = ballot.total_supply * u128::from(ballot.quorum_bps) / 10_000;
            prop_assert_eq!(quorum_met(&ballot), ballot.votes_for >= required);
            prop_assert!(is_acyclic(&graph));
        }
    }
}
