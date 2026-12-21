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
    let mut points: Vec<f64> = base.iter().chain(cur.iter()).copied().collect();
    points.sort_by(|a, b| a.partial_cmp(b).unwrap());
    points.dedup();
    let mut largest = 0.0f64;
    for point in points {
        let base_share =
            base.iter().filter(|v| **v <= point).count() as f64 / base.len() as f64;
        let cur_share = cur.iter().filter(|v| **v <= point).count() as f64 / cur.len() as f64;
        largest = largest.max((base_share - cur_share).abs());
    }
    largest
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
    fn ks_bounds() {
        assert_eq!(ks_statistic(&[1.0, 2.0], &[10.0, 20.0]), 1.0);
        assert_eq!(ks_statistic(&[], &[1.0]), 0.0);
    }
}
