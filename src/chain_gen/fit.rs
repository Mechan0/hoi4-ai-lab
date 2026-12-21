//! For `chains --fit` and `check`: whether starting and spawned divisions match a template.

use super::*;

/// Below this, a division has little in common with the template it is closest to.
const WEAK_FIT: f64 = 0.3;

/// The nation in a file name: `CES - Caesars Legion.txt`, `ASS_2275.txt` or
/// `Caesars Legion (CES) Focus.txt`.
fn tag_in_name(file: &str) -> Option<String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re =
        RE.get_or_init(|| Regex::new(r"^([A-Z][A-Z0-9]{2})[ _-]|\(([A-Z][A-Z0-9]{2})\)").unwrap());
    let c = re.captures(file)?;
    c.get(1).or(c.get(2)).map(|m| m.as_str().to_string())
}

/// For `chains --fit`: every chain in place at once, then each division nations start with or
/// get from a focus, event or decision, against the templates its nation could aim for. Reports
/// divisions that match nothing, match little, or land in another unit type's group.
pub fn fit() -> Result<(Vec<String>, bool)> {
    let chains = load()?;
    let config = crate::config::Config::load()?;
    let mut conflicts = Conflicts::load(&config.focuses())?;
    for chain in &chains {
        let made = expand(chain);
        install(&mut conflicts, chain, &made);
    }
    let fit = fit_in(&mut conflicts);
    let ok = fit.none.is_empty();
    Ok((fit.lines, ok))
}

/// What `fit_in` found.
pub struct Fit {
    /// The whole report.
    pub lines: Vec<String>,
    /// Divisions that match no template at all.
    pub none: Vec<String>,
    /// Divisions that land in another unit type's group.
    pub odd: Vec<String>,
}

/// Matches every starting and spawned division against the templates its nation could aim
/// for, with the groups as loaded.
pub fn fit_in(conflicts: &mut Conflicts) -> Fit {
    let mut none = Vec::new();
    let mut weak: Vec<(f64, String)> = Vec::new();
    let mut per_group: IndexMap<String, usize> = IndexMap::new();
    let mut labelled = Vec::new();
    let mut seen = HashSet::new();
    let mut spawned = 0;
    for d in conflicts.existing_divisions() {
        let division = Division::new(&d.division);
        if division.regiments.is_empty() {
            continue;
        }
        let tag = d.tag.clone().or_else(|| tag_in_name(&d.file));
        let name = d
            .division
            .get("name")
            .unwrap_or("")
            .trim_matches('"')
            .to_string();
        let label = format!("{} {name} ({})", tag.as_deref().unwrap_or("?"), d.file);
        if !seen.insert(label.clone()) {
            continue;
        }
        if d.tag.is_none() {
            spawned += 1;
        }
        let mut best: Option<(f64, (usize, usize))> = None;
        for id in conflicts.targets_for(tag.as_deref()) {
            // with no nation known, a group only some nations may use can't be the match.
            if tag.is_none() && !conflicts.groups[id.0].available.is_empty() {
                continue;
            }
            let score = match_score(&division, &conflicts.target(id).division);
            if best.map_or(true, |(s, _)| score > s) {
                best = Some((score, id));
            }
        }
        match best {
            Some((score, id)) if score > 0.0 => {
                let group = &conflicts.groups[id.0];
                *per_group.entry(group.name.clone()).or_insert(0) += 1;
                if score < WEAK_FIT {
                    weak.push((
                        score,
                        format!(
                            "{label} at {} to {} ({})",
                            percent(score),
                            conflicts.target(id).name,
                            group.name
                        ),
                    ));
                }
            }
            _ => none.push(format!("{label}: {}", describe_units(&division))),
        }
        labelled.push((label, tag, division));
    }
    let odd = odd_matches(conflicts, &labelled);
    weak.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = vec![
        format!(
            "{} divisions: {} that nations start with, {} that focuses, events and decisions create",
            labelled.len(),
            labelled.len() - spawned,
            spawned
        ),
        "Each is matched against the templates its nation could aim for, with every chain in place.".into(),
        String::new(),
        "Where they land:".into(),
    ];
    let mut groups: Vec<_> = per_group.into_iter().collect();
    groups.sort_by(|a, b| b.1.cmp(&a.1));
    for (g, n) in &groups {
        out.push(format!("   {n:4} {g}"));
    }
    out.push(String::new());
    out.push(format!("{} match no template at all (0%):", none.len()));
    out.extend(none.iter().map(|l| format!("   {l}")));
    out.push(String::new());
    out.push(format!(
        "{} land in another unit type's group, though one for their own exists:",
        odd.len()
    ));
    out.extend(odd.iter().map(|l| format!("   {l}")));
    out.push(String::new());
    out.push(format!(
        "{} match less than {}:",
        weak.len(),
        percent(WEAK_FIT)
    ));
    out.extend(weak.iter().map(|(_, l)| format!("   {l}")));
    Fit {
        lines: out,
        none,
        odd,
    }
}
