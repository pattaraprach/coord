//! Missing spans in an ordered source.
/// An inclusive range of missing event positions.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Gap {
    /// The earliest missing event.
    pub first: i64,
    /// The latest missing event.
    pub last: i64,
}

/// Find holes after a nonnegative cursor in sorted positive positions.
pub fn gaps_for(mut previous: i64, positions: &[i64]) -> Vec<Gap> {
    let mut gaps = Vec::new();
    for &current in positions {
        if current.saturating_sub(previous) > 1 {
            gaps.push(Gap {
                first: previous + 1,
                last: current - 1,
            });
        }
        previous = current;
    }
    gaps
}

#[cfg(test)]
mod properties {
    use super::{Gap, gaps_for};
    use std::collections::BTreeSet;

    #[tear_pbt::test(runs = 100)]
    fn missing_positions_are_exactly_the_complement(prefix: u8, input: Vec<u8>) {
        let cursor = i64::from(prefix);
        let received: BTreeSet<_> = input
            .into_iter()
            .map(|n| cursor + 1 + i64::from(n))
            .collect();
        let gaps = gaps_for(cursor, &received.iter().copied().collect::<Vec<_>>());
        let end = received.last().copied().unwrap_or(cursor);
        let expected: Vec<_> = (cursor + 1..=end)
            .filter(|n| !received.contains(n))
            .collect();
        let observed: Vec<_> = gaps.iter().flat_map(|gap| gap.first..=gap.last).collect();
        assert_eq!(observed, expected);
    }

    #[test]
    fn sparse_input_has_one_bounded_gap() {
        assert_eq!(
            gaps_for(0, &[i64::MAX]),
            [Gap {
                first: 1,
                last: i64::MAX - 1
            }]
        );
        assert_eq!(gaps_for(i64::MAX, &[]).len(), 0);
    }
}
