// Only observations of one identified programme on one channel may contribute.
use serde_json::{Value, json};

fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let mid = values.len() / 2;
    (values[mid] + values[(values.len() - 1) / 2]) * 0.5
}

pub(crate) fn infer(ordered: &[i64], now: i64) -> Value {
    let mut starts = Vec::<i64>::new();
    for &time in ordered {
        if starts
            .last()
            .is_none_or(|&last| time.saturating_sub(last) > 1200)
        {
            starts.push(time);
        }
    }
    let mut gaps: Vec<_> = starts
        .windows(2)
        .map(|w| w[1].saturating_sub(w[0]) as f64)
        .filter(|g| *g >= 3600.)
        .collect();
    let insufficient = json!({"kind":"insufficient","count":starts.len()});
    if gaps.len() < 2 {
        return insufficient;
    }
    if gaps.iter().any(|&v| v < 5.5 * 86400.) {
        return json!({"kind":"frequent","interval":median(&mut gaps),"count":starts.len()});
    }
    let mut best: Option<(usize, f64, f64)> = None;
    let mut seen = std::collections::HashSet::new();
    for &period in &gaps {
        if !seen.insert(period as i64) {
            continue;
        }
        let mut direct = Vec::new();
        let mut error = 0.;
        let valid = gaps.iter().all(|&gap| {
            let n = (gap / period).round().max(1.);
            let delta = (gap - n * period).abs();
            if n == 1. {
                direct.push(gap);
            }
            error += delta;
            n <= 4. && delta <= (period * 0.15).max(28800.)
        });
        if !valid || direct.len() < 2 {
            continue;
        }
        let fitted = median(&mut direct);
        if starts[1..].iter().all(|&time| {
            let phase = time.saturating_sub(starts[0]) as f64;
            (phase - (phase / fitted).round().max(1.) * fitted).abs() <= (fitted * 0.15).max(36000.)
        }) && best
            .is_none_or(|(n, err, _)| direct.len() > n || (direct.len() == n && error < err))
        {
            best = Some((direct.len(), error, fitted));
        }
    }
    let Some((_, _, interval)) = best else {
        return insufficient;
    };
    let stale = now.saturating_sub(*starts.last().unwrap()) as f64 > interval * 2.25;
    json!({"kind":if stale{"stale"}else{"stable"},"interval":interval,"count":starts.len()})
}

#[test]
fn period_needs_repeated_direct_evidence_and_goes_stale() {
    let w = 7 * 86400;
    assert_eq!(infer(&[0, 1200, w], w)["kind"], "insufficient");
    assert_eq!(infer(&[0, w, 3 * w, 4 * w], 4 * w)["interval"], w as f64);
    assert_eq!(infer(&[0, w, 2 * w], 5 * w)["kind"], "stale");
    assert_eq!(infer(&[0, 3600, 7200], 7200)["kind"], "frequent");
    assert_eq!(infer(&[0, w, 3 * w], 3 * w)["kind"], "insufficient");
}
