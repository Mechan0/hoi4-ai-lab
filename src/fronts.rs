//! Monthly province exposure and subsequent control changes.
use crate::cost::Costs;
use crate::encounters::day;
use crate::field::Model;
use crate::files::{in_mod, list_files};
use crate::pdx::{parse_shared, Failure, Result};
use crate::run::runs_in;
use crate::save::{each_save, Save};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;

type Id = u32;
#[derive(Default)]
struct Map {
    protection: HashMap<Id, f64>,
    widths: HashMap<Id, (f64, f64)>,
    state: HashMap<Id, Id>,
    edges: HashMap<Id, HashSet<Id>>,
}

impl Map {
    fn link(&mut self, a: Id, b: Id, open: bool) {
        if a == b || !self.state.contains_key(&a) || !self.state.contains_key(&b) {
            return;
        }
        for (x, y) in [(a, b), (b, a)] {
            let adj = self.edges.entry(x).or_default();
            if open {
                adj.insert(y);
            } else {
                adj.remove(&y);
            }
        }
    }
    fn load() -> Result<Self> {
        let mut map = Self::default();
        let read = |file: &str| std::fs::read(in_mod(&["map", file]));
        let penalties: HashMap<_, _> = crate::battle::Terrain::all()
            .into_iter()
            .map(|t| (t.name, (-t.attack, t.width, t.extra_width)))
            .collect();
        let mut colors = HashMap::new();
        for line in String::from_utf8_lossy(&read("definition.csv")?).lines() {
            let cols: Vec<_> = line.split(';').collect();
            if cols.get(4) != Some(&"land") {
                continue;
            }
            let byte = |i: usize| cols[i].parse::<u8>().ok();
            if let (Ok(id), Some(r), Some(g), Some(b)) =
                (cols[0].parse::<Id>(), byte(1), byte(2), byte(3))
            {
                if let Some(&(prot, w, ew)) = cols.get(6).and_then(|name| penalties.get(*name)) {
                    map.protection.insert(id, prot);
                    map.widths.insert(id, (w, ew));
                }
                colors.insert([b, g, r], id);
            }
        }
        for file in list_files(&in_mod(&["history", "states"])) {
            let root = parse_shared(&file)?;
            let Some(s) = root.get_block_ref("state") else {
                continue;
            };
            if s.get("impassable") == Some("yes") {
                continue;
            }
            if let Some(state) = s.get("id").and_then(|v| v.parse().ok()) {
                for id in s.get_block("provinces").keys() {
                    if let Ok(id) = id.parse() {
                        map.state.insert(id, state);
                    }
                }
            }
        }
        let bmp = read("provinces.bmp")?;
        let invalid = || Failure("Expected an uncompressed 24-bit province bitmap".into());
        if bmp.len() < 54 || &bmp[..2] != b"BM" || bmp[28..34] != [24, 0, 0, 0, 0, 0] {
            return Err(invalid());
        }
        let number = |i: usize| u32::from_le_bytes(bmp[i..i + 4].try_into().unwrap()) as usize;
        let (offset, w, h) = (number(10), number(18), number(22));
        let stride = (3 * w + 3) & !3;
        if w == 0 || h == 0 || offset > bmp.len() || h > (bmp.len() - offset) / stride {
            return Err(invalid());
        }
        let mut above = vec![0; w];
        for row in bmp[offset..].chunks_exact(stride).take(h) {
            let mut left = 0;
            for (x, p) in row[..3 * w].chunks_exact(3).enumerate() {
                let id = *colors.get(&[p[0], p[1], p[2]]).unwrap_or(&0);
                if id != 0 {
                    map.link(id, left, true);
                    map.link(id, above[x], true);
                }
                above[x] = id;
                left = id;
            }
        }
        for line in String::from_utf8_lossy(&read("adjacencies.csv")?).lines() {
            let mut fields = line.split(';');
            let mut id = || fields.next()?.parse::<Id>().ok();
            if let (Some(a), Some(b)) = (id(), id()) {
                match fields.next() {
                    Some("sea") => map.link(a, b, true),
                    Some("impassable") => map.link(a, b, false),
                    _ => {}
                }
            }
        }
        if map.edges.is_empty() {
            return Err(invalid());
        }
        Ok(map)
    }

    fn distances(
        &self,
        seeds: impl Iterator<Item = Id>,
        owned: &HashSet<Id>,
    ) -> HashMap<Id, usize> {
        let mut q = VecDeque::new();
        let mut distance = HashMap::new();
        for p in seeds {
            q.push_back(p);
            distance.insert(p, 0);
        }
        while let Some(p) = q.pop_front() {
            let next = distance[&p] + 1;
            for &other in self.edges.get(&p).into_iter().flatten() {
                if owned.contains(&other) && !distance.contains_key(&other) {
                    distance.insert(other, next);
                    q.push_back(other);
                }
            }
        }
        distance
    }
}

#[derive(Default)]
struct Stack {
    ids: Vec<String>,
    def: f64,
    attack: f64,
    speed: f64,
    known: usize,
}
#[derive(Default)]
struct Frame {
    date: String,
    control: HashMap<Id, String>,
    stacks: HashMap<(String, Id), Stack>,
    wars: HashMap<String, BTreeMap<String, String>>,
    world: HashSet<String>,
    capitals: HashMap<String, Id>,
    split: HashSet<String>,
    valid: HashSet<String>,
}
impl Frame {
    fn read(
        map: &Map,
        save: &Save,
        model: &Model,
        rosters: Option<&std::collections::BTreeMap<String, Vec<crate::stats::DivisionStats>>>,
    ) -> Self {
        let mut states = HashMap::new();
        let mut f = Self {
            date: save.date.clone(),
            control: HashMap::new(),
            stacks: HashMap::new(),
            wars: HashMap::new(),
            world: HashSet::new(),
            capitals: HashMap::new(),
            split: HashSet::new(),
            valid: HashSet::new(),
        };
        for n in save.nations.values() {
            for &s in &n.economy.assets.controlled {
                states.insert(s, &n.tag);
            }
            if let Some(id) = n.capital {
                f.capitals.insert(n.tag.clone(), id);
            }
            if n.economy.assets.states > 0. {
                if let Some(t) = &n.original_tag {
                    if t != &n.tag {
                        f.split.insert(t.clone());
                        f.split.insert(n.tag.clone());
                    }
                }
            }
            f.world.extend(n.readiness.identities.keys().cloned());
            if !n.relations.is_empty() {
                f.wars.insert(
                    n.tag.clone(),
                    n.relations
                        .iter()
                        .map(|(k, r)| (k.clone(), r.start.clone()))
                        .collect(),
                );
            }
            let units = &n.readiness.fielded;
            if units.len() != n.size()
                || units
                    .iter()
                    .any(|u| u.location.is_none() || u.identity.is_empty())
            {
                continue;
            }
            let fresh;
            let roster = match rosters {
                Some(known) => known.get(&n.tag),
                None => {
                    fresh = model.roster(n);
                    fresh.as_ref()
                }
            };
            if n.size() > 0 && roster.is_none() {
                continue;
            }
            f.valid.insert(n.tag.clone());
            for (u, d) in units.iter().zip(roster.into_iter().flatten()) {
                let stack = f
                    .stacks
                    .entry((n.tag.clone(), u.location.unwrap()))
                    .or_default();
                stack.ids.push(u.identity.clone());
                stack.def += d.defense;
                stack.attack += d.soft;
                if let Some(speed) = model.speed(u) {
                    stack.speed += speed;
                    stack.known += 1;
                }
            }
        }
        for (&p, s) in &map.state {
            if let Some(controller) = save.controllers.get(&p).or_else(|| states.get(s).copied()) {
                f.control.insert(p, controller.clone());
            }
        }
        f
    }
}

/// How each nation's divisions stood along its border with each other nation, for other reports.
pub struct Frontage {
    map: Map,
}

/// One nation's border with another: provinces it controls next to the other's, its divisions in
/// them, and those where more of the other's divisions stand next to it than its own in it.
#[derive(Clone, Copy, Default)]
pub struct Border {
    pub provinces: usize,
    pub divisions: usize,
    pub outnumbered: usize,
    pub empty: usize,
    pub terrain_count: usize,
    pub protection: f64,
    pub width_sum: f64,
    pub extra_width_sum: f64,
}

impl Frontage {
    pub fn load() -> Result<Self> {
        Ok(Self { map: Map::load()? })
    }

    /// Borders together with unit identities stationed on or within two friendly hops of each border.
    pub fn borders_and_units(
        &self,
        save: &Save,
        model: &Model,
        rosters: &std::collections::BTreeMap<String, Vec<crate::stats::DivisionStats>>,
    ) -> (
        HashMap<(String, String), Border>,
        HashMap<(String, String), HashSet<String>>,
    ) {
        let f = Frame::read(&self.map, save, model, Some(rosters));
        let count = |t: &str, p: Id| f.stacks.get(&(t.to_owned(), p)).map_or(0, |s| s.ids.len());
        let mut out: HashMap<(String, String), Border> = HashMap::new();
        let mut seeds: HashMap<(String, String), Vec<Id>> = HashMap::new();
        for (&p, t) in &f.control {
            if !f.valid.contains(t) {
                continue;
            }
            let mut across: HashMap<&String, usize> = HashMap::new();
            for q in self.map.edges.get(&p).into_iter().flatten() {
                if let Some(u) = f.control.get(q).filter(|u| *u != t && f.valid.contains(*u)) {
                    *across.entry(u).or_default() += count(u, *q);
                }
            }
            let own = count(t, p);
            for (u, foes) in across {
                let key = (t.clone(), u.clone());
                seeds.entry(key.clone()).or_default().push(p);
                let b = out.entry(key).or_default();
                b.provinces += 1;
                b.empty += usize::from(own == 0);
                if let Some(value) = self.map.protection.get(&p) {
                    b.terrain_count += 1;
                    b.protection += value;
                }
                if let Some(&(w, ew)) = self.map.widths.get(&p) {
                    b.width_sum += w;
                    b.extra_width_sum += ew;
                }
                b.divisions += own;
                b.outnumbered += usize::from(foes > own);
            }
        }
        let mut near_units: HashMap<(String, String), HashSet<String>> = HashMap::new();
        for ((t, u), front_provs) in seeds {
            let mut visited: HashSet<Id> = front_provs.iter().copied().collect();
            let mut frontier = front_provs;
            for _ in 0..2 {
                let mut next = Vec::new();
                for p in &frontier {
                    for &q in self.map.edges.get(p).into_iter().flatten() {
                        if f.control.get(&q).is_some_and(|c| c == &t) && visited.insert(q) {
                            next.push(q);
                        }
                    }
                }
                if next.is_empty() {
                    break;
                }
                frontier = next;
            }
            let mut ids = HashSet::new();
            for p in visited {
                if let Some(stack) = f.stacks.get(&(t.clone(), p)) {
                    ids.extend(stack.ids.iter().cloned());
                }
            }
            if !ids.is_empty() {
                near_units.insert((t, u), ids);
            }
        }
        (out, near_units)
    }
}

#[derive(Default)]
struct Rate {
    total: usize,
    lost: usize,
}
impl Rate {
    fn add(&mut self, lost: bool) {
        self.total += 1;
        self.lost += usize::from(lost);
    }
    fn pct(&self) -> f64 {
        100. * self.lost as f64 / self.total as f64
    }
}

pub struct Extractor {
    map: Map,
    model: Model,
}
impl Extractor {
    pub fn load() -> Result<Self> {
        Ok(Self {
            map: Map::load()?,
            model: Model::load()?,
        })
    }
    pub fn rows(&self, files: Vec<PathBuf>) -> Result<Vec<crate::learning::Row>> {
        let mut rows = self.scan(files, None, true)?.rows.unwrap();
        rows.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(rows)
    }
    fn scan(&self, files: Vec<PathBuf>, tag: Option<&str>, collect: bool) -> Result<Report> {
        let types = Costs::get().archetypes();
        let mut previous = None;
        let mut current = Report {
            rows: collect.then(Vec::new),
            ..Default::default()
        };
        each_save(&files, Some(&types), |path, save| {
            if !save.observing || day(&save.date).is_none() {
                return Err(Failure(format!(
                    "Invalid observer checkpoint {}",
                    path.display()
                )));
            }
            let f = Frame::read(&self.map, &save, &self.model, None);
            if let Some(old) = previous.take() {
                current.pair(&self.map, &old, &f, tag);
            }
            previous = Some(f);
            Ok(())
        })?;

        Ok(current)
    }
}

#[derive(Default)]
struct Report {
    rows: Option<Vec<crate::learning::Row>>,
    rates: BTreeMap<&'static str, Rate>,
    paired: BTreeMap<&'static str, Vec<f64>>,
    sides: usize,
    excluded: usize,
}
impl Report {
    fn pair(&mut self, map: &Map, a: &Frame, b: &Frame, tag: Option<&str>) {
        let days = day(&b.date).unwrap() - day(&a.date).unwrap();
        if !(1..=31).contains(&days) {
            return;
        }
        let empty = Stack::default();
        let stack = |t: &str, p: Id| a.stacks.get(&(t.to_owned(), p)).unwrap_or(&empty);
        for (t, wars) in &a.wars {
            if tag.is_some_and(|s| s != t) {
                continue;
            }
            if wars.len() != 1 {
                continue;
            }
            let enemy = wars.keys().next().unwrap();
            if !a.valid.contains(t)
                || !a.valid.contains(enemy)
                || a.split.contains(t)
                || a.split.contains(enemy)
                || b.split.contains(t)
                || b.split.contains(enemy)
                || b.wars.get(t) != Some(wars)
            {
                self.excluded += 1;
                continue;
            }
            let owned: HashSet<_> = a
                .control
                .iter()
                .filter(|(_, c)| *c == t)
                .map(|(&p, _)| p)
                .collect();
            let front: HashSet<_> = owned
                .iter()
                .copied()
                .filter(|p| {
                    map.edges
                        .get(p)
                        .into_iter()
                        .flatten()
                        .any(|q| a.control.get(q) == Some(enemy))
                })
                .collect();
            if front.is_empty() {
                continue;
            }
            let connected = map.distances(
                owned
                    .iter()
                    .copied()
                    .filter(|p| map.state.get(p) == a.capitals.get(t)),
                &owned,
            );
            let mut destinations = HashMap::new();
            let track = self.rows.is_some() && b.valid.contains(t);
            if track
                && !connected.is_empty()
                && a.capitals.get(t).is_some()
                && a.capitals.get(t) == b.capitals.get(t)
            {
                let held: HashSet<_> = b
                    .control
                    .iter()
                    .filter(|(_, owner)| *owner == t)
                    .map(|(&p, _)| p)
                    .collect();
                let routes = map.distances(
                    held.iter()
                        .copied()
                        .filter(|p| map.state.get(p) == b.capitals.get(t)),
                    &held,
                );
                if !routes.is_empty() {
                    for ((tag, pos), units) in &b.stacks {
                        if tag == t && held.contains(pos) {
                            for id in &units.ids {
                                destinations.insert(id.as_str(), !routes.contains_key(pos));
                            }
                        }
                    }
                }
            }
            let reserves = map.distances(
                owned
                    .difference(&front)
                    .copied()
                    .filter(|&p| !stack(t, p).ids.is_empty()),
                &owned,
            );
            let density = front.iter().map(|&p| stack(t, p).ids.len()).sum::<usize>() as f64
                / front.len() as f64;
            let mut defended = Rate::default();
            let mut gaps = Rate::default();
            let mut pairs = BTreeMap::<&str, [Rate; 2]>::new();
            let mut count = 0;
            for &p in &front {
                let Some(now) = b.control.get(&p) else {
                    continue;
                };
                let lost = now == enemy;
                let own = stack(t, p);
                let mut attack = 0.;
                let mut foes = 0;
                for &q in &map.edges[&p] {
                    if a.control.get(&q) == Some(enemy) {
                        let other = stack(enemy, q);
                        attack += other.attack;
                        foes += other.ids.len();
                    }
                }
                if let Some(rows) = self.rows.as_mut() {
                    rows.push(crate::learning::Row {
                        units: own
                            .ids
                            .iter()
                            .filter(|_| track)
                            .map(|id| crate::learning::Unit {
                                id: id.clone(),
                                missing: !b.world.contains(id),
                                isolated: if connected.contains_key(&p) {
                                    destinations.get(id.as_str()).copied()
                                } else {
                                    None
                                },
                            })
                            .collect(),
                        key: (a.date.clone(), b.date.clone(), t.clone(), enemy.clone(), p),
                        x: [
                            (foes > own.ids.len()) as u8 as f64,
                            own.ids.is_empty() as u8 as f64,
                            own.ids.len() as f64,
                            foes as f64,
                            attack.max(0.).ln_1p(),
                            own.def.max(0.).ln_1p(),
                            density,
                            map.edges[&p].iter().filter(|q| owned.contains(q)).count() as f64,
                            (!reserves.contains_key(&p)) as u8 as f64,
                            (!connected.is_empty() && !connected.contains_key(&p)) as u8 as f64,
                        ],
                        lost,
                    });
                }
                let mut pair = |key, flag: bool, outcome| {
                    pairs.entry(key).or_default()[usize::from(flag)].add(outcome)
                };
                pair("empty", own.ids.is_empty(), lost);
                if foes > 0 {
                    pair("opposed empty", own.ids.is_empty(), lost);
                }
                pair("no rear reserve", !reserves.contains_key(&p), lost);
                let mut rate = |label| self.rates.entry(label).or_default().add(lost);
                rate(if density < 1. {
                    "front density <1"
                } else {
                    "front density >=1"
                });
                if own.ids.is_empty() {
                    rate("empty");
                    gaps.add(lost);
                } else {
                    rate("occupied");
                    defended.add(lost);
                    pair("outnumbered", foes > own.ids.len(), lost);
                    pair("soft > defense", attack > own.def, lost);
                    pair(
                        if foes > own.ids.len() {
                            "soft > defense when outnumbered"
                        } else {
                            "soft > defense otherwise"
                        },
                        attack > own.def,
                        lost,
                    );
                    if connected.contains_key(&p) {
                        let exits = map.edges[&p].iter().filter(|q| owned.contains(q)).count();
                        pair("one friendly exit", exits == 1, lost);
                        rate(if exits == 1 {
                            "one friendly exit"
                        } else {
                            "other connected occupied"
                        });
                    }
                    rate(if foes > own.ids.len() {
                        "occupied outnumbered"
                    } else {
                        "occupied not outnumbered"
                    });
                    rate(if attack > own.def {
                        "occupied soft > defense"
                    } else {
                        "occupied soft <= defense"
                    });
                    if own.known == own.ids.len() {
                        rate(if own.speed / own.known as f64 > 4. {
                            "occupied speed >4"
                        } else {
                            "occupied speed <=4"
                        });
                    }
                }
                if foes > 0 {
                    rate(if own.ids.is_empty() {
                        "opposed empty"
                    } else {
                        "opposed occupied"
                    });
                }
                rate(match reserves.get(&p) {
                    Some(1) => "reserve 1 hop",
                    Some(2..=3) => "reserve 2-3 hops",
                    Some(_) => "reserve 4+ hops",
                    None => "reserve unreachable",
                });
                if !connected.is_empty() {
                    let cut = !connected.contains_key(&p);
                    rate(if cut { "disconnected" } else { "connected" });
                    pair("disconnected", cut, lost);
                    for id in &own.ids {
                        pair("disconnected unit missing", cut, !b.world.contains(id));
                        self.rates
                            .entry(if cut {
                                "unit missing disconnected"
                            } else {
                                "unit missing connected"
                            })
                            .or_default()
                            .add(!b.world.contains(id));
                    }
                }
                count += 1;
            }
            if count > 0 {
                self.sides += 1;
                for (key, [no, yes]) in pairs {
                    if no.total > 0 && yes.total > 0 {
                        self.paired
                            .entry(key)
                            .or_default()
                            .push(yes.pct() - no.pct());
                    }
                }
                if tag.is_some() {
                    println!("{} {t} vs {enemy} | {count} tiles, {} empty, {density:.2} div/tile | lost {} by {}",a.date,gaps.total,gaps.lost+defended.lost,b.date);
                }
            }
        }
    }
    fn print(&self) {
        println!(
            "{} eligible front intervals, {} excluded single-enemy intervals",
            self.sides, self.excluded
        );
        for (name, r) in &self.rates {
            println!("{name:<27} {:>6}/{:<6} {:5.1}%", r.lost, r.total, r.pct());
        }
        for (key, v) in &self.paired {
            println!(
                "Within-front {key}: {:+.2} percentage points across {} intervals",
                v.iter().sum::<f64>() / v.len() as f64,
                v.len()
            );
        }
    }
}

/// Follow fronts only where at most one month separates observations.
pub fn report(batches: &[PathBuf], tag: Option<&str>) -> Result<()> {
    let extractor = Extractor::load()?;
    let mut all = Report::default();
    let mut seen = HashSet::new();
    for batch in batches {
        for run in runs_in(batch) {
            if run.saves.len() < 2 || !seen.insert(run.saves[0].canonicalize()?) {
                continue;
            }
            let current = extractor.scan(run.saves, tag, false)?;
            println!("{} run {}", batch.display(), run.run);
            current.print();
            all.sides += current.sides;
            all.excluded += current.excluded;
            for (key, v) in current.paired {
                all.paired.entry(key).or_default().extend(v);
            }
            for (name, r) in current.rates {
                let total = all.rates.entry(name).or_default();
                total.total += r.total;
                total.lost += r.lost;
            }
        }
    }
    if all.sides == 0 {
        return Err(Failure("No eligible monthly fronts".into()));
    }
    println!("Pooled province losses and unit disappearances");
    all.print();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocked_edges_and_enemy_control_break_routes() {
        let mut map = Map::default();
        map.state = [(1, 1), (2, 1), (3, 2)].into();
        map.link(1, 2, true);
        map.link(2, 3, true);
        assert_eq!(map.distances([1].into_iter(), &[1, 2, 3].into())[&3], 2);
        assert!(!map
            .distances([1].into_iter(), &[1, 3].into())
            .contains_key(&3));
        map.link(2, 3, false);
        assert!(!map.edges[&3].contains(&2));
        assert!(!map
            .distances([1].into_iter(), &[1, 2, 3].into())
            .contains_key(&3));
    }
    #[test]
    fn only_track_continuing_wars() {
        let mut map = Map::default();
        map.state = [(1, 1), (2, 1), (3, 2)].into();
        map.link(1, 3, true);
        map.link(2, 3, true);
        let mut a = Frame::default();
        a.date = "2276.1.1".into();
        a.valid = ["AAA".into(), "BBB".into()].into();
        a.control = [(1, "AAA".into()), (2, "AAA".into()), (3, "BBB".into())].into();
        a.wars
            .insert("AAA".into(), [("BBB".into(), "2275.5.1".into())].into());
        a.stacks.insert(
            ("AAA".into(), 1),
            Stack {
                ids: vec!["unit".into()],
                ..Default::default()
            },
        );
        let mut b = Frame::default();
        b.date = "2276.2.1".into();
        b.control = a.control.clone();
        b.control.insert(2, "BBB".into());
        let mut r = Report {
            rows: Some(Vec::new()),
            ..Default::default()
        };
        r.pair(&map, &a, &b, None);
        assert!(r.rows.as_ref().unwrap().is_empty());
        assert_eq!(r.sides, 0);
        b.wars = a.wars.clone();
        r.pair(&map, &a, &b, None);
        assert_eq!(r.paired["empty"], vec![100.]);
        let rows = r.rows.as_ref().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().all(|row| row.lost == (row.key.4 == 2)));
        assert!(rows
            .iter()
            .all(|row| row.x[1] == (row.key.4 == 2) as u8 as f64));
        b.date = "2276.3.1".into();
        r.pair(&map, &a, &b, None);
        assert_eq!(r.sides, 1);
    }
}
