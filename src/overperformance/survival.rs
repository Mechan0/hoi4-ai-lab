//! Time to first surrender, estimated from other opponents in other campaigns.
use super::Bout;

/// Restricted mean from the survival curve, truncating follow-up at one year.
fn restricted(mut observations: Vec<(i64, bool)>) -> Option<f64> {
    if observations.len() < 10 {
        return None;
    }
    observations.sort_unstable();
    let mut risk = observations.len();
    let mut last = 0;
    let mut survival = 1.;
    let mut area = 0.;
    for chunk in observations.chunk_by(|a, b| a.0 == b.0) {
        let day = chunk[0].0.clamp(0, 365);
        area += survival * (day - last) as f64;
        let failures = chunk.iter().filter(|x| x.1).count();
        survival *= 1. - failures as f64 / risk as f64;
        risk -= chunk.len();
        last = day;
        if day == 365 || survival == 0. {
            return Some(area);
        }
    }
    None
}

/// Stratify by the declarer's deployed IC relative to the defender.
pub(super) fn expected(wars: &[Bout], b: &Bout) -> Option<f64> {
    let band = |g: &Bout| {
        if g.selection[0] == 0. {
            return 3;
        }
        let x = g.selection[0] * g.selection[4];
        if x < -2f64.ln() {
            0
        } else if x > 2f64.ln() {
            2
        } else {
            1
        }
    };
    restricted(
        wars.iter()
            .filter(|g| {
                g.run != b.run
                    && g.tags != b.tags
                    && !(g.tags[0] == b.tags[1] && g.tags[1] == b.tags[0])
                    && band(g) == band(b)
            })
            .map(|g| (g.duration, g.event))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn censored_wars_stay_at_risk_until_last_seen() {
        let mut x = vec![(100, true); 5];
        x.extend([(200, false); 4]);
        x.push((400, false));
        assert_eq!(restricted(x), Some(232.5));
        assert_eq!(restricted(vec![(90, false); 20]), None);
    }
}
