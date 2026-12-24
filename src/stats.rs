//! Distribution comparison for drift rules.
//!
//! Population stability index bins the baseline into deciles and compares
//! the share of current values in each bin against the baseline share.
//! The two sample Kolmogorov Smirnov statistic is the largest gap
//! between the two empirical distribution curves. Both are reported on
//! every numeric drift rule so a verdict can be audited back to a number.

// Normalize before adding or squaring. For finite observations both
// the absolute mean and population deviation are bounded by max |x|.
fn magnitude(values: &[f64]) -> f64 {
    values.iter().fold(0.0_f64, |scale, x| scale.max(x.abs()))
}

pub fn mean(values: &[f64]) -> f64 {
    let scale = magnitude(values);
    if scale == 0.0 {
        return 0.0;
    }
    // Retain the low-order terms when opposite signs nearly cancel.
    let (mut sum, mut correction) = (0.0_f64, 0.0_f64);
    for &value in values {
        let x = value / scale;
        let next = sum + x;
        correction += if sum.abs() >= x.abs() {
            (sum - next) + x
        } else {
            (x - next) + sum
        };
        sum = next;
    }
    ((sum + correction) / values.len() as f64).clamp(-1.0, 1.0) * scale
}

pub fn std_dev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let scale = magnitude(values);
    if scale == 0.0 {
        return 0.0;
    }
    let center = mean(values);
    let (mut sum, mut squares) = (0.0, 0.0);
    for &value in values {
        // Subtract nearby values before scaling to preserve small gaps.
        // For opposite signs even the subtraction can overflow.
        let delta = value - center;
        let d = if delta.is_finite() {
            delta / scale
        } else {
            value / scale - center / scale
        };
        sum += d;
        squares += d * d;
    }
    // Correct for rounding of the center, then enforce the population bound.
    let n = values.len() as f64;
    let variance = squares / n - (sum / n).powi(2);
    variance.clamp(0.0, 1.0).sqrt() * scale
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

/// Half the symmetric chi-square distance between two frequency distributions.
/// Both samples are nonempty. Compare the union, including new and lost labels.
pub(crate) fn chi_square_distance(
    baseline: &std::collections::BTreeMap<String, u64>,
    current: &[(usize, &str)],
) -> f64 {
    // Cross products can exceed f64's 53 significant bits even when each
    // count fits exactly. The baseline total is below 2^53 and the batch
    // length fits in 64 bits, so even twice their product fits in i128.
    fn split_count(value: u128) -> (f64, f64) {
        let high = value as f64;
        let low = (value as i128 - high as i128) as f64;
        (high, low)
    }

    // Sorted labels make summation independent of row and contract order.
    let mut bins = std::collections::BTreeMap::<&str, (u64, u64)>::new();
    for (label, &count) in baseline {
        bins.insert(label.as_str(), (count, 0));
    }
    for &(_, value) in current {
        bins.entry(value.trim()).or_default().1 += 1;
    }

    let m: u128 = baseline.values().map(|&count| u128::from(count)).sum();
    let n = current.len() as u128;
    let mut sum = 0.0;
    let mut correction = 0.0;
    for &(base, observed) in bins.values() {
        // Subtract counts on a common denominator before rounding to f64.
        let x = u128::from(base) * n;
        let y = u128::from(observed) * m;
        let (delta, delta_low) = split_count(x.abs_diff(y));
        let (weight, weight_low) = split_count(x + y);
        let square = delta * delta;
        let term = square / weight;

        // Keep the remainders of the square, division and addition. Rounding
        // each bin separately can turn a 0.20 failure into a warning.
        let remainder = delta.mul_add(delta, -square) + (-term).mul_add(weight, square);
        // Include the first-order change in delta^2 / weight from the
        // bits lost on conversion, before rounding the sum of the bins.
        correction += (remainder + 2.0 * delta * delta_low - term * weight_low) / weight;
        let next = sum + term;
        correction += if sum >= term {
            (sum - next) + term
        } else {
            (term - next) + sum
        };
        sum = next;
    }
    let (scale, scale_low) = split_count(2 * m * n);
    let distance = sum / scale;
    let remainder = (-distance).mul_add(scale, sum) + correction - distance * scale_low;
    (distance + remainder / scale).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(offset: f64) -> Vec<f64> {
        (0..200).map(|i| offset + (i % 50) as f64).collect()
    }

    #[test]
    fn moments_stay_finite_for_large_and_small_samples() {
        for size in [1e-200, 1e200, f64::MAX] {
            assert_eq!(mean(&[size; 10]), size);
            assert_eq!(std_dev(&[size; 10]), 0.0);
            assert_eq!(mean(&[-size, size]), 0.0);
            assert_eq!(std_dev(&[-size, size]), size);
        }
        assert_eq!(mean(&[]), 0.0);
        assert_eq!(std_dev(&[0.0, 0.0]), 0.0);
        assert_eq!(std_dev(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]), 2.0);
    }

    #[test]
    fn moments_handle_overflowing_differences_and_cancellation() {
        let m = f64::MAX;
        let skewed = [-m, m, m, m];
        assert_eq!(mean(&skewed), m / 2.0);
        assert!((std_dev(&skewed) / m - 0.75_f64.sqrt()).abs() < 1e-15);
        let nearby = f64::from_bits(m.to_bits() - 1);
        assert!((std_dev(&[m, nearby]) / (m - nearby) - 0.5).abs() < 1e-15);
        assert!((mean(&[1e20, 3.0, -1e20]) - 1.0).abs() < 1e-15);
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
