//! Observer production audits and fixed-budget factory construction scenarios.
use crate::{
    cost::Costs,
    defines::Defines,
    encounters::day,
    files::in_mod,
    pdx::{parse_shared, Failure, Result},
    run::runs_in,
    save::{each_save, SavedNation},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(required=true,num_args=1..)]
    batches: Vec<PathBuf>,
    #[arg(long)]
    tag: Option<String>,
    /// Reserve as a percentage of field requirements, in addition to queued divisions
    #[arg(long, default_value_t = 25)]
    reserve: u32,
    /// Construction speed including infrastructure, as a percent of base
    #[arg(long, default_value_t = 100)]
    speed: u32,
    /// Fraction of new civilian capacity available for construction, in percent
    #[arg(long,default_value_t=80,value_parser=clap::value_parser!(u32).range(0..=100))]
    available: u32,
    /// Years after the first save
    #[arg(long,default_value_t=9,value_parser=clap::value_parser!(u32).range(1..=20))]
    years: u32,
}

#[derive(Default)]
struct Item {
    need: f64,
    held: f64,
    queue: f64,
    stock: f64,
    own: f64,
    ic: f64,
    lines: usize,
}
impl Item {
    fn shortage(&self) -> f64 {
        (self.need - self.held - self.stock).max(0.)
    }
    fn surplus(&self, reserve: f64) -> f64 {
        if self.own == 0. || self.need + self.queue == 0. {
            return 0.;
        }
        (self.stock - (self.need - self.held).max(0.) - self.queue - self.need * reserve)
            .clamp(0., self.own)
            * self.ic
            / self.own
    }
}
#[derive(Default)]
struct Audit {
    months: usize,
    eligible: usize,
    flagged: usize,
    active: f64,
    measured: usize,
    eff: f64,
    switches: usize,
    drops: usize,
    gap: f64,
    deficits: BTreeMap<String, (usize, usize)>,
    issues: BTreeMap<(String, String), (usize, f64, usize)>,
}
type Lines = HashMap<String, (String, usize, f64)>;
fn loss(old: &(String, usize, f64), new: &(String, usize, f64)) -> Option<f64> {
    if old.0 == new.0 || old.1 != new.1 {
        return None;
    }
    Some((old.2 - new.2).max(0.))
}
impl Audit {
    fn add(
        &mut self,
        n: &SavedNation,
        previous: Option<&Lines>,
        types: &HashMap<&str, &str>,
        reserve: f64,
    ) {
        let e = &n.economy;
        self.months += 1;
        self.active += e.active_mils;
        for (id, line) in &e.efficiencies {
            self.measured += line.1;
            self.eff += line.2;
            if let Some(delta) = previous
                .and_then(|p| p.get(id))
                .and_then(|old| loss(old, line))
            {
                self.switches += 1;
                if delta > 0. {
                    self.drops += 1;
                    self.gap += Costs::get().daily_ic(delta)
                }
            }
        }
        let costs = Costs::get();
        let mut items = BTreeMap::<String, Item>::new();
        if n.readiness.fielded.len() != n.size() {
            return;
        }
        for u in &n.readiness.fielded {
            let Some(req) = costs.requirements(&u.template.division) else {
                return;
            };
            for (k, x) in req {
                items.entry(k).or_default().need += x
            }
            for (k, _, x) in &u.gear {
                items.entry(k.clone()).or_default().held += x
            }
        }
        for t in &n.training {
            let Some(tpl) = &t.template else { return };
            let Some(req) = costs.requirements(&tpl.division) else {
                return;
            };
            for (k, x) in req {
                items.entry(k).or_default().queue += x * t.amount as f64
            }
        }
        for (v, x) in &e.inventory {
            if let Some(&k) = types.get(v.as_str()) {
                let it = items.entry(k.to_string()).or_default();
                it.stock += x;
                let own = n.stock.get(v).copied().unwrap_or_default();
                it.own += own;
                it.ic += costs.version_ic(k, v) * own;
            }
        }
        for (v, x) in &n.lines {
            if let Some(&k) = types.get(v.as_str()) {
                items.entry(k.to_owned()).or_default().lines += x;
            }
        }
        self.eligible += 1;
        let Some((short, _)) = items
            .iter()
            .filter(|(_, i)| i.need > 0. && i.shortage() > 0.1 * i.need)
            .max_by(|(_, a), (_, b)| (a.shortage() / a.need).total_cmp(&(b.shortage() / b.need)))
        else {
            return;
        };
        let mut flag = false;
        for (k, i) in &items {
            let excess = i.surplus(reserve);
            if excess > 0. && i.lines > 0 && k != short {
                let v = self.issues.entry((k.clone(), short.clone())).or_default();
                v.0 += 1;
                v.1 = v.1.max(excess);
                v.2 += i.lines;
                flag = true;
            }
        }
        if flag {
            let v = self.deficits.entry(short.clone()).or_default();
            v.0 += 1;
            v.1 += items[short].lines;
        }
        self.flagged += flag as usize;
    }
    fn print(&self, tag: &str) {
        let percent = |a: f64, b: f64| {
            if b > 0. {
                format!("{:.1}%", a * 100. / b)
            } else {
                "-".to_owned()
            }
        };
        println!("{tag} {} snapshots, efficiency {} (coverage {}), design changes {} with {} drops, mean base IC/day gap per drop {:.2}, surplus production during shortages {}/{}",self.months,percent(self.eff,self.measured as f64),percent(self.measured as f64,self.active),self.switches,self.drops,self.gap/self.drops.max(1) as f64,self.flagged,self.eligible);
        let mut deficits: Vec<_> = self.deficits.iter().collect();
        deficits.sort_by_key(|(_, v)| std::cmp::Reverse(v.0));
        for (k, (times, fac)) in deficits.into_iter().take(3) {
            println!(
                "  largest relative shortage {k}: {times} observations, {:.1} factories on average",
                *fac as f64 / *times as f64
            );
        }
        let mut rows: Vec<_> = self.issues.iter().collect();
        rows.sort_by_key(|(_, v)| std::cmp::Reverse(v.2));
        for ((k, s), (n, peak, fac)) in rows.into_iter().take(5) {
            println!("  {k} while short {s}: {n} observations, {:.1} factories on average, peak surplus {peak:.0} IC",*fac as f64/ *n as f64)
        }
    }
}

struct Rules {
    civ: f64,
    mil: f64,
    speed: f64,
    available: f64,
    cap: f64,
}
impl Rules {
    fn load(o: &Options) -> Result<Self> {
        let file = parse_shared(&in_mod(&["common", "buildings", "00_buildings.txt"]))?;
        let buildings = file.get_block("buildings");
        let cost = |k: &str| {
            buildings
                .get_block(k)
                .get("base_cost")
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|x| *x > 0.)
                .ok_or_else(|| Failure(format!("Missing cost {k}")))
        };
        Ok(Self {
            civ: cost("industrial_complex")?,
            mil: cost("arms_factory")?,
            speed: Defines::get().num("NProduction.BASE_FACTORY_SPEED") * o.speed as f64 / 100.,
            cap: Defines::get()
                .num("NProduction.MAX_CIV_FACTORIES_PER_LINE")
                .max(1.),
            available: o.available as f64 / 100.,
        })
    }
    fn simulate(&self, start: f64, first: usize, days: usize) -> (usize, usize, usize) {
        self.replay(start, first, &vec![[self.speed; 2]; days])
    }
    fn replay(&self, start: f64, first: usize, rates: &[[f64; 2]]) -> (usize, usize, usize) {
        self.with_grants(start, first, rates, &BTreeMap::new())
    }
    fn with_grants(
        &self,
        start: f64,
        first: usize,
        rates: &[[f64; 2]],
        grants: &BTreeMap<usize, [usize; 2]>,
    ) -> (usize, usize, usize) {
        let mut bonus = [0usize; 2];
        let (mut civ, mut mil, mut total) = (0, 0, 0);
        let mut projects = Vec::<(bool, f64)>::new();
        for (day, rate) in rates.iter().enumerate() {
            if let Some(g) = grants.get(&day) {
                bonus[0] += g[0];
                bonus[1] += g[1];
            }
            total += mil + bonus[1];
            let mut builders = start + (civ + bonus[0]) as f64 * self.available;
            let mut slot = 0;
            while builders > 0. {
                if projects.len() == slot {
                    projects.push((civ + projects.iter().filter(|x| x.0).count() < first, 0.));
                }
                let assigned = builders.min(self.cap);
                let kind = usize::from(!projects[slot].0);
                projects[slot].1 += assigned * rate[kind];
                builders -= assigned;
                slot += 1;
            }
            projects.retain(|&(civilian, work)| {
                if work < if civilian { self.civ } else { self.mil } {
                    return true;
                }
                if civilian {
                    civ += 1
                } else {
                    mil += 1
                }
                false
            });
        }
        (civ, mil, total)
    }
    fn observed(&self, h: &crate::construction::History) {
        if h.start <= 0. || h.rates.is_empty() {
            return;
        }
        let direct = |n| self.with_grants(h.start, n, &h.rates, &h.grants);
        let selected = (0..=20)
            .map(direct)
            .max_by_key(|x| (x.2, std::cmp::Reverse(x.0)))
            .unwrap();
        println!("Direct instant reward scenario assuming eligible states and successful grants at detection: {} civ, {} mil. Military factory-days with 0/1/5/10/20 civs first: {:?}. Best {} civ first, {} days.",h.grants.values().map(|x|x[0]).sum::<usize>(),h.grants.values().map(|x|x[1]).sum::<usize>(),[0,1,5,10,20].map(|n|direct(n).2),selected.0,selected.2);
        let run = |n| self.replay(h.start, n, &h.rates);
        let best = (0..=20)
            .map(run)
            .max_by_key(|x| (x.2, std::cmp::Reverse(x.0)))
            .unwrap();
        println!("Historical speed scenario over {} days, fixed opening builders plus simulated civs. Days with observed rates: civ {}, mil {}. Other days use last known rate or initial fallback.",h.rates.len(),h.coverage[0],h.coverage[1]);
        println!("  New military factory-days with 0/1/5/10/20 civs first: {:?}. Best {} civ, {} mil, {} factory-days.",[0,1,5,10,20].map(|n|run(n).2),best.0,best.1,best.2);
    }
    fn print(&self, n: &SavedNation, years: u32) {
        let start = n.economy.building_civs + n.economy.building_mils;
        if start <= 0. {
            println!(
                "{} no active factory builders at the first checkpoint",
                n.tag
            );
            return;
        }
        println!(
            "{} {:.0} starting builders, {:.1} work/day each, {:.0}% new civ availability",
            n.tag,
            start,
            self.speed,
            self.available * 100.
        );
        for year in [1, 3, 5, years]
            .into_iter()
            .filter(|&y| y <= years)
            .collect::<std::collections::BTreeSet<_>>()
        {
            let run = |first| self.simulate(start, first, year as usize * 365);
            let base = run(0);
            let one = run(1);
            let best = (0..=20)
                .map(run)
                .max_by_key(|x| (x.2, std::cmp::Reverse(x.0)))
                .unwrap();
            println!("  +{year}y new military factory-days: mil first {}, one civ first {}, best {} civ then {} mil = {} days ({:.0} base IC at full efficiency)",base.2,one.2,best.0,best.1,best.2,Costs::get().daily_ic(best.2 as f64));
        }
    }
}
impl Options {
    pub fn run(self) -> Result<()> {
        let rules = Rules::load(&self)?;
        let config = crate::construction::Config::load()?;
        let catalog = self
            .tag
            .as_ref()
            .map(|_| crate::focus_history::Catalog::load());
        if let Some(c) = &catalog {
            println!("Focus/event scripts skipped: {}", c.skipped)
        }
        let types = Costs::get().archetypes();
        let mut seen = HashSet::new();
        for batch in &self.batches {
            for run in runs_in(batch) {
                let files: Vec<_> = run
                    .saves
                    .into_iter()
                    .filter(|p| {
                        p.metadata()
                            .and_then(|m| m.modified())
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|d| d.as_secs() > 20)
                    })
                    .collect();
                if files.is_empty() || !seen.insert(files[0].canonicalize()?) {
                    continue;
                }
                println!(
                    "{} run {} ({} saves)",
                    batch.display(),
                    run.run,
                    files.len()
                );
                let mut history = crate::construction::History::default();
                let mut audits = BTreeMap::<String, Audit>::new();
                let mut previous = HashMap::new();
                let mut date: Option<i64> = None;
                each_save(&files, Some(&types), |file, save| {
                    let now = day(&save.date).filter(|_| save.observing).ok_or_else(|| {
                        Failure(format!("Invalid observer save {}", file.display()))
                    })?;
                    if !date.is_some_and(|d| (28..=31).contains(&(now - d))) {
                        previous.clear()
                    }
                    let mut current = HashMap::new();
                    for (tag, n) in &save.nations {
                        if self
                            .tag
                            .as_ref()
                            .is_some_and(|t| !t.eq_ignore_ascii_case(tag))
                            || n.economy.assets.states == 0.
                        {
                            continue;
                        }
                        if date.is_none() && self.tag.is_some() {
                            rules.print(n, self.years)
                        }
                        if let Some(cat) = &catalog {
                            history.add(
                                &config,
                                cat,
                                self.speed as f64 / 100.,
                                n,
                                &save.date,
                                now - date.unwrap_or(now),
                            );
                        }
                        audits.entry(tag.clone()).or_default().add(
                            n,
                            previous.get(tag),
                            &types,
                            self.reserve as f64 / 100.,
                        );
                        current.insert(tag.clone(), n.economy.efficiencies.clone());
                    }
                    date = Some(now);
                    previous = current;
                    Ok(())
                })?;
                if self.tag.is_some() {
                    history.print(&config);
                    rules.observed(&history)
                }
                if audits.is_empty() {
                    println!("No matching countries")
                }
                let mut rows: Vec<_> = audits.iter().collect();
                rows.sort_by_key(|(_, a)| std::cmp::Reverse(a.flagged));
                for (tag, a) in rows.into_iter().take(15) {
                    a.print(tag)
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn completion_earns_output_next_day() {
        let r = Rules {
            civ: 10.,
            mil: 5.,
            speed: 5.,
            cap: 15.,
            available: 1.,
        };
        assert_eq!(r.simulate(1., 0, 3), (0, 3, 3));
        assert_eq!(
            r.with_grants(1., 0, &[[5.; 2]; 3], &BTreeMap::from([(1, [0, 2])]))
                .2,
            7
        );
        assert_eq!(r.simulate(1., 1, 4), (1, 2, 1));
        let capped = Rules { cap: 1., ..r };
        assert_eq!(capped.simulate(2., 1, 2), (1, 2, 1));
    }
    #[test]
    fn protect_reserves_queue_and_foreign_gear() {
        let mut i = Item {
            need: 100.,
            held: 80.,
            stock: 80.,
            own: 10.,
            ic: 30.,
            queue: 20.,
            lines: 1,
        };
        assert_eq!(i.surplus(0.25), 30.);
        i.queue = 40.;
        assert_eq!(i.surplus(0.25), 0.);
    }
    #[test]
    fn replay_uses_building_specific_rates() {
        let r = Rules {
            civ: 10.,
            mil: 5.,
            speed: 1.,
            available: 1.,
            cap: 15.,
        };
        assert_eq!(
            r.replay(1., 1, &[[10., 0.], [0., 2.5], [0., 0.]]),
            (1, 1, 1)
        );
    }
    #[test]
    fn ignore_resized_lines() {
        assert_eq!(loss(&("a".into(), 2, 1.), &("b".into(), 1, 0.1)), None);
    }
}
