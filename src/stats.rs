//! Distribution comparison for drift rules.
//!
//! Population stability index bins the baseline into deciles and compares
//! the share of current values in each bin against the baseline share.
//! The two sample Kolmogorov Smirnov statistic is the largest gap
//! between the two empirical distribution curves. Both are reported on
//! every drift rule so a verdict can be audited back to a number.

pub fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

pub fn std_dev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let center = mean(values);
    let variance =
        values.iter().map(|v| (v - center) * (v - center)).sum::<f64>() / values.len() as f64;
    variance.sqrt()
}

pub fn quantile(sorted: &[f64], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let position = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let fraction = position - lower as f64;
        sorted[lower] * (1.0 - fraction) + sorted[upper] * fraction
    }
}

/// Population stability index of current against baseline.
/// Identical distributions score near zero; 0.1 is the usual watch line
/// and 0.25 the usual action line, both configurable per column.
pub fn population_stability_index(baseline: &[f64], current: &[f64]) -> f64 {
    if baseline.is_empty() || current.is_empty() {
        return 0.0;
    }
    let mut sorted = baseline.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut edges: Vec<f64> = (1..10)
        .map(|i| quantile(&sorted, i as f64 / 10.0))
        .collect();
    edges.dedup();
    let bins = edges.len() + 1;
    let mut base_counts = vec![0usize; bins];
    let mut current_counts = vec![0usize; bins];
    for value in baseline {
        base_counts[bin_of(&edges, *value)] += 1;
    }
    for value in current {
        current_counts[bin_of(&edges, *value)] += 1;
    }
    let mut psi = 0.0;
    for i in 0..bins {
        // Smoothing keeps empty bins finite without hiding real shifts.
        let expected = (base_counts[i] as f64 / baseline.len() as f64).max(0.0001);
        let actual = (current_counts[i] as f64 / current.len() as f64).max(0.0001);
        psi += (actual - expected) * (actual / expected).ln();
    }
    psi
}

fn bin_of(edges: &[f64], value: f64) -> usize {
    edges.iter().filter(|edge| value > **edge).count()
}

/// Two sample Kolmogorov Smirnov statistic in the range 0 to 1.
pub fn ks_statistic(baseline: &[f64], current: &[f64]) -> f64 {
    if baseline.is_empty() || current.is_empty() {
        return 0.0;
    }
    let mut base = baseline.to_vec();
    let mut cur = current.to_vec();
    base.sort_by(|a, b| a.partial_cmp(b).unwrap());
    cur.sort_by(|a, b| a.partial_cmp(b).unwrap());
    // Compare i/n and j/m over a common denominator. Subtracting rounded
    // shares can turn an exact 0.2 threshold into 0.6 - 0.4 < 0.2.
    let (n, m) = (base.len() as u128, cur.len() as u128);
    let (mut i, mut j) = (0, 0);
    let mut largest = 0u128;
    while i < base.len() && j < cur.len() {
        // Advance through every tie on both sides before measuring the gap.
        let point = match base[i].partial_cmp(&cur[j]).unwrap() {
            std::cmp::Ordering::Greater => cur[j],
            _ => base[i],
        };
        while i < base.len() && base[i] == point {
            i += 1;
        }
        while j < cur.len() && cur[j] == point {
            j += 1;
        }
        let gap = (i as u128 * m).abs_diff(j as u128 * n);
        largest = largest.max(gap);
    }
    // Once either share reaches one, the remaining gap can only shrink.
    largest as f64 / (n * m) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(offset: f64) -> Vec<f64> {
        (0..200).map(|i| offset + (i % 50) as f64).collect()
    }

    #[test]
    fn identical_distributions_score_zero() {
        let values = sample(0.0);
        assert!(population_stability_index(&values, &values) < 1e-9);
        assert_eq!(ks_statistic(&values, &values), 0.0);
    }

    #[test]
    fn shifted_distribution_scores_high() {
        let base = sample(0.0);
        let shifted = sample(40.0);
        assert!(population_stability_index(&base, &shifted) > 0.25);
        assert!(ks_statistic(&base, &shifted) > 0.5);
    }

    #[test]
    fn ks_counts_all_ties_before_comparing_unequal_samples() {
        let a = [1.0, -0.0, 1.0];
        let b = [1.0, 1.0, 0.0, 1.0];
        assert_eq!(ks_statistic(&a, &b), 1.0 / 12.0);
        assert_eq!(ks_statistic(&b, &a), 1.0 / 12.0);
        assert_eq!(ks_statistic(&[1.0, 1.0], &[1.0]), 0.0);
    }

    #[test]
    fn ks_handles_large_interleaved_samples() {
        let n = 100_000u32;
        let a: Vec<_> = (0..n).rev().map(f64::from).collect();
        let b: Vec<_> = (0..n).map(|i| f64::from(i) + 0.5).collect();
        assert_eq!(ks_statistic(&a, &b), 1.0 / f64::from(n));
    }

    #[test]
    fn ks_bounds() {
        assert_eq!(ks_statistic(&[1.0, 2.0], &[10.0, 20.0]), 1.0);
        assert_eq!(ks_statistic(&[], &[1.0]), 0.0);
    }
}
