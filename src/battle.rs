//! Land battles, an hour at a time.
//!
//! Measured in game: a division makes attack / 10 attacks an hour, soft and hard attack mixed by
//! the target's hardness. Each attack uses up one of the target's defenses (defense / 10 for the
//! defender, breakthrough / 10 for the attacker) and hits at 100 - BASE_CHANCE_TO_AVOID_HIT
//! percent while it has some, 100 - CHANCE_TO_AVOID_HIT_AT_NO_DEF once they're gone. A hit takes
//! a LAND_COMBAT_STR_DICE_SIZE die times LAND_COMBAT_STR_DAMAGE_MODIFIER of strength and a
//! LAND_COMBAT_ORG_DICE_SIZE die times LAND_COMBAT_ORG_DAMAGE_MODIFIER of organisation, times the
//! PIERCING_THRESHOLDS factor when the target's armor is above the attacker's piercing. OWB's
//! ARMOR_DEFLECTION_FACTOR defines do nothing. Modifiers multiply.
//!
//! From the wiki, not measured: attacks and defenses rounded to the nearest whole number; a
//! division picks targets in random order up to ENGAGEMENT_WIDTH_PER_WIDTH times its own width,
//! puts DAMAGE_SPLIT_ON_FIRST_TARGET of its attacks on one priority target and splits the rest by
//! width; the priority target is the one it gets most attacks on, halved when it can't pierce
//! it; the armored attacker's organisation die (LAND_COMBAT_ORG_ARMOR_ON_SOFT_DICE_SIZE); damage
//! dealt drops in 10% steps of strength; divisions join the front until it's full, and not past
//! COMBAT_OVER_WIDTH_PENALTY_MAX; after the start, one reserve a side joins an hour with
//! REINFORCE_CHANCE while there's room; the stacking penalty; a division leaves at 0
//! organisation; the side with none left loses; EQUIPMENT_COMBAT_LOSS_FACTOR of the strength
//! lost is equipment lost.
//!
//! Left out: night (it halves both sides' attacks), entrenchment, planning, rivers, forts,
//! supply, air, generals, tactics, experience, coordination and initiative.

use crate::defines::Defines;
use crate::files::{in_mod, list_files};
use crate::match_div::Division;
use crate::pdx::{Failure, Result};
use crate::stats::DivisionStats;

const MAX_HOURS: usize = 24 * 90;

/// Where the battle is.
#[derive(Debug, Clone)]
pub struct Terrain {
    pub name: String,
    pub width: f64,
    pub extra_width: f64,
    /// the attacker's attack and breakthrough modifier, -0.3 is -30%
    pub attack: f64,
}

impl Terrain {
    /// The land terrains in common/terrain.
    pub fn all() -> Vec<Terrain> {
        let mut found = Vec::new();
        for file in list_files(&in_mod(&["common", "terrain"])) {
            let Ok(root) = crate::pdx::parse(&file, None) else {
                continue;
            };
            for t in &root.get_block("categories").nodes {
                let Some(b) = t.as_block() else { continue };
                let num = |k: &str| b.get(k).and_then(|v| v.parse::<f64>().ok());
                if let (Some(width), Some(extra)) =
                    (num("combat_width"), num("combat_support_width"))
                {
                    let attack = b
                        .get_block("units")
                        .get("attack")
                        .and_then(|v| v.parse::<f64>().ok())
                        .unwrap_or(0.0);
                    found.push(Terrain {
                        name: t.key.clone(),
                        width,
                        extra_width: extra,
                        attack,
                    });
                }
            }
        }
        found
    }
}

/// xorshift64*, so a battle with the same seed comes out the same.
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// From 0 up to, not including, 1.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    /// 1 to `sides`.
    fn roll(&mut self, sides: f64) -> f64 {
        (self.unit() * sides.max(1.0)).floor() + 1.0
    }

    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.unit() * n as f64) as usize
    }
}

/// The combat defines, read once per battle setup.
pub(crate) struct Rules {
    str_die: f64,
    org_die: f64,
    org_die_armored: f64,
    str_damage: f64,
    org_damage: f64,
    pub(crate) hit_defended: f64,
    pub(crate) hit_open: f64,
    thresholds: Vec<f64>,
    threshold_damage: Vec<f64>,
    engagement: f64,
    first_target: f64,
    reinforce: f64,
    stacking_start: f64,
    stacking_extra: f64,
    stacking_penalty: f64,
    over_width_max: f64,
    loss_factor: f64,
}

impl Rules {
    pub(crate) fn read() -> Self {
        let d = Defines::get();
        let n = |k: &str| d.num(&format!("NMilitary.{k}"));
        Self {
            str_die: n("LAND_COMBAT_STR_DICE_SIZE"),
            org_die: n("LAND_COMBAT_ORG_DICE_SIZE"),
            org_die_armored: n("LAND_COMBAT_ORG_ARMOR_ON_SOFT_DICE_SIZE"),
            str_damage: n("LAND_COMBAT_STR_DAMAGE_MODIFIER"),
            org_damage: n("LAND_COMBAT_ORG_DAMAGE_MODIFIER"),
            hit_defended: 1.0 - n("BASE_CHANCE_TO_AVOID_HIT") / 100.0,
            hit_open: 1.0 - n("CHANCE_TO_AVOID_HIT_AT_NO_DEF") / 100.0,
            thresholds: d.list("NMilitary.PIERCING_THRESHOLDS"),
            threshold_damage: d.list("NMilitary.PIERCING_THRESHOLD_DAMAGE_VALUES"),
            engagement: n("ENGAGEMENT_WIDTH_PER_WIDTH"),
            first_target: n("DAMAGE_SPLIT_ON_FIRST_TARGET"),
            reinforce: n("REINFORCE_CHANCE"),
            stacking_start: n("COMBAT_STACKING_START"),
            stacking_extra: n("COMBAT_STACKING_EXTRA"),
            stacking_penalty: n("COMBAT_STACKING_PENALTY"),
            over_width_max: -n("COMBAT_OVER_WIDTH_PENALTY_MAX"),
            loss_factor: n("EQUIPMENT_COMBAT_LOSS_FACTOR"),
        }
    }

    /// The damage left when the target's armor is above the attacker's piercing.
    pub(crate) fn piercing_factor(&self, piercing: f64, armor: f64) -> f64 {
        if armor <= 0.0 {
            return 1.0;
        }
        let ratio = piercing / armor;
        for (i, &t) in self.thresholds.iter().enumerate() {
            if ratio >= t {
                return self.threshold_damage.get(i).copied().unwrap_or(1.0);
            }
        }
        self.threshold_damage.last().copied().unwrap_or(1.0)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    Reserve,
    Front,
    Out,
}

struct Fighter<'a> {
    stats: &'a DivisionStats,
    attacker: bool,
    org: f64,
    hp: f64,
    place: Place,
    defenses: f64,
    org_lost: f64,
    hp_lost: f64,
}

/// What one battle came to.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub attacker_won: bool,
    pub hours: usize,
    /// strength lost, then equipment IC lost, by each side
    pub attacker_hp: f64,
    pub defender_hp: f64,
    pub attacker_mp: f64,
    pub defender_mp: f64,
    pub attacker_ic: f64,
    pub defender_ic: f64,
    /// organisation lost by the defenders
    pub defender_org: f64,
}

/// The battle's settings.
pub struct Setup<'a> {
    pub attackers: Vec<&'a DivisionStats>,
    pub defenders: Vec<&'a DivisionStats>,
    pub terrain: Terrain,
    /// directions attacking from, 1 or more
    pub directions: usize,
}

fn round(x: f64) -> f64 {
    x.round().max(0.0)
}

pub(crate) fn fight_with(
    setup: &Setup,
    dice: &mut Dice,
    rules: &Rules,
    max_hours: usize,
) -> Outcome {
    let mut all: Vec<Fighter> = setup
        .attackers
        .iter()
        .map(|s| (s, true))
        .chain(setup.defenders.iter().map(|s| (s, false)))
        .map(|(s, attacker)| Fighter {
            stats: s,
            attacker,
            org: s.org,
            hp: s.hp,
            place: Place::Reserve,
            defenses: 0.0,
            org_lost: 0.0,
            hp_lost: 0.0,
        })
        .collect();
    let extra = setup.directions.saturating_sub(1) as f64;
    let width = setup.terrain.width + extra * setup.terrain.extra_width;
    let stack_limit = rules.stacking_start + extra * rules.stacking_extra;
    let over_width =
        |front: f64| -> f64 { Defines::get().over_width(((front - width) / width).max(0.0)) };

    let front_width = |all: &Vec<Fighter>, attacker: bool| -> f64 {
        all.iter()
            .filter(|f| f.attacker == attacker && f.place == Place::Front)
            .map(|f| f.stats.width)
            .sum()
    };
    let join = |all: &mut Vec<Fighter>, attacker: bool, only_one: bool| loop {
        let now = front_width(all, attacker);
        if now >= width {
            return;
        }
        let Some(i) = all
            .iter()
            .position(|f| f.attacker == attacker && f.place == Place::Reserve && f.org > 0.0)
        else {
            return;
        };
        if over_width(now + all[i].stats.width) > rules.over_width_max {
            return;
        }
        all[i].place = Place::Front;
        if only_one {
            return;
        }
    };
    join(&mut all, true, false);
    join(&mut all, false, false);

    let mut hours = 0;
    let attacker_won = loop {
        let alive = |all: &Vec<Fighter>, attacker: bool| {
            all.iter()
                .any(|f| f.attacker == attacker && f.place != Place::Out && f.org > 0.0)
        };
        if !alive(&all, false) {
            break true;
        }
        if !alive(&all, true) || hours >= max_hours {
            break false;
        }
        hours += 1;
        if hours > 1 {
            for side in [true, false] {
                if front_width(&all, side) < width && dice.chance(rules.reinforce) {
                    join(&mut all, side, true);
                }
            }
        }

        let mut modifier = [1.0f64; 2];
        for (s, side) in [true, false].into_iter().enumerate() {
            let count = all
                .iter()
                .filter(|f| f.attacker == side && f.place == Place::Front)
                .count() as f64;
            let stacking = (count - stack_limit).max(0.0) * rules.stacking_penalty;
            modifier[s] = (1.0 - over_width(front_width(&all, side))) * (1.0 + stacking);
            if side {
                modifier[s] *= 1.0 + setup.terrain.attack;
            }
        }
        let side_mod = |attacker: bool| if attacker { modifier[0] } else { modifier[1] };

        for f in all.iter_mut() {
            if f.place == Place::Front {
                let base = if f.attacker {
                    f.stats.breakthrough
                } else {
                    f.stats.defense
                };
                f.defenses = round(base * side_mod(f.attacker) / 10.0);
            }
        }

        let front: Vec<usize> = (0..all.len())
            .filter(|&i| all[i].place == Place::Front)
            .collect();
        let mut damage: Vec<(f64, f64)> = vec![(0.0, 0.0); all.len()];
        let mut defenses: Vec<f64> = all.iter().map(|f| f.defenses).collect();
        for &me in &front {
            let mine = &all[me];
            let mut enemies: Vec<usize> = front
                .iter()
                .copied()
                .filter(|&e| all[e].attacker != mine.attacker)
                .collect();
            if enemies.is_empty() {
                continue;
            }
            for i in (1..enemies.len()).rev() {
                let j = dice.below(i + 1);
                enemies.swap(i, j);
            }
            let reach = rules.engagement * mine.stats.width;
            let mut targets = Vec::new();
            let mut used = 0.0;
            for &e in &enemies {
                if used + all[e].stats.width <= reach {
                    used += all[e].stats.width;
                    targets.push(e);
                }
            }
            if targets.is_empty() {
                targets.push(enemies[dice.below(enemies.len())]);
            }
            let attacks_on = |e: usize| {
                let h = all[e].stats.hardness;
                mine.stats.soft * (1.0 - h) + mine.stats.hard * h
            };
            let rating = |e: usize| {
                let pierced = mine.stats.piercing >= all[e].stats.armor;
                attacks_on(e) * if pierced { 1.0 } else { 0.5 }
            };
            let priority = *targets
                .iter()
                .max_by(|a, b| rating(**a).total_cmp(&rating(**b)))
                .unwrap();
            let total_width: f64 = targets.iter().map(|&e| all[e].stats.width).sum();
            let strength_step = ((mine.hp / mine.stats.hp * 10.0).floor() / 10.0).clamp(0.1, 1.0);
            for &e in &targets {
                let mut share =
                    (1.0 - rules.first_target) * all[e].stats.width / total_width.max(1e-9);
                if e == priority {
                    share += rules.first_target;
                }
                let attacks =
                    round(attacks_on(e) * side_mod(mine.attacker) * share / 10.0) as usize;
                let factor =
                    rules.piercing_factor(mine.stats.piercing, all[e].stats.armor) * strength_step;
                let org_die = if mine.stats.armor > 0.0 && mine.stats.armor > all[e].stats.piercing
                {
                    rules.org_die_armored
                } else {
                    rules.org_die
                };
                for _ in 0..attacks {
                    let chance = if defenses[e] > 0.0 {
                        defenses[e] -= 1.0;
                        rules.hit_defended
                    } else {
                        rules.hit_open
                    };
                    if dice.chance(chance) {
                        damage[e].0 += dice.roll(rules.str_die) * rules.str_damage * factor;
                        damage[e].1 += dice.roll(org_die) * rules.org_damage * factor;
                    }
                }
            }
        }
        for (i, f) in all.iter_mut().enumerate() {
            let (hp, org) = damage[i];
            let hp = hp.min(f.hp);
            let org = org.min(f.org);
            f.hp -= hp;
            f.org -= org;
            f.hp_lost += hp;
            f.org_lost += org;
            if f.place == Place::Front && (f.org <= 0.0 || f.hp <= 0.0) {
                f.place = Place::Out;
            }
        }
    };

    let mut outcome = Outcome {
        attacker_won,
        hours,
        ..Default::default()
    };
    for f in &all {
        let mp = f.hp_lost / f.stats.hp.max(1e-9)
            * f.stats.men
            * (1.0 - f.stats.trickleback.clamp(0.0, 1.0));
        let ic = f.hp_lost / f.stats.hp.max(1e-9) * rules.loss_factor * f.stats.ic;
        if f.attacker {
            outcome.attacker_mp += mp;
            outcome.attacker_hp += f.hp_lost;
            outcome.attacker_ic += ic;
        } else {
            outcome.defender_mp += mp;
            outcome.defender_hp += f.hp_lost;
            outcome.defender_ic += ic;
            outcome.defender_org += f.org_lost;
        }
    }
    outcome
}

/// Many battles with the same setup, averaged.
#[derive(Debug, Default)]
pub struct Summary {
    pub runs: usize,
    pub attacker_wins: usize,
    pub hours: f64,
    pub attacker_hp: f64,
    pub defender_hp: f64,
    pub attacker_mp: f64,
    pub defender_mp: f64,
    pub attacker_ic: f64,
    pub defender_ic: f64,
}

pub fn fight_many(setup: &Setup, runs: usize, seed: u64) -> Summary {
    let rules = Rules::read();
    let mut dice = Dice::new(seed);
    let mut s = Summary {
        runs,
        ..Default::default()
    };
    for _ in 0..runs {
        let o = fight_with(setup, &mut dice, &rules, MAX_HOURS);
        if o.attacker_won {
            s.attacker_wins += 1;
        }
        s.hours += o.hours as f64;
        s.attacker_hp += o.attacker_hp;
        s.defender_hp += o.defender_hp;
        s.attacker_mp += o.attacker_mp;
        s.defender_mp += o.defender_mp;
        s.attacker_ic += o.attacker_ic;
        s.defender_ic += o.defender_ic;
    }
    let n = runs.max(1) as f64;
    s.hours /= n;
    s.attacker_hp /= n;
    s.defender_hp /= n;
    s.attacker_mp /= n;
    s.defender_mp /= n;
    s.attacker_ic /= n;
    s.defender_ic /= n;
    s
}

/// Reads a terrain by name, for the error message listing what there is.
pub fn terrain_named(name: &str) -> std::result::Result<Terrain, String> {
    let all = Terrain::all();
    all.iter().find(|t| t.name == name).cloned().ok_or_else(|| {
        let names: Vec<_> = all.iter().map(|t| t.name.as_str()).collect();
        format!(
            "no land terrain {name} in common/terrain; there's {}",
            names.join(", ")
        )
    })
}

/// What `battle` was asked for.
pub struct Request {
    pub attacker: String,
    pub defender: String,
    pub attackers: usize,
    pub defenders: usize,
    pub terrain: String,
    pub directions: usize,
    pub runs: usize,
    pub tag: Option<String>,
    pub defender_tag: Option<String>,
    pub save: Option<std::path::PathBuf>,
}

/// A template by name: units written out (`infantry:9,artillery:3`), an AI template, or one of
/// the nation's templates in the save.
fn find_template(
    name: &str,
    game: &crate::game::Game,
    nation: Option<&crate::save::SavedNation>,
) -> Result<Division> {
    if name.contains(':') {
        let mut regiments = indexmap::IndexMap::new();
        let mut support = indexmap::IndexMap::new();
        for part in name.split(',') {
            let (unit, count) = part
                .split_once(':')
                .ok_or_else(|| Failure(format!("{part} isn't unit:count")))?;
            let unit = unit.trim();
            let count: f64 = count
                .trim()
                .parse()
                .map_err(|_| Failure(format!("{part} isn't unit:count")))?;
            let is_support = game.units.get(unit).and_then(|b| b.get("group")) == Some("support");
            let into = if is_support {
                &mut support
            } else {
                &mut regiments
            };
            *into.entry(unit.to_string()).or_insert(0.0) += count;
        }
        let mut units = regiments.clone();
        for (u, n) in &support {
            *units.entry(u.clone()).or_insert(0.0) += *n;
        }
        return Ok(Division {
            regiments,
            support,
            units,
        });
    }
    if let Some(n) = nation {
        if let Some(t) = n.templates.iter().find(|t| t.name == name && !t.obsolete) {
            return Ok(t.division.clone());
        }
    }
    let conflicts = &game.conflicts;
    if let Some(id) = conflicts
        .all_target_ids()
        .into_iter()
        .find(|&id| conflicts.target(id).name == name)
    {
        return Ok(conflicts.target(id).division.clone());
    }
    Err(Failure(format!(
        "{name} isn't an AI template{}, or units such as infantry:9,artillery:3",
        if nation.is_some() {
            " or a template in the save"
        } else {
            ""
        }
    )))
}

/// The techs a nation fights with: from the save, or what it starts with.
fn techs_of(
    tag: Option<&str>,
    game: &crate::game::Game,
    save: Option<&crate::save::Save>,
) -> Result<Option<std::collections::HashSet<String>>> {
    let Some(tag) = tag else { return Ok(None) };
    if let Some(save) = save {
        let n = save
            .nations
            .get(tag)
            .ok_or_else(|| Failure(format!("{tag} isn't in {}", save.file)))?;
        return Ok(Some(n.techs.clone()));
    }
    let start = game
        .start
        .get(tag)
        .ok_or_else(|| Failure(format!("{tag} has no history file")))?;
    Ok(Some(start.iter().cloned().collect()))
}

fn stat_line(d: &DivisionStats) -> String {
    format!(
        "{}: soft {:.1}, hard {:.1}, defense {:.1}, breakthrough {:.1}, piercing {:.1}, armor {:.1}, \
         hardness {:.0}%, organisation {:.1}, strength {:.1}, width {:.1}, {:.0} IC",
        d.name,
        d.soft,
        d.hard,
        d.defense,
        d.breakthrough,
        d.piercing,
        d.armor,
        d.hardness * 100.0,
        d.org,
        d.hp,
        d.width,
        d.ic
    )
}

/// The `battle` command.
pub fn report(r: &Request) -> Result<Vec<String>> {
    let config = crate::config::Config::load()?;
    let conflicts = crate::conflicts::Conflicts::load(&config.focuses())?;
    let game = crate::game::Game::new(conflicts);
    let save = match &r.save {
        Some(path) => Some(crate::save::Save::load(path)?),
        None => None,
    };
    let defender_tag = r.defender_tag.as_deref().or(r.tag.as_deref());
    let nation = |tag: Option<&str>| save.as_ref().zip(tag).and_then(|(s, t)| s.nations.get(t));
    let terrain = terrain_named(&r.terrain).map_err(Failure)?;
    let attack_armory =
        crate::stats::Armory::new(&game, techs_of(r.tag.as_deref(), &game, save.as_ref())?);
    let defend_armory =
        crate::stats::Armory::new(&game, techs_of(defender_tag, &game, save.as_ref())?);
    let attacker_div = find_template(&r.attacker, &game, nation(r.tag.as_deref()))?;
    let defender_div = find_template(&r.defender, &game, nation(defender_tag))?;
    let attacker = attack_armory
        .division(&r.attacker, &attacker_div)
        .map_err(Failure)?;
    let defender = defend_armory
        .division(&r.defender, &defender_div)
        .map_err(Failure)?;

    let mut lines = Vec::new();
    let whose = |tag: Option<&str>| match (tag, &save) {
        (Some(t), Some(s)) => format!("{t}'s techs in {}", s.file),
        (Some(t), None) => format!("{t}'s starting techs"),
        (None, _) => "base equipment, no techs".to_string(),
    };
    lines.push(format!(
        "Attacker, {}: {}",
        whose(r.tag.as_deref()),
        stat_line(&attacker)
    ));
    lines.push(format!(
        "Defender, {}: {}",
        whose(defender_tag),
        stat_line(&defender)
    ));
    for (label, armory, div) in [
        ("attacker", &attack_armory, &attacker_div),
        ("defender", &defend_armory, &defender_div),
    ] {
        let used: Vec<String> = armory
            .versions_used(div)
            .into_iter()
            .map(|(a, v)| if a == v { a } else { format!("{a} as {v}") })
            .collect();
        lines.push(format!("   {label}'s equipment: {}", used.join(", ")));
    }
    let setup = Setup {
        attackers: vec![&attacker; r.attackers],
        defenders: vec![&defender; r.defenders],
        terrain: terrain.clone(),
        directions: r.directions.max(1),
    };
    let s = fight_many(&setup, r.runs, 0x5eed);
    let width = terrain.width + (setup.directions - 1) as f64 * terrain.extra_width;
    lines.push(format!(
        "{} x {} attacking {} x {} in {} (width {width}, attack {:+.0}%), {} battles:",
        r.attackers,
        attacker.name,
        r.defenders,
        defender.name,
        terrain.name,
        terrain.attack * 100.0,
        s.runs
    ));
    lines.push(format!(
        "   the attacker wins {:.0}%, after {:.0} hours on average",
        s.attacker_wins as f64 / s.runs.max(1) as f64 * 100.0,
        s.hours
    ));
    lines.push(format!(
        "   equipment lost: attacker {:.1} IC ({:.1} strength), defender {:.1} IC ({:.1} strength)",
        s.attacker_ic, s.attacker_hp, s.defender_ic, s.defender_hp
    ));
    lines.push(format!(
        "   estimated manpower lost: attacker {:.2}, defender {:.2}",
        s.attacker_mp, s.defender_mp
    ));
    if s.attacker_ic > 0.0 {
        lines.push(format!(
            "   the defender loses {:.2} IC for each IC the attacker loses",
            s.defender_ic / s.attacker_ic
        ));
    }
    lines.push(
        "Not in it: night, entrenchment, planning, rivers, forts, supply, air, generals, tactics, \
         experience, national spirits and support companies' battalion_mult. The stats rules \
         listed in src/stats.rs aren't measured yet."
            .to_string(),
    );
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn division(soft: f64, piercing: f64, armor: f64, org: f64, hp: f64) -> DivisionStats {
        DivisionStats {
            name: "test".into(),
            soft,
            piercing,
            armor,
            org,
            hp,
            width: 10.0,
            breakthrough: 50.0,
            ..Default::default()
        }
    }

    /// Measured in game: a 60-attack division against one with no defense or attack and 10 armor, as
    /// fractions of 80 organisation and 125 strength lost a day. The defender is made too big
    /// to retreat, so the hours run on.
    fn measured_day(piercing: f64) -> (f64, f64) {
        let attacker = division(60.0, piercing, 0.0, 60.0, 125.0);
        let defender = division(0.0, 0.0, 10.0, 1e9, 1e9);
        let setup = Setup {
            attackers: vec![&attacker],
            defenders: vec![&defender],
            terrain: Terrain {
                name: "test".into(),
                width: 80.0,
                extra_width: 20.0,
                attack: 0.0,
            },
            directions: 1,
        };
        let days = 400;
        let o = fight_with(&setup, &mut Dice::new(7), &Rules::read(), days * 24);
        let days = days as f64;
        (o.defender_org / 80.0 / days, o.defender_hp / 125.0 / days)
    }

    #[test]
    fn piercing_table_matches_the_defines() {
        let rules = Rules::read();
        assert_eq!(rules.piercing_factor(20.0, 10.0), 1.0);
        assert_eq!(rules.piercing_factor(8.0, 10.0), 0.8);
        assert_eq!(rules.piercing_factor(4.0, 10.0), 0.5);
        assert_eq!(rules.piercing_factor(5.0, 0.0), 1.0);
    }

    /// In game, 6 attacks an hour at 40% hit 2.4 times, for 2.5 x 0.053 organisation of 80 and
    /// 1.5 x 0.06 strength of 125 each: 0.0954 and 0.0415 a day, 2.30 apart (battle 1 measured
    /// 2.30 at an average 65 attack). Battles 2 and 3 did 0.8 and 0.5 of battle 1's damage.
    #[test]
    fn damage_a_day_matches_the_game() {
        let (org, hp) = measured_day(20.0);
        assert!((org - 0.0954).abs() < 0.003, "organisation {org}");
        assert!((hp - 0.0415).abs() < 0.0015, "strength {hp}");
        assert!((org / hp - 2.30).abs() < 0.08, "ratio {}", org / hp);
        let (org2, hp2) = measured_day(8.0);
        assert!((org2 / org - 0.8).abs() < 0.04 && (hp2 / hp - 0.8).abs() < 0.04);
        let (org3, hp3) = measured_day(4.0);
        assert!((org3 / org - 0.5).abs() < 0.04 && (hp3 / hp - 0.5).abs() < 0.04);
    }
}
