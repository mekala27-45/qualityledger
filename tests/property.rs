//! Property style invariants over generated inputs. A small linear
//! congruential generator keeps every case reproducible without
//! external crates.

use qualityledger::config::parse_config;
use qualityledger::hash::fingerprint;
use qualityledger::pattern::Pattern;
use qualityledger::stats::{ks_statistic, population_stability_index};
use qualityledger::table::{load, Format};
use qualityledger::run_check;

struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }
}

#[test]
fn score_never_rises_when_defects_are_added() {
    let config = parse_config(
        r#"{"dataset":"t","columns":[
          {"name":"id","type":"integer","unique":true,"severity":"critical"},
          {"name":"amount","type":"number","min":0,"severity":"major"}
        ]}"#,
    )
    .unwrap();
    let mut rng = Lcg(42);
    for _ in 0..40 {
        let rows = 20 + rng.below(30) as usize;
        let mut csv = String::from("id,amount\n");
        for i in 0..rows {
            csv.push_str(&format!("{},{}\n", i, rng.below(100)));
        }
        let clean = load("t", Format::Csv, &csv).unwrap();
        let clean_score = run_check(&clean, &config).card.score;
        assert_eq!(clean_score, 100.0);

        let mut dirty = clean.clone();
        // Plant a duplicate id and a negative amount.
        dirty.rows[3][0] = dirty.rows[0][0].clone();
        dirty.rows[5][1] = "-1".to_string();
        let dirty_outcome = run_check(&dirty, &config);
        assert!(dirty_outcome.card.score < clean_score);
        assert_eq!(dirty_outcome.quarantine.len(), 2);
    }
}

#[test]
fn drift_statistics_stay_in_bounds() {
    let mut rng = Lcg(7);
    for _ in 0..60 {
        let base: Vec<f64> = (0..120).map(|_| rng.below(1000) as f64 / 10.0).collect();
        let current: Vec<f64> = (0..120).map(|_| rng.below(1000) as f64 / 10.0).collect();
        let psi = population_stability_index(&base, &current);
        let ks = ks_statistic(&base, &current);
        assert!(psi >= 0.0 && psi.is_finite(), "psi {}", psi);
        assert!((0.0..=1.0).contains(&ks), "ks {}", ks);
        // Same sample against itself is the floor for both.
        assert!(population_stability_index(&base, &base) < 1e-9);
        assert_eq!(ks_statistic(&base, &base), 0.0);
    }
}

#[test]
fn pattern_full_match_implies_search_match() {
    let pattern = Pattern::compile(r"[A-Z]{2,3}-\d{2,4}").unwrap();
    let mut rng = Lcg(99);
    let alphabet: Vec<char> = "ABCXYZ-0123456789".chars().collect();
    for _ in 0..500 {
        let len = rng.below(10) as usize;
        let text: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len() as u64) as usize])
            .collect();
        if pattern.is_full_match(&text) {
            assert!(pattern.is_search_match(&text), "{}", text);
        }
    }
    assert!(pattern.is_full_match("ORD-1042"));
    assert!(!pattern.is_full_match("ORD-1"));
}

#[test]
fn fingerprints_are_stable_and_distinct() {
    let mut rng = Lcg(1234);
    let mut seen = std::collections::HashSet::new();
    for i in 0..200 {
        let value = format!("value-{}-{}", i, rng.next());
        let print = fingerprint(&value);
        assert_eq!(print, fingerprint(&value));
        assert_eq!(print.len(), 16);
        assert!(seen.insert(print));
    }
}

#[test]
fn quarantine_rows_are_sorted_and_unique() {
    let config = parse_config(&qualityledger::eval::sample_config_text()).unwrap();
    let planted = qualityledger::eval::defective_table();
    let outcome = run_check(&planted.table, &config);
    let rows: Vec<usize> = outcome.quarantine.iter().map(|e| e.row).collect();
    let mut sorted = rows.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(rows, sorted);
}
