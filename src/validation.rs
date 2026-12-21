//! Evaluate prewar strength against observed bilateral outcomes.

mod cache;
pub(crate) mod strategy;

use crate::cost::Costs;
use crate::encounters::{day, score, Force};
use crate::pdx::{Failure, Result};
use crate::run::runs_in;
use crate::save::Save;
use crate::version::version_name;
use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

type Key = (String, String, i64);

/// How far back to look for how fast an army was getting stronger, and the least gap to use.
const UPGRADE_DAYS: i64 = 182;
const UPGRADE_MIN_DAYS: i64 = 90;

#[derive(Clone, Copy)]
struct Army {
    training_men: f64,
    available: f64,
    output: Option<f64>,
    industry: [f64; 6],
    force: Force,
    divisions: usize,
    powers: [Option<crate::field::Power>; 4],
    /// Mean experience of its divisions, mean organisation as a share of their full organisation
    /// with technology, doctrine and national spirits,
    /// the shares of the equipment and manpower its divisions need that they have, mean supply as a
    /// share of the most each division can hold, and how full its divisions' fuel was.
    condition: [Option<f64>; 6],
}

/// What [`Army::condition`] holds for one nation.
fn condition(n: &crate::save::SavedNation, full: Option<crate::field::Power>) -> [Option<f64>; 6] {
    let r = &n.readiness;
    let mean = |values: Vec<f64>| {
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    };
    let experience = mean(r.fielded.iter().filter_map(|f| f.experience).collect());
    let organisation = full.filter(|p| p.org > 0.).and_then(|p| {
        Some(mean(r.fielded.iter().filter_map(|f| f.organisation).collect())? / p.org)
    });
    let filled =
        |have: f64, need: f64| (have.is_finite() && need > 0.).then(|| (have / need).min(1.));
    // a division's full fuel isn't in the save, so it is taken as the most any division of the
    // same template holds, as divisions out of combat sit full
    let mut tank: std::collections::HashMap<i64, f64> = std::collections::HashMap::new();
    for f in &r.fielded {
        if let Some(fuel) = f.fuel {
            let most = tank.entry(f.template.id).or_default();
            *most = most.max(fuel);
        }
    }
    let fuel = mean(
        r.fielded
            .iter()
            .filter_map(|f| Some(f.fuel? / tank.get(&f.template.id).filter(|m| **m > 0.)?))
            .collect(),
    );
    [
        experience,
        organisation,
        filled(r.gear, r.need),
        filled(r.men, r.required),
        mean(r.fielded.iter().filter_map(|f| f.supply).collect()),
        fuel,
    ]
}

#[derive(Default)]
struct Snapshot {
    air: BTreeMap<String, strategy::Air>,
    air_battles: BTreeMap<String, Vec<crate::save::AirBattle>>,
    board: crate::operations::Board,
    armies: BTreeMap<String, Army>,
    rosters: BTreeMap<String, Vec<crate::stats::DivisionStats>>,
    unit_ids: BTreeMap<String, Vec<String>>,
    active_foes: BTreeMap<String, Vec<String>>,
    dates: BTreeMap<String, Vec<i64>>,
    wars: BTreeMap<Key, Observation>,
    focus: BTreeMap<String, String>,
    lines: BTreeMap<String, String>,
    borders: std::collections::HashMap<(String, String), crate::fronts::Border>,
    near_units: std::collections::HashMap<(String, String), std::collections::HashSet<String>>,
    planes: BTreeMap<String, [f64; 2]>,
    /// Each nation's battalion types with their share of its front-line width and of its deployed
    /// IC, most width first.
    mix: BTreeMap<String, Vec<(String, f64, f64)>>,
    kinds: BTreeMap<String, String>,
    /// The faction each nation is in, by its place in the save's list of factions.
    faction: BTreeMap<String, usize>,
}

static KINDS: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
/// The flags in gfx/flags/medium, by file name without .tga.
static FLAG_FILES: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
/// How many saves showed each nation with each flag, by tag and then flag file name.
static FLAGS_SEEN: std::sync::Mutex<BTreeMap<String, BTreeMap<String, usize>>> =
    std::sync::Mutex::new(BTreeMap::new());

/// The flag file the game would show for a nation: its cosmetic tag's or its own, with the
/// ruling party's variant first.
fn flag_of(n: &crate::save::SavedNation) -> Option<String> {
    let files = FLAG_FILES.get()?;
    let base = n.cosmetic.as_deref().unwrap_or(&n.tag);
    let party = n.ruling.as_deref().unwrap_or_default();
    [
        format!("{base}_{party}"),
        base.to_string(),
        format!("{}_{party}", n.tag),
        n.tag.clone(),
    ]
    .into_iter()
    .find(|f| files.contains(f))
}

/// Each nation's flag file, the one most of its saves showed, as names are its most common one.
pub fn common_flags() -> BTreeMap<String, String> {
    FLAGS_SEEN
        .lock()
        .map(|seen| {
            seen.iter()
                .filter_map(|(tag, files)| {
                    let (file, _) = files
                        .iter()
                        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))?;
                    Some((tag.clone(), file.clone()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Folds each kind of nation that only one nation was into a kind more nations shared. Its kind
/// flags are kept from the most specific, the one fewest nations had, such as ghoul over settler,
/// and the longest such run that another nation also was is used, or else the most specific alone.
fn fold_kinds(bouts: &mut [crate::overperformance::Bout]) {
    let mut nations: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for b in bouts.iter() {
        for (tag, kind) in b.tags.iter().zip(&b.kinds) {
            nations.entry(kind.clone()).or_default().insert(tag.clone());
        }
    }
    let order: Vec<&str> = KINDS
        .get()
        .into_iter()
        .flatten()
        .map(|(t, _)| t.as_str())
        .collect();
    let mut carrying: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (kind, tags) in &nations {
        for flag in kind.split('+') {
            carrying
                .entry(flag)
                .or_default()
                .extend(tags.iter().map(String::as_str));
        }
    }
    let joined = |flags: &[&str]| -> String {
        let mut sorted = flags.to_vec();
        sorted.sort_by_key(|f| order.iter().position(|o| o == f));
        sorted.join("+")
    };
    let folded: BTreeMap<String, String> = nations
        .iter()
        .filter(|(kind, tags)| tags.len() == 1 && kind.contains('+'))
        .map(|(kind, _)| {
            let mut flags: Vec<&str> = kind.split('+').collect();
            flags.sort_by_key(|f| {
                (
                    carrying.get(f).map_or(0, BTreeSet::len),
                    order.iter().position(|o| o == f),
                )
            });
            let into = (1..flags.len())
                .rev()
                .map(|n| joined(&flags[..n]))
                .find(|k| nations.get(k).is_some_and(|t| t.len() > 1))
                .unwrap_or_else(|| flags[0].to_string());
            (kind.clone(), into)
        })
        .collect();
    for b in bouts.iter_mut() {
        for kind in &mut b.kinds {
            if let Some(into) = folded.get(kind) {
                *kind = into.clone();
            }
        }
    }
}

fn load_flag_files() {
    let files = std::fs::read_dir(crate::files::in_mod(&["gfx", "flags", "medium"]))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.strip_suffix(".tga").map(str::to_string)
        })
        .collect();
    let _ = FLAG_FILES.set(files);
}

/// The kinds of nation, as (trigger, flag): each trigger in `country_triggers.txt` that does
/// nothing but test one country flag, such as `is_raider_nation`.
/// Country triggers that check one flag but don't describe what kind of nation it is, so they
/// are left out of the nation kinds.
const NOT_KINDS: &[&str] = &["is_blacklisted_followers_nation"];

fn load_kinds() -> Result<()> {
    let file = crate::files::in_mod(&["common", "scripted_triggers", "country_triggers.txt"]);
    let block = crate::pdx::parse(&file, None)?;
    let kinds = block
        .nodes
        .iter()
        .filter(|node| !NOT_KINDS.contains(&node.key.as_str()))
        .filter_map(|node| {
            let body = node.as_block()?;
            let nodes = body.walk();
            let flags: Vec<&str> = nodes
                .iter()
                .filter(|n| n.key == "has_country_flag")
                .filter_map(|n| n.as_text())
                .collect();
            let only_flag = nodes.iter().all(|n| {
                matches!(
                    n.key.as_str(),
                    "has_country_flag" | "custom_trigger_tooltip" | "tooltip"
                )
            });
            (flags.len() == 1 && only_flag).then(|| (node.key.clone(), flags[0].to_string()))
        })
        .collect();
    let _ = KINDS.set(kinds);
    Ok(())
}

/// A nation's battalion types with their share of its front-line width and of the IC deployed in
/// its divisions. The IC is each division's equipment as held, at each version's cost, split
/// between the battalions and support companies that need that equipment by how much of it each
/// needs.
fn composition(n: &crate::save::SavedNation, game: &crate::game::Game) -> Vec<(String, f64, f64)> {
    let width = |unit: &str| {
        game.units
            .get(unit)
            .and_then(|u| u.get("combat_width")?.parse::<f64>().ok())
            .unwrap_or(0.)
    };
    let costs = Costs::get();
    let mut totals: BTreeMap<String, [f64; 2]> = BTreeMap::new();
    for f in &n.readiness.fielded {
        let units = &f.template.division.units;
        for (u, count) in units {
            totals.entry(u.clone()).or_default()[0] += width(u) * count;
        }
        for (kind, version, held) in &f.gear {
            let ic = costs.version_ic(kind, version) * held;
            let users: Vec<(&String, f64)> = units
                .iter()
                .filter_map(|(u, count)| {
                    let need = costs.needs_of(u)?.get(kind)? * count;
                    (need > 0.).then_some((u, need))
                })
                .collect();
            let need: f64 = users.iter().map(|u| u.1).sum();
            for (u, share) in users {
                totals.entry(u.clone()).or_default()[1] += ic * share / need;
            }
        }
    }
    let (w, ic) = totals
        .values()
        .fold((0., 0.), |(w, ic), t| (w + t[0], ic + t[1]));
    let mut out: Vec<_> = totals
        .into_iter()
        .map(|(u, t)| {
            (
                u,
                if w > 0. { t[0] / w } else { 0. },
                if ic > 0. { t[1] / ic } else { 0. },
            )
        })
        .filter(|p| p.1 > 0. || p.2 > 0.)
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.total_cmp(&a.2)));
    out
}

struct Observation {
    air_scores: [Option<f64>; 2],
    losses: Option<(u64, u64)>,
    attacker: Option<bool>,
    single: bool,
    equipment_damage: Option<(f64, f64)>,
    captured: Option<(usize, usize)>,
}

impl Snapshot {
    /// A month-by-month point for two coalitions: the day, each side's deployed IC, then the
    /// casualties, equipment damage and provinces each took from the other across every war
    /// between their members, counted from the save before this war.
    fn coalition_point(&self, sides: &[Vec<String>; 2], before: &Snapshot, day: f64) -> [f64; 9] {
        let deployed = |tags: &[String]| -> f64 {
            tags.iter()
                .filter_map(|t| self.rosters.get(t))
                .flat_map(|units| units.iter().map(|u| u.ic))
                .sum()
        };
        let mut point = [
            day,
            deployed(&sides[0]),
            deployed(&sides[1]),
            0.,
            0.,
            0.,
            0.,
            0.,
            0.,
        ];
        let values = |o: &Observation| {
            let (lost, inflicted) = o.losses.unwrap_or_default();
            let (dealt, taken) = o.equipment_damage.unwrap_or_default();
            let (took, gave) = o.captured.unwrap_or_default();
            [
                inflicted as f64,
                lost as f64,
                dealt,
                taken,
                took as f64,
                gave as f64,
            ]
        };
        for (key, o) in &self.wars {
            let flip = if sides[0].contains(&key.0) && sides[1].contains(&key.1) {
                false
            } else if sides[1].contains(&key.0) && sides[0].contains(&key.1) {
                true
            } else {
                continue;
            };
            let now = values(o);
            let then = before.wars.get(key).map_or([0.; 6], values);
            for pair in 0..3 {
                let (mine, theirs) = (2 * pair, 2 * pair + 1);
                let (a, b) = if flip { (theirs, mine) } else { (mine, theirs) };
                point[3 + mine] += (now[a] - then[a]).max(0.);
                point[3 + theirs] += (now[b] - then[b]).max(0.);
            }
        }
        point
    }

    /// The sustainability measures of a coalition added up, with field equipment filled
    /// weighted by deployed IC. Depletion is filled in later.
    fn coalition_sustain(&self, tags: &[String]) -> [Option<f64>; 9] {
        let armies: Vec<(&Army, f64)> = tags
            .iter()
            .filter_map(|t| {
                let ic = self
                    .rosters
                    .get(t)
                    .map_or(0., |units| units.iter().map(|u| u.ic).sum());
                Some((self.armies.get(t)?, ic))
            })
            .collect();
        if armies.is_empty() {
            return [None; 9];
        }
        let sum = |f: &dyn Fn(&Army) -> Option<f64>| -> Option<f64> {
            armies.iter().map(|(a, _)| f(a)).sum()
        };
        let weight: f64 = armies.iter().map(|(_, ic)| ic).sum();
        let filled = (weight > 0.)
            .then(|| {
                armies
                    .iter()
                    .map(|(a, ic)| a.condition[2].map(|v| v * 100. * ic))
                    .sum::<Option<f64>>()
                    .map(|v| v / weight)
            })
            .flatten();
        [
            filled,
            sum(&|a| Some(a.available)),
            sum(&|a| Some(a.industry[3].exp_m1())),
            sum(&|a| a.output),
            None,
            None,
            None,
            sum(&|a| Some(a.training_men)),
            sum(&|a| a.force.men.is_finite().then_some(a.force.men)),
        ]
    }

    fn read(save: &Save, model: &crate::field::Model, frontage: &crate::fronts::Frontage) -> Self {
        let mut out = Self {
            board: crate::operations::Board::read(save),
            faction: save
                .factions
                .iter()
                .enumerate()
                .flat_map(|(i, members)| members.iter().map(move |m| (m.clone(), i)))
                .collect(),
            ..Default::default()
        };
        let types = Costs::get().archetypes();
        for n in save.nations.values() {
            let mut planes = [0.; 2];
            for (role, count) in &n.planes {
                planes[usize::from(!(role.contains("fighter") || role.contains("interceptor")))] +=
                    count;
            }
            out.planes.insert(n.tag.clone(), planes);
            out.air
                .insert(n.tag.clone(), strategy::Air::read(n, model.game()));
            if !n.air_battles.is_empty() {
                out.air_battles.insert(n.tag.clone(), n.air_battles.clone());
            }
            if let (Some(flag), Ok(mut seen)) = (flag_of(n), FLAGS_SEEN.lock()) {
                *seen
                    .entry(n.tag.clone())
                    .or_default()
                    .entry(flag)
                    .or_default() += 1;
            }
            out.kinds.insert(n.tag.clone(), {
                let kinds: Vec<&str> = KINDS
                    .get()
                    .into_iter()
                    .flatten()
                    .filter(|(_, flag)| n.flags.contains(flag))
                    .map(|(trigger, _)| trigger.as_str())
                    .collect();
                if kinds.is_empty() {
                    "no kind flag".to_string()
                } else {
                    kinds.join("+")
                }
            });
            out.active_foes.insert(
                n.tag.clone(),
                n.opponents.iter().map(|(t, _)| t.clone()).collect(),
            );
            let (full, units) = model.roster_with_power(n);
            if !units.is_empty() {
                out.unit_ids.insert(
                    n.tag.clone(),
                    n.readiness
                        .fielded
                        .iter()
                        .map(|f| f.identity.clone())
                        .collect(),
                );
                out.rosters.insert(n.tag.clone(), units);
            }
            out.mix.insert(n.tag.clone(), composition(n, model.game()));
            let powers: [Option<crate::field::Power>; 4] =
                std::array::from_fn(|i| if i == 3 { full } else { model.estimate(n, i) });
            out.armies.insert(
                n.tag.clone(),
                Army {
                    training_men: n.training_men,
                    available: n.economy.assets.available,
                    output: {
                        let lines = &n.economy.efficiencies;
                        (!lines.is_empty())
                            .then(|| 30. * Costs::get().daily_ic(lines.values().map(|l| l.2).sum()))
                    },
                    industry: {
                        let e = &n.economy;
                        let stock = e
                            .inventory
                            .iter()
                            .filter_map(|(name, count)| {
                                Some(
                                    count
                                        * Costs::get().version_ic(types.get(name.as_str())?, name),
                                )
                            })
                            .sum::<f64>();
                        let effective = e.efficiencies.values().map(|v| v.2).sum::<f64>();
                        [
                            e.assets.healthy_civ,
                            e.assets.healthy_mil,
                            e.assets.available,
                            stock,
                            effective,
                            e.construction,
                        ]
                        .map(|x| x.max(0.).ln_1p())
                    },
                    force: Force::read(n),
                    divisions: n.size(),
                    powers,
                    condition: condition(n, powers[3]),
                },
            );
            let mut focus: Vec<&str> = n
                .flags
                .iter()
                .filter_map(|f| f.strip_prefix("ai_army_focus_"))
                .collect();
            focus.sort();
            out.focus.insert(
                n.tag.clone(),
                if focus.is_empty() {
                    "no army type".to_string()
                } else {
                    focus.join("+")
                },
            );
            let mut lines: Vec<&str> = n
                .flags
                .iter()
                .filter_map(|f| f.strip_prefix("ai_infantry_line_"))
                .collect();
            lines.sort();
            out.lines.insert(
                n.tag.clone(),
                if lines.is_empty() {
                    "no infantry line".to_string()
                } else {
                    lines.join("+")
                },
            );
            out.dates.insert(
                n.tag.clone(),
                [&n.capitulation_date, &n.last_surrender]
                    .into_iter()
                    .filter_map(|v| day(v.as_deref()?))
                    .collect(),
            );
            for (enemy, r) in &n.relations {
                if enemy <= &n.tag {
                    continue;
                }
                let Some(start) = day(&r.start) else { continue };
                let attacker = n
                    .opponents
                    .iter()
                    .find(|(t, _)| t == enemy)
                    .and_then(|(_, a)| *a);
                let single = n.opponents.len() == 1
                    && save
                        .nations
                        .get(enemy)
                        .is_some_and(|o| o.opponents.len() == 1);
                out.wars.insert(
                    (n.tag.clone(), enemy.clone(), start),
                    Observation {
                        air_scores: r.air_scores,
                        losses: r.lost.zip(r.inflicted),
                        attacker,
                        single,
                        equipment_damage: r.equipment_damage,
                        captured: r.captured,
                    },
                );
            }
        }
        (out.borders, out.near_units) = frontage.borders_and_units(save, model, &out.rosters);
        out
    }
}

/// One casualty exchange per matchup, from the instigator's perspective when known.
#[derive(serde::Serialize, serde::Deserialize)]
struct Trade {
    predicted: [f64; 6],
    actual: f64,
    fresh: bool,
    single: bool,
}

fn summarize(label: &str, trades: &[Trade], include: impl Fn(&Trade) -> bool) {
    let rows: Vec<_> = trades.iter().filter(|t| include(t)).collect();
    if rows.is_empty() {
        return;
    }
    let n = rows.len() as f64;
    let decisive = rows.iter().filter(|t| t.actual != 0.5).count();
    println!(
        "  MP share {label} n={} ({decisive} decisive), MAE pp / Pearson r / direction %",
        rows.len()
    );
    for (i, name) in [
        "parity",
        "mils",
        "pressure",
        "pressure x mils",
        "sim width",
        "sim roster",
    ]
    .iter()
    .enumerate()
    {
        let mean = rows.iter().map(|t| t.predicted[i]).sum::<f64>() / n;
        let observed = rows.iter().map(|t| t.actual).sum::<f64>() / n;
        let (mut mae, mut xx, mut yy, mut xy, mut wins) = (0., 0., 0., 0., 0.);
        for t in &rows {
            let (x, y) = (t.predicted[i] - mean, t.actual - observed);
            xx += x * x;
            yy += y * y;
            xy += x * y;
            mae += (t.predicted[i] - t.actual).abs();
            if t.actual != 0.5 {
                let d = t.predicted[i] - 0.5;
                if d.abs() < 1e-10 {
                    wins += 0.5;
                } else if d * (t.actual - 0.5) > 0. {
                    wins += 1.;
                }
            }
        }
        let corr = if xx * yy > 1e-20 {
            format!("{:.3}", xy / (xx * yy).sqrt())
        } else {
            "n/a".to_string()
        };
        let accuracy = if decisive > 0 {
            format!("{:.1}", 100. * wins / decisive as f64)
        } else {
            "n/a".to_string()
        };
        println!("    {name:<16} {:.2} / {corr} / {accuracy}", 100. * mae / n);
    }
}

const N: usize = 11;
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Results {
    count: usize,
    points: [f64; N],
}

impl Results {
    fn record(&mut self, guess: [Ordering; N], outcome: Ordering) {
        if outcome == Ordering::Equal {
            return;
        }
        self.count += 1;
        for (sum, p) in self.points.iter_mut().zip(guess) {
            *sum += if p == Ordering::Equal {
                0.5
            } else if p == outcome {
                1.
            } else {
                0.
            };
        }
    }
    fn print(&self, label: &str) {
        print!("  {label:<23} n={:4}", self.count);
        if self.count > 0 {
            for p in self.points {
                print!("  {:6.1}%", 100. * p / self.count as f64);
            }
        }
        println!();
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Report {
    air_samples: [[f64; 7]; 5],
    nations: BTreeMap<i64, String>,
    months: crate::depletion::Months,
    flags: BTreeMap<String, BTreeMap<String, usize>>,
    sequences: Vec<crate::operations::Row>,
    later: Vec<crate::operations::Row>,
    seen: usize,
    scored: usize,
    unfought: usize,
    exchange: Results,
    fresh: Results,
    surrender: Results,
    isolated: Results,
    close: Results,
    trades: Vec<Trade>,
    diagnostic: Vec<crate::operations::Row>,
    bouts: Vec<crate::overperformance::Bout>,
}

fn predict(
    model: &crate::field::Model,
    a: Army,
    b: Army,
    attacker: Option<bool>,
) -> Option<[Ordering; N]> {
    let relative = score(b.force, a.force)?;
    let mut combat = [Ordering::Equal; 5];
    for (i, direction) in combat.iter_mut().enumerate() {
        let x = a.powers[i.min(3)]?;
        let y = b.powers[i.min(3)]?;
        let mut left = model.pressure(x, y);
        let mut right = model.pressure(y, x);
        if i == 4 {
            left *= a.force.mils;
            right *= b.force.mils;
        }
        *direction = left.total_cmp(&right);
    }
    Some([
        relative.total_cmp(&100.),
        a.force.men.total_cmp(&b.force.men),
        a.force.mils.total_cmp(&b.force.mils),
        a.divisions.cmp(&b.divisions),
        match attacker {
            Some(true) => Ordering::Greater,
            Some(false) => Ordering::Less,
            None => Ordering::Equal,
        },
        combat[0],
        combat[1],
        combat[2],
        combat[3],
        combat[4],
        (model.pressure(a.powers[0]?, b.powers[0]?) * a.force.mils)
            .total_cmp(&(model.pressure(b.powers[0]?, a.powers[0]?) * b.force.mils)),
    ])
}

/// Relative protection and the burden of attacking across a difficult border.
fn terrain_terms(
    x: &crate::fronts::Border,
    y: &crate::fronts::Border,
    started: f64,
) -> Option<[f64; 2]> {
    let mean = |b: &crate::fronts::Border| {
        (b.terrain_count > 0 && b.terrain_count == b.provinces)
            .then(|| b.protection / b.terrain_count as f64)
    };
    let (a, b) = (mean(x)?, mean(y)?);
    Some([a - b, started * (a + b) * 0.5])
}

/// The least equipment damage, both sides together, for a war to count towards equipment
/// damage per IC: below it, a few lost units swing the share.
const PER_IC_DAMAGE: f64 = 100.;
/// The least equipment damage, both sides together, as a share of both sides' deployed IC.
const PER_IC_SHARE: f64 = 0.005;

/// One war for the overperformance report, from the first nation's side, as it was at the last
/// checkpoint where the war was still on.
#[allow(clippy::too_many_arguments)]
fn bout(
    model: &crate::field::Model,
    k: &Key,
    a: &Army,
    b: &Army,
    obs: &Observation,
    pre: &Snapshot,
    first: &Snapshot,
    last: &Snapshot,
    sim_shares: Option<[f64; 2]>,
    sim_detail: (
        Option<crate::matchups::SimDetail>,
        Option<crate::matchups::SimDetail>,
    ),
    other_load: [(usize, f64, f64, f64); 2],
    growth: Option<f64>,
    ended: Option<i64>,
    surrendered: Option<f64>,
    single: bool,
    fresh: bool,
    seen: &[&Observation],
    deployed_ic: Option<(f64, f64)>,
) -> crate::overperformance::Bout {
    let ratio = |x: f64, y: f64| {
        let r = (x / y).ln();
        if r.is_finite() {
            r
        } else {
            0.
        }
    };
    let share = |x: f64, y: f64| (x + y > 0.).then(|| x / (x + y));
    let logit = |p: f64| {
        let p = p.clamp(0.01, 0.99);
        (p / (1. - p)).ln()
    };
    let border = |x: &str, y: &str| {
        pre.borders
            .get(&(x.to_string(), y.to_string()))
            .filter(|b| b.provinces > 0)
    };
    let fronts = border(&k.0, &k.1).zip(border(&k.1, &k.0));
    let deployed = |t: &str| {
        pre.rosters
            .get(t)
            .map(|units| units.iter().map(|d| d.ic).sum::<f64>())
            .filter(|ic| *ic > 0.)
    };
    let side = |own: &str, enemy: &str| -> Vec<String> {
        let mut members = vec![own.to_string()];
        for (n, foes) in &first.active_foes {
            if n != own && n != enemy && foes.iter().any(|f| f == enemy) {
                members.push(n.clone());
            }
        }
        members
    };
    let (side_a, side_b) = (side(&k.0, &k.1), side(&k.1, &k.0));
    let sum = |members: &[String], of: &dyn Fn(&str) -> Option<f64>| {
        members.iter().filter_map(|m| of(m)).sum::<f64>()
    };
    let coalition: [&dyn Fn(&str) -> Option<f64>; 3] = [
        &|t| pre.armies.get(t).map(|x| x.divisions as f64),
        &|t| pre.armies.get(t).map(|x| x.force.men),
        &deployed,
    ];
    let group_share = |t: &str, group: &str| {
        pre.mix.get(t).map(|m| {
            m.iter()
                .filter(|(u, _, _)| crate::chains::group_of(u) == group)
                .map(|p| p.1)
                .sum::<f64>()
        })
    };
    let quality = std::array::from_fn(|i| {
        if i >= crate::overperformance::Q - crate::overperformance::MIX {
            let group = crate::overperformance::battalion_groups()
                .get(i - (crate::overperformance::Q - crate::overperformance::MIX))?;
            let (x, y) = (group_share(&k.0, group)?, group_share(&k.1, group)?);
            return (x + y > 0.).then_some(x - y);
        }
        if i >= 20 {
            let of = |t: &str| pre.planes.get(t).map(|p| p[i - 20]);
            let (x, y) = (sum(&side_a, &of), sum(&side_b, &of));
            return Some(x.ln_1p() - y.ln_1p());
        }
        if i >= 17 {
            let (x, y) = (
                sum(&side_a, coalition[i - 17]),
                sum(&side_b, coalition[i - 17]),
            );
            let r = (x / y).ln();
            return (x > 0. && y > 0. && r.is_finite()).then_some(r);
        }
        if i == 4 {
            return sim_shares.map(|s| logit(s[1]));
        }
        if i == 11 {
            return sim_shares.map(|s| logit(s[0]));
        }
        if i == 12 {
            return fronts.map(|(x, y)| {
                x.divisions as f64 / x.provinces as f64 - y.divisions as f64 / y.provinces as f64
            });
        }
        if i == 13 {
            return fronts.map(|(x, y)| {
                y.outnumbered as f64 / y.provinces as f64
                    - x.outnumbered as f64 / x.provinces as f64
            });
        }
        if i == 15 {
            return fronts.map(|(x, y)| {
                y.empty as f64 / y.provinces as f64 - x.empty as f64 / x.provinces as f64
            });
        }
        if i == 16 {
            return fronts.map(|(x, y)| ratio(y.provinces as f64, x.provinces as f64));
        }
        if i == 14 {
            return growth;
        }
        if i == 5 {
            return Some(a.condition[0]? - b.condition[0]?);
        }
        if i > 5 {
            let r = (a.condition[i - 5]? / b.condition[i - 5]?).ln();
            return r.is_finite().then_some(r);
        }
        let (x, y) = (a.powers[i]?, b.powers[i]?);
        let r = (model.pressure(x, y) / model.pressure(y, x)).ln();
        r.is_finite().then_some(r)
    });
    let started = match obs.attacker {
        Some(true) => 1.,
        Some(false) => -1.,
        None => 0.,
    };
    let terrain = fronts.and_then(|(x, y)| terrain_terms(x, y, started));
    let per_man = obs.losses.and_then(|(own, enemy)| {
        (a.force.men > 0. && b.force.men > 0.)
            .then(|| share(enemy as f64 / a.force.men, own as f64 / b.force.men))?
    });
    let focus = |t: &str| pre.focus.get(t).cloned().unwrap_or_default();
    let line = |t: &str| pre.lines.get(t).cloned().unwrap_or_default();
    let (ic_a, ic_b) = (deployed(&k.0), deployed(&k.1));
    let per_ic = obs
        .equipment_damage
        .zip(deployed_ic)
        .filter(|&((d, t), (x, y))| d + t >= PER_IC_DAMAGE && d + t >= PER_IC_SHARE * (x + y))
        .and_then(|((d, t), (x, y))| share(d / x, t / y));
    let dealt = |o: &Observation| o.losses.map(|(own, enemy)| (enemy as f64, own as f64));
    // the running totals up to the first save with half of the war's, and the rest
    let halves = |total: &dyn Fn(&Observation) -> Option<(f64, f64)>, by: (f64, f64)| {
        let (x, y) = total(obs)?;
        let mid = seen
            .iter()
            .filter_map(|o| total(o))
            .find(|(a, b)| 2. * (a + b) >= x + y)?;
        let (x2, y2) = (x - mid.0, y - mid.1);
        let first = (mid.0 / by.0, mid.1 / by.1);
        let second = (x2 / by.0, y2 / by.1);
        Some([
            (share(first.0, first.1)?, mid.0 + mid.1),
            (share(second.0, second.1)?, x2 + y2),
        ])
    };
    let damage_total = |o: &Observation| o.equipment_damage;
    let men = (a.force.men > 0. && b.force.men > 0.).then_some((a.force.men, b.force.men));
    let halves = [
        halves(&damage_total, (1., 1.)),
        ic_a.zip(ic_b).and_then(|by| halves(&damage_total, by)),
        halves(&dealt, (1., 1.)),
        men.and_then(|by| halves(&dealt, by)),
        None,
        None,
        None,
    ];
    let damage = obs.equipment_damage.map(|(d, t)| d + t);
    let casualties = obs.losses.map(|(own, enemy)| (own + enemy) as f64);
    let prewar = [
        pre.front(&k.0, &k.1, pre, None),
        pre.front(&k.1, &k.0, pre, None),
    ];
    let air = strategy::features(prewar);
    crate::overperformance::Bout {
        run: 0,
        tags: [k.0.clone(), k.1.clone()],
        armies: [&k.0, &k.1].map(|t| {
            pre.mix
                .get(t)
                .and_then(|m| m.iter().find(|p| p.1 > 0.))
                .map_or("no divisions".to_string(), |p| p.0.clone())
        }),
        plans: [focus(&k.0), focus(&k.1)],
        kinds: [&k.0, &k.1].map(|t| pre.kinds.get(t).cloned().unwrap_or_default()),
        mix: [&k.0, &k.1].map(|t| pre.mix.get(t).cloned().unwrap_or_default()),
        lines: [line(&k.0), line(&k.1)],
        year: k.2 / 365,
        divisions: [a.divisions, b.divisions],
        ended,
        duration: 0,
        event: false,
        terrain_known: terrain.is_some(),
        industry: std::array::from_fn(|j| a.industry[j] - b.industry[j]),
        sizes: [(a, &k.0), (b, &k.1)].map(|(x, t)| {
            let planes = pre.planes.get(t).copied().unwrap_or_default();
            [
                x.industry[0].exp_m1(),
                x.industry[1].exp_m1(),
                x.force.men,
                x.divisions as f64,
                deployed(t).unwrap_or(0.),
                planes[0],
                planes[1],
            ]
        }),
        selection: [
            started,
            ratio(a.force.men, b.force.men),
            ratio(a.force.mils, b.force.mils),
            ratio(a.divisions as f64, b.divisions as f64),
            ic_a.zip(ic_b).map_or(0., |(x, y)| ratio(x, y)),
            terrain.unwrap_or_default()[0],
            terrain.unwrap_or_default()[1],
        ],
        context: {
            let has_border = if fronts.is_some() { 1. } else { 0. };
            let [(cnt_a, od_a, om_a, oic_a), (cnt_b, od_b, om_b, oic_b)] = other_load;
            let (da, db) = ((a.divisions as f64).max(0.5), (b.divisions as f64).max(0.5));
            let eff_da = da * (db / (db + od_a));
            let eff_db = db * (da / (da + od_b));
            let prorated_divs = ratio(eff_da, eff_db);
            let (ica, icb) = (ic_a.unwrap_or(1.).max(1.), ic_b.unwrap_or(1.).max(1.));
            let eff_ica = ica * (icb / (icb + oic_a));
            let eff_icb = icb * (ica / (ica + oic_b));
            let prorated_ic = if ic_a.is_some() && ic_b.is_some() {
                ratio(eff_ica, eff_icb)
            } else {
                prorated_divs
            };
            let (ma, mb) = (a.force.men.max(1.), b.force.men.max(1.));
            let eff_ma = ma * (mb / (mb + om_a));
            let eff_mb = mb * (ma / (ma + om_b));
            let prorated_men = ratio(eff_ma, eff_mb);
            let distract = (oic_b / icb).ln_1p() - (oic_a / ica).ln_1p();
            let other_fronts = (cnt_b as f64).ln_1p() - (cnt_a as f64).ln_1p();
            let raw_ic = ic_a.zip(ic_b).map_or(0., |(x, y)| ratio(x, y));
            let (global_sim, local_sim) = sim_detail;
            let chosen_sim = local_sim.or(global_sim);
            let sim_ic = chosen_sim.map_or(0., |d| 0.5 * (logit(d.ic_roster) + logit(d.ic_width)));
            let sim_win = chosen_sim.map_or(0., |d| logit(d.win_roster));
            let local_mp =
                chosen_sim.map_or(0., |d| 0.5 * (logit(d.mp_roster) + logit(d.mp_width)));
            let armor_adv = a.powers[3]
                .zip(b.powers[3])
                .map_or(0., |(pa, pb)| model.armor_edge(pa, pb));
            [
                started * has_border,
                started * (1. - has_border),
                prorated_divs,
                prorated_ic,
                prorated_men,
                distract,
                other_fronts,
                (0.6 * raw_ic).tanh(),
                (0.6 * prorated_divs).tanh(),
                started * ((a.divisions + b.divisions) as f64).ln_1p(),
                air[0],
                sim_ic,
                sim_win,
                local_mp,
                armor_adv,
                air[1],
                air[2],
                air[3],
                air[4],
                air[5],
                air[6],
            ]
        },
        quality,
        outcomes: [
            obs.equipment_damage.and_then(|(d, t)| share(d, t)),
            per_ic,
            obs.losses
                .and_then(|(own, enemy)| share(enemy as f64, own as f64)),
            per_man,
            obs.captured.and_then(|(d, t)| share(d as f64, t as f64)),
            pre.board.kept(&last.board, &k.0, &k.1),
            surrendered,
        ],
        volume: [
            damage,
            damage,
            casualties,
            casualties,
            obs.captured.map(|(d, t)| (d + t) as f64),
            None,
            None,
        ],
        halves,
        single,
        fresh,
        leaders: true,
        deployed: [None; 2],
        alliance: [[0.; 7]; 2],
        prewar,
        operations: Vec::new(),
        start: k.2,
        retained: [None; 2],
        after: [[None; 2]; 2],
        victor: None,
        sustain: Vec::new(),
        timeline: Vec::new(),
        members: [Vec::new(), Vec::new()],
        timeline_allied: Vec::new(),
        sustain_allied: Vec::new(),
        coalitions: Vec::new(),
        dealt: [
            [
                obs.losses.map(|(_, enemy)| enemy as f64),
                obs.equipment_damage.map(|(d, _)| d),
            ],
            [
                obs.losses.map(|(own, _)| own as f64),
                obs.equipment_damage.map(|(_, t)| t),
            ],
        ],
    }
}

/// First dated country event up to the first checkpoint without the relation.
#[cfg(test)]
fn first_event(history: &BTreeMap<i64, Snapshot>, key: &Key, end: i64) -> Option<Ordering> {
    event_dates(history, key, end).0
}
fn event_dates(
    history: &BTreeMap<i64, Snapshot>,
    key: &Key,
    end: i64,
) -> (Option<Ordering>, Option<i64>) {
    let when = |t: &str| {
        history
            .range(key.2..=end)
            .flat_map(|(_, s)| s.dates.get(t).into_iter().flatten())
            .copied()
            .filter(|d| *d >= key.2 && *d <= end)
            .min()
            .unwrap_or(i64::MAX)
    };
    let a = when(&key.0);
    let b = when(&key.1);
    (
        (a != b).then_some(a.cmp(&b)),
        (a.min(b) != i64::MAX).then_some(a.min(b)),
    )
}

impl Report {
    fn add(
        &mut self,
        sim: &crate::matchups::Simulator,
        model: &crate::field::Model,
        h: &BTreeMap<i64, Snapshot>,
    ) {
        let keys: BTreeSet<_> = h.values().flat_map(|s| s.wars.keys()).collect();
        let mut active_spans: BTreeMap<&Key, (i64, i64)> = BTreeMap::new();
        for &k in &keys {
            let mut first_seen = i64::MAX;
            let mut last_seen = i64::MIN;
            for (&date, snap) in h.range(k.2..) {
                if snap.wars.contains_key(k) {
                    first_seen = first_seen.min(date);
                    last_seen = last_seen.max(date);
                } else if last_seen != i64::MIN {
                    break;
                }
            }
            if last_seen != i64::MIN {
                active_spans.insert(k, (first_seen, last_seen));
            }
        }
        let keys: Vec<_> = keys.into_iter().collect();
        let parts: Vec<_> = keys
            .par_chunks(2)
            .map(|chunk| {
                let mut part = Report::default();
                part.score_pairs(sim, model, h, &active_spans, chunk);
                part
            })
            .collect();
        for part in parts {
            self.merge(part);
        }
    }

    fn merge(&mut self, report: Report) {
        for (tag, flags) in report.flags {
            let counts = self.flags.entry(tag).or_default();
            for (flag, count) in flags {
                *counts.entry(flag).or_default() += count;
            }
        }
        for (bin, values) in self.air_samples.iter_mut().zip(report.air_samples) {
            for (total, value) in bin.iter_mut().zip(values) {
                *total += value;
            }
        }
        self.bouts.extend(report.bouts);
        self.seen += report.seen;
        self.scored += report.scored;
        self.unfought += report.unfought;
        self.trades.extend(report.trades);
        self.sequences.extend(report.sequences);
        self.later.extend(report.later);
        self.diagnostic.extend(report.diagnostic);
        for (total, run) in [
            (&mut self.exchange, report.exchange),
            (&mut self.surrender, report.surrender),
            (&mut self.fresh, report.fresh),
            (&mut self.isolated, report.isolated),
            (&mut self.close, report.close),
        ] {
            total.count += run.count;
            for (sum, value) in total.points.iter_mut().zip(run.points) {
                *sum += value;
            }
        }
    }

    fn score_pairs(
        &mut self,
        sim: &crate::matchups::Simulator,
        model: &crate::field::Model,
        h: &BTreeMap<i64, Snapshot>,
        active_spans: &BTreeMap<&Key, (i64, i64)>,
        keys: &[&Key],
    ) {
        for &k in keys {
            self.seen += 1;
            let Some((pre, s)) = h.range(..k.2).next_back() else {
                continue;
            };
            let (Some(a), Some(b)) = (s.armies.get(&k.0), s.armies.get(&k.1)) else {
                continue;
            };
            // how much stronger each army got since a save about half a year before, per half year
            let earlier = h
                .range(..=pre - UPGRADE_MIN_DAYS)
                .min_by_key(|(d, _)| (**d - (pre - UPGRADE_DAYS)).abs());
            let growth = earlier.and_then(|(&then, old)| {
                let grew = |t: &str, now: &Army| {
                    let (x, y) = (now.powers[3]?, old.armies.get(t)?.powers[3]?);
                    let r = (model.pressure(x, y) / model.pressure(y, x)).ln();
                    r.is_finite()
                        .then_some(r * UPGRADE_DAYS as f64 / (pre - then) as f64)
                };
                Some(grew(&k.0, a)? - grew(&k.1, b)?)
            });
            let mut last = None;
            let mut seen = Vec::new();
            let mut end = 0;
            let mut last_active = 0;
            let mut single = true;
            let mut timeline = Vec::new();
            let mut sustain = Vec::new();
            let mut operations = Vec::new();
            let mut members: [BTreeMap<String, (f64, f64, bool)>; 2] = Default::default();
            let mut timeline_allied = Vec::new();
            let mut sustain_allied = Vec::new();
            let mut coalitions = Vec::new();
            let mut whole = (0., 0., 0usize);
            for (&date, snap) in h.range(k.2..) {
                if let Some(obs) = snap.wars.get(k) {
                    let day = (date - k.2) as f64;
                    let mut coalition = [vec![k.0.clone()], vec![k.1.clone()]];
                    for (side, (own, enemy)) in [(&k.0, &k.1), (&k.1, &k.0)].into_iter().enumerate()
                    {
                        for (tag, foes) in &snap.active_foes {
                            if tag != own && tag != enemy && foes.contains(enemy) {
                                let allied = snap
                                    .faction
                                    .get(tag)
                                    .is_some_and(|f| snap.faction.get(own) == Some(f));
                                let span = members[side]
                                    .entry(tag.clone())
                                    .or_insert((day, day, false));
                                span.1 = day;
                                span.2 |= allied;
                                if allied {
                                    coalition[side].push(tag.clone());
                                }
                            }
                        }
                    }
                    let deployed = |t: &str| {
                        snap.rosters
                            .get(t)
                            .map_or(0., |units| units.iter().map(|u| u.ic).sum())
                    };
                    whole.0 += deployed(&k.0);
                    whole.1 += deployed(&k.1);
                    whole.2 += 1;
                    let (lost, inflicted) = obs.losses.unwrap_or_default();
                    let (dealt, taken) = obs.equipment_damage.unwrap_or_default();
                    let (took, gave) = obs.captured.unwrap_or_default();
                    operations.push([
                        snap.front(&k.0, &k.1, s, obs.air_scores[0]),
                        snap.front(&k.1, &k.0, s, obs.air_scores[1]),
                    ]);
                    sustain.push([&k.0, &k.1].map(|tag| {
                        let Some(army) = snap.armies.get(tag) else {
                            return [None; 9];
                        };
                        [
                            army.condition[2].map(|v| v * 100.),
                            Some(army.available),
                            Some(army.industry[3].exp_m1()),
                            army.output,
                            None,
                            None,
                            None,
                            Some(army.training_men),
                            army.force.men.is_finite().then_some(army.force.men),
                        ]
                    }));
                    timeline_allied.push(snap.coalition_point(&coalition, s, (date - k.2) as f64));
                    sustain_allied
                        .push(coalition.clone().map(|tags| snap.coalition_sustain(&tags)));
                    coalitions.push(coalition);
                    timeline.push([
                        (date - k.2) as f64,
                        deployed(&k.0),
                        deployed(&k.1),
                        inflicted as f64,
                        lost as f64,
                        dealt,
                        taken,
                        took as f64,
                        gave as f64,
                    ]);
                    last = Some(obs);
                    seen.push(obs);
                    last_active = date;
                    single &= obs.single;
                    end = date;
                } else if last.is_some() {
                    end = date;
                    break;
                }
            }
            let Some(obs) = last else { continue };
            let fought = obs.losses.is_some_and(|(own, enemy)| own + enemy > 0)
                || obs.equipment_damage.is_some_and(|(d, t)| d + t > 0.);
            if !fought {
                self.unfought += 1;
                continue;
            }
            let Some(p) = predict(model, *a, *b, obs.attacker) else {
                continue;
            };
            self.scored += 1;
            let global_detail = s
                .rosters
                .get(&k.0)
                .zip(s.rosters.get(&k.1))
                .and_then(|(left, right)| sim.detail_on(left, right, None));
            let sim_shares = global_detail.map(|d| [d.mp_width, d.mp_roster]);
            let local_detail =
                s.rosters
                    .get(&k.0)
                    .zip(s.rosters.get(&k.1))
                    .and_then(|(left, right)| {
                        let b_ab = s
                            .borders
                            .get(&(k.0.clone(), k.1.clone()))
                            .filter(|x| x.provinces > 0)?;
                        let b_ba = s
                            .borders
                            .get(&(k.1.clone(), k.0.clone()))
                            .filter(|x| x.provinces > 0)?;
                        let subset = |tag: &str,
                                      foe: &str,
                                      full: &[crate::stats::DivisionStats]|
                         -> Vec<crate::stats::DivisionStats> {
                            let Some(near) = s.near_units.get(&(tag.to_string(), foe.to_string()))
                            else {
                                return full.to_vec();
                            };
                            let Some(ids) = s.unit_ids.get(tag) else {
                                return full.to_vec();
                            };
                            let picked: Vec<_> = full
                                .iter()
                                .zip(ids)
                                .filter(|(_, id)| near.contains(*id))
                                .map(|(u, _)| u.clone())
                                .collect();
                            if picked.len() >= 2 {
                                picked
                            } else {
                                full.to_vec()
                            }
                        };
                        let sub_a = subset(&k.0, &k.1, left);
                        let sub_b = subset(&k.1, &k.0, right);
                        let tc = b_ab.terrain_count + b_ba.terrain_count;
                        let custom_terrain = (tc > 0).then(|| {
                            let max_u = sub_a
                                .iter()
                                .chain(&sub_b)
                                .map(|u| u.width)
                                .fold(0., f64::max);
                            let raw_w = (b_ab.width_sum + b_ba.width_sum) / tc as f64;
                            crate::battle::Terrain {
                                name: "border".into(),
                                width: raw_w.max(max_u).max(60.),
                                extra_width: (b_ab.extra_width_sum + b_ba.extra_width_sum)
                                    / tc as f64,
                                attack: -((b_ab.protection + b_ba.protection) / tc as f64),
                            }
                        });
                        sim.detail_on(&sub_a, &sub_b, custom_terrain.as_ref())
                    });
            let first_seen_k = active_spans.get(k).map_or(last_active, |x| x.0);
            let foes_of = |own: &str, main_foe: &str| -> BTreeSet<&str> {
                let mut foes: BTreeSet<&str> = s
                    .active_foes
                    .get(own)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .filter(|&f| f != main_foe && f != own)
                    .collect();
                for (&k2, &(_, last2)) in active_spans {
                    if k2 == k || k2.2 > k.2 || last2 < first_seen_k {
                        continue;
                    }
                    if k2.0 == own && k2.1 != main_foe {
                        foes.insert(k2.1.as_str());
                    } else if k2.1 == own && k2.0 != main_foe {
                        foes.insert(k2.0.as_str());
                    }
                }
                foes
            };
            let deployed = |t: &str| -> f64 {
                s.rosters
                    .get(t)
                    .map_or(0., |units| units.iter().map(|u| u.ic).sum())
            };
            let strongest = |own: &str, main_foe: &str| -> String {
                let mut best = (main_foe.to_string(), deployed(main_foe));
                for f in foes_of(own, main_foe) {
                    if deployed(f) > best.1 {
                        best = (f.to_string(), deployed(f));
                    }
                }
                best.0
            };
            let leaders = strongest(&k.0, &k.1) == k.1 && strongest(&k.1, &k.0) == k.0;
            let size = |t: &str| -> [f64; 7] {
                let planes = s.planes.get(t).copied().unwrap_or_default();
                let Some(x) = s.armies.get(t) else {
                    return [0., 0., 0., 0., deployed(t), planes[0], planes[1]];
                };
                [
                    x.industry[0].exp_m1(),
                    x.industry[1].exp_m1(),
                    x.force.men,
                    x.divisions as f64,
                    deployed(t),
                    planes[0],
                    planes[1],
                ]
            };
            let alliance = |own: &str, enemy: &str| -> [f64; 7] {
                let mut total = size(own);
                for ally in foes_of(enemy, own) {
                    for (sum, v) in total.iter_mut().zip(size(ally)) {
                        *sum += v;
                    }
                }
                total
            };
            let foe_load = |own: &str, main_foe: &str| -> (usize, f64, f64, f64) {
                let foes = foes_of(own, main_foe);
                let (mut d_sum, mut m_sum, mut ic_sum) = (0., 0., 0.);
                for f in &foes {
                    if let Some(arm) = s.armies.get(*f) {
                        d_sum += arm.divisions as f64;
                        m_sum += arm.force.men.max(0.);
                    }
                    if let Some(units) = s.rosters.get(*f) {
                        ic_sum += units.iter().map(|u| u.ic).sum::<f64>();
                    }
                }
                (foes.len(), d_sum, m_sum, ic_sum)
            };
            let other_load = [foe_load(&k.0, &k.1), foe_load(&k.1, &k.0)];
            if let Some((own, enemy)) = obs.losses {
                self.exchange.record(p, enemy.cmp(&own));
                if own + enemy > 0 {
                    {
                        if let Some([width, roster]) = sim_shares {
                            let x = a.powers[3].unwrap();
                            let y = b.powers[3].unwrap();
                            let l = model.pressure(x, y);
                            let r = model.pressure(y, x);
                            let share = |l: f64, r: f64| if l + r > 0. { l / (l + r) } else { 0.5 };
                            let actual = share(enemy as f64, own as f64);
                            if single && k.2 - pre <= 31 {
                                let dates: Vec<_> = h.range(*pre..=last_active).collect();
                                for (index, window) in dates.windows(3).enumerate() {
                                    let [(&d, start), (&m, mid), (&e, end)] =
                                        [window[0], window[1], window[2]];
                                    if m - d <= 31 && e - m <= 31 {
                                        if let Some(row) = crate::operations::lag(
                                            &start.board,
                                            &mid.board,
                                            &end.board,
                                            &k.0,
                                            &k.1,
                                        ) {
                                            if index == 0 {
                                                self.sequences.push(row);
                                            } else {
                                                self.later.push(row);
                                            }
                                        }
                                    }
                                }
                            }
                            if let Some(row) = s.board.compare(
                                &h[&last_active].board,
                                &k.0,
                                &k.1,
                                actual - roster,
                                single && k.2 - pre <= 31,
                            ) {
                                self.diagnostic.push(row);
                            }
                            let mut predicted = [
                                0.5,
                                share(a.force.mils, b.force.mils),
                                share(l, r),
                                share(l * a.force.mils, r * b.force.mils),
                                width,
                                roster,
                            ];
                            let flip = obs.attacker == Some(false);
                            if flip {
                                for v in &mut predicted {
                                    *v = 1. - *v;
                                }
                            }
                            self.trades.push(Trade {
                                predicted,
                                actual: if flip { 1. - actual } else { actual },
                                fresh: k.2 - pre <= 31,
                                single,
                            });
                        }
                    }
                }
                if k.2 - pre <= 31 {
                    self.fresh.record(p, enemy.cmp(&own));
                }
            }
            let (winner, event) = event_dates(h, k, end);
            let lost_in_all = |tag: &str| -> u64 {
                h[&last_active]
                    .wars
                    .iter()
                    .filter_map(|(key, o)| {
                        let (first, second) = o.losses?;
                        (key.0 == tag)
                            .then_some(first)
                            .or((key.1 == tag).then_some(second))
                    })
                    .sum()
            };
            let caused = |loser: &str, lost_here: u64| {
                let all = lost_in_all(loser);
                (all > 0).then(|| (lost_here as f64 / all as f64).min(1.))
            };
            let surrendered = winner.and_then(|w| match w {
                Ordering::Greater => caused(&k.1, obs.losses?.1).map(|c| 0.5 + 0.5 * c),
                Ordering::Less => caused(&k.0, obs.losses?.0).map(|c| 0.5 - 0.5 * c),
                Ordering::Equal => Some(0.5),
            });
            let mut record = bout(
                model,
                k,
                a,
                b,
                obs,
                s,
                &h[&first_seen_k],
                &h[&last_active],
                sim_shares,
                (global_detail, local_detail),
                other_load,
                growth,
                (end > last_active).then_some(end - k.2),
                surrendered,
                single,
                k.2 - pre <= 31,
                &seen,
                (whole.2 > 0 && whole.0 > 0. && whole.1 > 0.)
                    .then(|| (whole.0 / whole.2 as f64, whole.1 / whole.2 as f64)),
            );
            record.duration = event.unwrap_or(last_active) - k.2;
            record.event = event.is_some();
            record.victor = winner.map(|w| usize::from(w == Ordering::Less));
            record.retained = [&k.0, &k.1].map(|tag| s.board.retained(&h[&last_active].board, tag));
            if end > last_active {
                record.after = [&k.0, &k.1].map(|tag| {
                    let Some(army) = h[&end].armies.get(tag) else {
                        return [None; 2];
                    };
                    [army.condition[2], army.condition[3]]
                });
            }
            record.leaders = leaders;
            if whole.2 > 0 {
                record.deployed = [whole.0, whole.1].map(|v| Some(v / whole.2 as f64));
            }
            record.alliance = [alliance(&k.0, &k.1), alliance(&k.1, &k.0)];
            record.timeline = timeline;
            record.sustain = sustain;
            if coalitions
                .iter()
                .any(|c| c.iter().any(|side| side.len() > 1))
            {
                record.timeline_allied = timeline_allied;
                record.sustain_allied = sustain_allied;
                record.coalitions = coalitions;
            }
            record.operations = operations;
            record.members = members.map(|side| {
                let mut list: Vec<(String, f64, f64, bool)> = side
                    .into_iter()
                    .map(|(t, (a, b, m))| (t, a, b, m))
                    .collect();
                list.sort_by(|x, y| x.1.total_cmp(&y.1).then(x.0.cmp(&y.0)));
                list
            });
            self.bouts.push(record);
            if let Some(winner) = winner {
                self.surrender.record(p, winner);
                if end - last_active <= 31 && k.2 - pre <= 31 && single {
                    self.close.record(p, winner);
                }
                if single {
                    self.isolated.record(p, winner);
                }
            }
        }
    }
    fn print(&self) {
        println!(
            "  {} observed pairs, {} with usable prewar scores, {} more left out as their armies never fought each other",
            self.seen, self.scored, self.unfought
        );
        println!("                                  score       MP     mils     divs attacker    gear   +tech   +doct  +ideas   xMils  gearXM");
        self.exchange.print("exchange");
        self.fresh.print("exchange pre <=31d");
        self.surrender.print("first surrender");
        self.isolated.print("single foe surrender");
        self.close.print("single foe <=31d gaps");
        crate::operations::lag_report("opening", &self.sequences);
        crate::operations::lag_report("later", &self.later);
        crate::operations::report(&self.diagnostic);
        summarize("all", &self.trades, |_| true);
        summarize("recent", &self.trades, |t| t.fresh);
        summarize("recent single", &self.trades, |t| t.fresh && t.single);
    }
}

/// Keep run boundaries intact and reuse exactly the score displayed by compare.
pub fn validate(
    batches: &[PathBuf],
    charts: Option<&std::path::Path>,
    forecasting: Option<&std::path::Path>,
) -> Result<()> {
    let model = crate::field::Model::load()?;
    crate::overperformance::set_groups(&model.game().units);
    load_kinds()?;
    load_flag_files();
    let inputs = cache::inputs();
    FLAGS_SEEN.lock().unwrap().clear();
    let types = Costs::get().archetypes();
    let mut all = Report::default();
    let sim = crate::matchups::Simulator::new("plains", 32)?;
    let frontage = crate::fronts::Frontage::load()?;
    let mut seen = BTreeSet::new();
    let (reliability, terrain) = crate::depletion::definitions()?;
    let mut campaigns = Vec::new();
    let mut export = charts
        .or(forecasting)
        .map(strategy::Export::new)
        .transpose()?;
    for batch in batches {
        let runs = runs_in(batch);
        if runs.is_empty() {
            eprintln!("No runs with saves in {}, skipped", batch.display());
            continue;
        }
        for run in runs {
            if run.saves.len() < 2 {
                continue;
            }
            if !seen.insert(run.saves[0].canonicalize()?) {
                continue;
            }
            let entry = cache::Entry::new(inputs.as_ref(), &run.saves);
            let mut report = if let Some(report) = entry.as_ref().and_then(cache::Entry::read) {
                eprintln!("Reused scores for {} run {}", batch.display(), run.run);
                report
            } else {
                let mut h = BTreeMap::new();
                let mut previous: Option<(i64, crate::depletion::Frame)> = None;
                let mut report = Report::default();
                for batch in run.saves.chunks(8) {
                    let snapshots: Vec<Result<_>> = batch
                        .par_iter()
                        .map(|file| {
                            let save = Save::read(file, Some(&types))?;
                            if !save.observing {
                                return Err(Failure(format!("Not observing: {}", file.display())));
                            }
                            let d = day(&save.date)
                                .ok_or_else(|| Failure(format!("Bad date {}", save.date)))?;
                            let snapshot = Snapshot::read(&save, &model, &frontage);
                            let rows = strategy::nations(&save, &snapshot);
                            Ok((
                                d,
                                save.date.clone(),
                                snapshot,
                                rows,
                                crate::depletion::frame(&save, &reliability),
                            ))
                        })
                        .collect();
                    for snapshot in snapshots {
                        let (d, date, snapshot, rows, frame) = snapshot?;
                        report.nations.insert(d, rows);
                        if let Some((day, prior)) = previous.take() {
                            if (28..=31).contains(&(d - day)) {
                                report
                                    .months
                                    .insert(d, crate::depletion::month(&prior, &frame, &terrain));
                            }
                        }
                        previous = Some((d, frame));
                        if h.insert(d, snapshot).is_some() {
                            return Err(Failure(format!("Duplicate day {}", date)));
                        }
                    }
                }
                report.air_samples = strategy::air_samples(&h);
                report.add(&sim, &model, &h);
                report.flags = std::mem::take(&mut *FLAGS_SEEN.lock().unwrap());
                if let Some(entry) = entry {
                    if cache::Entry::new(inputs.as_ref(), &run.saves).as_ref() == Some(&entry) {
                        if let Err(err) = entry.write(&report) {
                            eprintln!("Could not cache run {}: {err}", run.run);
                        }
                    }
                }
                report
            };
            println!(
                "{} run {} version {} ({} saves)",
                batch.display(),
                run.run,
                version_name(&run.saves[0]),
                run.saves.len()
            );
            if let Some(writer) = &mut export {
                writer.append(
                    campaigns.len(),
                    batch,
                    run.run,
                    &version_name(&run.saves[0]),
                    &report.nations,
                )?;
            }
            report.nations.clear();
            report.print();
            for b in &mut report.bouts {
                b.run = campaigns.len();
            }
            campaigns.push(std::mem::take(&mut report.months));
            all.merge(report);
        }
    }
    if all.scored == 0 {
        return Err(Failure("No usable prewar scores".into()));
    }
    if let Some(writer) = export {
        writer.finish()?;
    }
    println!("Accuracy over all runs together. A tied prediction counts as half right.");
    all.print();
    *FLAGS_SEEN.lock().unwrap() = all.flags;
    let checks = crate::depletion::attach(&campaigns, &mut all.bouts);
    fold_kinds(&mut all.bouts);
    crate::overperformance::report(&all.bouts, charts, forecasting, &checks, &all.air_samples);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_is_directional_and_requires_complete_coverage() {
        use crate::fronts::Border;
        let a = Border {
            provinces: 2,
            terrain_count: 2,
            protection: 0.5,
            ..Default::default()
        };
        let b = Border {
            provinces: 1,
            terrain_count: 1,
            protection: 0.,
            ..Default::default()
        };
        let terms = terrain_terms(&a, &b, 1.).unwrap();
        assert_eq!(terms, [0.25, 0.125]);
        assert_eq!(terrain_terms(&b, &a, -1.), Some(terms.map(|v| -v)));
        assert_eq!(terrain_terms(&a, &a, 1.), Some([0., 0.25]));
        assert_eq!(terrain_terms(&a, &b, 0.), Some([0.25, 0.]));
        assert_eq!(
            terrain_terms(
                &Border {
                    terrain_count: 1,
                    ..a
                },
                &b,
                1.
            ),
            None
        );
    }

    #[test]
    fn later_surrender_wins() {
        let mut s = Snapshot::default();
        s.dates.insert("AAA".into(), vec![1, 32]);
        s.dates.insert("BBB".into(), vec![24]);
        let h = BTreeMap::from([(40, s)]);
        let k = ("AAA".into(), "BBB".into(), 10);
        assert_eq!(first_event(&h, &k, 40), Some(Ordering::Greater));
        assert_eq!(first_event(&h, &k, 30), None);
        let mut one = Snapshot::default();
        one.dates.insert("AAA".into(), vec![23]);
        assert_eq!(
            first_event(&BTreeMap::from([(25, one)]), &k, 25),
            Some(Ordering::Less)
        );
    }
    #[test]
    fn ties() {
        let mut r = Results::default();
        r.record([Ordering::Equal; N], Ordering::Greater);
        r.record([Ordering::Greater; N], Ordering::Equal);
        assert_eq!(r.count, 1);
        assert_eq!(r.points[0], 0.5);
    }
}
