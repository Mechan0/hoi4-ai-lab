//! State construction observations, checkpoint backtests and local project sequencing.
use crate::{
    defines::Defines,
    files::in_mod,
    pdx::{parse_shared, Failure, Result},
    save::Economy,
};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct Project {
    pub id: String,
    pub kind: usize,
    pub state: u32,
    pub count: f64,
    pub speed: f64,
    pub cost: f64,
    pub done: f64,
    pub amount: usize,
}
pub struct Config {
    cap: usize,
    effect: f64,
    infra_cost: f64,
    base: f64,
}
impl Config {
    pub fn load() -> Result<Self> {
        let file = parse_shared(&in_mod(&["common", "buildings", "00_buildings.txt"]))?;
        let block = file.get_block("buildings").get_block("infrastructure");
        let cap = block
            .get_block("level_cap")
            .get("state_max")
            .and_then(|s| s.parse().ok())
            .filter(|x| *x > 0)
            .ok_or_else(|| Failure("Invalid infrastructure cap".into()))?;
        let infra_cost = block
            .get("base_cost")
            .and_then(|s| s.parse().ok())
            .filter(|x| *x > 0.)
            .ok_or_else(|| Failure("Invalid infrastructure cost".into()))?;
        let d = Defines::get();
        Ok(Self {
            cap,
            infra_cost,
            effect: d.num("NProduction.INFRA_MAX_CONSTRUCTION_COST_EFFECT"),
            base: d.num("NProduction.BASE_FACTORY_SPEED"),
        })
    }
    fn factor(&self, level: usize) -> f64 {
        1. + self.effect * level as f64 / self.cap as f64
    }
    fn plan(&self, p: &Project, level: usize, infra_rate: f64, qty: usize) -> (usize, f64, f64) {
        let direct = (p.cost / p.speed).ceil() * qty as f64;
        let mut best = (0, direct, direct);
        let mut setup = 0.;
        for l in level..self.cap {
            setup += (self.infra_cost / (p.count * infra_rate * self.factor(l))).ceil();
            let duration = setup
                + (p.cost * self.factor(level) / (p.speed * self.factor(l + 1))).ceil()
                    * qty as f64;
            if duration < best.2 {
                best = (l + 1 - level, direct, duration)
            }
        }
        best
    }
}

#[derive(Default)]
pub struct History {
    pub grants: BTreeMap<usize, [usize; 2]>,
    pub start: f64,
    pub rates: Vec<[f64; 2]>,
    pub coverage: [usize; 2],
    last: Option<([f64; 2], [bool; 2])>,
    interrupted: bool,
    previous: BTreeMap<String, (Project, usize)>,
    yearly: BTreeMap<(i64, usize), [f64; 4]>,
    check: [[f64; 6]; 5],
    context: crate::focus_history::Context,
    infra: [f64; 2],
    first: BTreeMap<(usize, u32), (Project, usize, String, Option<f64>)>,
}
const NAME: [&str; 3] = ["civilian", "military", "infrastructure"];
impl History {
    pub fn add(
        &mut self,
        c: &Config,
        cat: &crate::focus_history::Catalog,
        fallback: f64,
        n: &crate::save::SavedNation,
        date: &str,
        days: i64,
    ) {
        let e: &Economy = &n.economy;
        if let Some((rates, known)) = self.last {
            if !(28..=31).contains(&days) {
                self.interrupted = true
            }
            if !self.interrupted {
                for j in 0..2 {
                    self.coverage[j] += known[j] as usize * days as usize
                }
                self.rates
                    .extend(std::iter::repeat(rates).take(days as usize));
            }
        } else {
            self.start = e.building_civs + e.building_mils;
        }
        let mut budget = [[0.; 2]; 2];
        let group = self.context.update(cat, n, date, days);
        if !self.interrupted && self.context.additions != [0, 0] {
            self.grants.insert(self.rates.len(), self.context.additions);
        }
        let check = &mut self.check[group];
        let mut next = BTreeMap::new();
        for p in &e.projects {
            let Some(&(level, healthy)) = e.assets.infrastructure.get(&p.state) else {
                continue;
            };
            if level != healthy || level > c.cap || p.speed <= 0. || p.count <= 0. || p.cost <= 0. {
                continue;
            }
            let year = date
                .split('.')
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let row = self.yearly.entry((year, p.kind)).or_default();
            row[0] += 1.;
            row[1] += p.count;
            row[2] += p.speed;
            row[3] += p.speed / c.factor(level);
            if p.kind == 2 {
                self.infra[0] += p.speed / c.factor(level);
                self.infra[1] += p.count;
            } else {
                budget[p.kind][0] += p.speed;
                budget[p.kind][1] += p.count;
                let rate = (self.infra[1] > 0.).then(|| self.infra[0] / self.infra[1]);
                self.first
                    .entry((p.kind, p.state))
                    .or_insert_with(|| (p.clone(), level, date.to_string(), rate));
            }
            if let Some((old, l)) = self.previous.get(&p.id) {
                if (28..=31).contains(&days)
                    && *l == level
                    && old.kind == p.kind
                    && old.state == p.state
                    && old.count == p.count
                    && old.cost == p.cost
                    && old.amount >= p.amount
                {
                    let observed = p.done - old.done + (old.amount - p.amount) as f64 * p.cost;
                    if observed >= 0. {
                        check[0] += 1.;
                        check[1] += (observed - old.speed * days as f64).abs();
                        check[2] += (observed - c.base * p.count * days as f64).abs();
                        check[3] += observed;
                        check[4] += (old.amount > p.amount) as u8 as f64;
                        check[5] += ((old.done + old.speed * days as f64 >= old.cost)
                            == (old.amount > p.amount)) as u8
                            as f64;
                    }
                }
            }
            next.insert(p.id.clone(), (p.clone(), level));
        }
        let mut rates = self.last.map_or([c.base * fallback; 2], |x| x.0);
        for j in 0..2 {
            if budget[j][1] > 0. {
                rates[j] = budget[j][0] / budget[j][1]
            }
        }
        self.last = Some((rates, budget.map(|v| v[1] > 0.)));
        self.previous = next;
    }
    pub fn print(&self, c: &Config) {
        println!("Observed annual construction: year, type, line observations, effective speed / base, after removing infrastructure");
        for (&(year, k), &[n, count, speed, other]) in &self.yearly {
            println!(
                "  {year} {} {n:.0} {:.3}x {:.3}x",
                NAME[k],
                speed / count / c.base,
                other / count / c.base
            )
        }
        println!(
            "Focus chronology (possible rewards and event paths, including conditional branches)"
        );
        for line in &self.context.log {
            println!("  {line}")
        }
        for (i, label) in [
            "no detected change",
            "focus change",
            "event queue change or linked pending",
            "idea change",
            "focus with potential factory or infrastructure grant",
        ]
        .iter()
        .enumerate()
        {
            let [n, measured, base, work, completed, correct] = self.check[i];
            println!("  {label}: {} monthly intervals", self.context.months[i]);
            if work > 0. {
                println!("  Matched monthly lines {n:.0}, progress absolute error / work: previous speed {:.2}%, base {:.2}%, crossed a completion {completed:.0}, correct crossing predictions {correct:.0}/{n:.0}",100.*measured/work,100.*base/work)
            }
        }
        println!("Local scenarios from scratch at first observed speed, holding staff fixed. Infrastructure uses prior measured rate or base. Hypothetical slots.");
        for k in 0..2 {
            for qty in [3, 6, 10] {
                let mut plans = Vec::new();
                for ((kind, state), (p, l, date, rate)) in &self.first {
                    if *kind != k {
                        continue;
                    }
                    let (steps, direct, best) = c.plan(p, *l, rate.unwrap_or(c.base), qty);
                    plans.push((
                        direct - best,
                        *state,
                        steps,
                        *l,
                        date,
                        rate.is_some(),
                        direct,
                        best,
                    ));
                }
                plans.sort_by(|a, b| b.0.total_cmp(&a.0));
                if let Some(&(gain, state, steps, l, date, known, direct, best)) = plans.first() {
                    let faster = plans.iter().filter(|x| x.0 > 0.).count();
                    println!(
                        "  {qty} {}: infra faster in {faster}/{} states",
                        NAME[k],
                        plans.len()
                    );
                    if gain > 0. {
                        println!("    best state {state} on {date}, infra {l} +{steps}: {direct:.0} -> {best:.0} days ({} infra speed)",if known{"measured"}else{"base"})
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn infrastructure_must_pay_for_itself() {
        let c = Config {
            cap: 10,
            effect: 1.,
            infra_cost: 3000.,
            base: 5.,
        };
        let p = Project {
            id: String::new(),
            kind: 0,
            state: 1,
            count: 15.,
            speed: 75.,
            cost: 10800.,
            done: 0.,
            amount: 1,
        };
        assert_eq!(c.plan(&p, 0, 5., 1).0, 0);
        assert!(c.plan(&p, 0, 5., 10).0 > 0);
        assert_eq!(c.plan(&p, 10, 5., 10).0, 0);
    }
}
