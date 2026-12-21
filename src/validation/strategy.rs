//! National decision records and bilateral operational measurements.
use super::Snapshot;
use crate::{
    cost::Costs,
    game::Game,
    save::{Save, SavedNation},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Air {
    pub planes: f64,
    pub priced: f64,
    pub ic: f64,
    pub cas: f64,
    pub active_cas: f64,
    pub fighters: f64,
    pub active_fighters: f64,
    pub ground_attack: f64,
    pub air_attack: f64,
}

fn stat(game: &Game, name: &str, key: &str) -> Option<f64> {
    let mut block = game.equipment.get(name)?;
    let base = block.get("archetype");
    for _ in 0..20 {
        if let Some(v) = block.get(key) {
            return v.parse().ok();
        }
        let Some(parent) = block.get("parent").and_then(|id| game.equipment.get(id)) else {
            break;
        };
        block = parent;
    }
    game.equipment.get(base?)?.get(key)?.parse().ok()
}

impl Air {
    pub(super) fn read(n: &SavedNation, game: &Game) -> Self {
        let mut a = Self::default();
        for w in &n.wings {
            a.planes += w.count;
            let fighter = w.role.contains("fighter") || w.role.contains("interceptor");
            if fighter {
                a.fighters += w.count;
                if w.active {
                    a.active_fighters += w.count
                }
            }
            if w.role == "cas" {
                a.cas += w.count;
                if w.active {
                    a.active_cas += w.count
                }
            }
            for (name, count) in &w.equipment {
                if let Some(cost) = stat(game, name, "build_cost_ic").filter(|v| *v > 0.) {
                    a.priced += count;
                    a.ic += cost * count;
                }
                a.ground_attack +=
                    stat(game, name, "air_ground_attack").unwrap_or_default() * count;
                a.air_attack += stat(game, name, "air_attack").unwrap_or_default() * count;
            }
        }
        a
    }
    pub fn complete_ic(&self) -> Option<f64> {
        ((self.planes - self.priced).abs() < 0.01).then_some(self.ic)
    }
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub(crate) struct Front {
    pub air: Air,
    pub land_ic: Option<f64>,
    pub nearby: Option<usize>,
    pub nearby_ic: Option<f64>,
    pub provinces: Option<usize>,
    pub empty: Option<usize>,
    pub outnumbered: Option<usize>,
    pub missing: Option<f64>,
    pub retained: Option<f64>,
    pub air_score: Option<f64>,
    pub avg_aa: Option<f64>,
    pub local_aa: Option<f64>,
    pub covered: Option<f64>,
    pub battles: usize,
    pub kills: f64,
    pub damage: f64,
    pub prevented: f64,
    pub prevented_org: f64,
    pub battle_aa: Option<f64>,
}

impl Snapshot {
    pub(super) fn front(&self, tag: &str, foe: &str, pre: &Self, score: Option<f64>) -> Front {
        let key = (tag.to_owned(), foe.to_owned());
        let border = self.borders.get(&key);
        let nearby = self.near_units.get(&key);
        let roster = self.rosters.get(tag);
        let status = pre.board.retained(&self.board, tag);
        let battles: Vec<_> = self
            .air_battles
            .get(tag)
            .into_iter()
            .flatten()
            .filter(|b| b.opponent == foe)
            .collect();
        let aa: Vec<_> = battles.iter().filter_map(|b| b.aa).collect();
        let local: Vec<_> = self
            .unit_ids
            .get(tag)
            .into_iter()
            .flatten()
            .zip(roster.into_iter().flatten())
            .filter_map(|(id, u)| nearby?.contains(id).then_some(u.aa))
            .collect();
        Front {
            avg_aa: roster.map(|v| v.iter().map(|u| u.aa).sum::<f64>() / v.len() as f64),
            local_aa: (!local.is_empty()).then(|| local.iter().sum::<f64>() / local.len() as f64),
            covered: roster
                .map(|v| 100. * v.iter().filter(|u| u.aa > 0.).count() as f64 / v.len() as f64),
            battles: battles.len(),
            kills: battles.iter().map(|b| b.kills).sum(),
            damage: battles.iter().map(|b| b.damage_str).sum(),
            prevented: battles.iter().map(|b| b.prevented_str).sum(),
            prevented_org: battles.iter().map(|b| b.prevented_org).sum(),
            battle_aa: (!aa.is_empty()).then(|| aa.iter().sum::<f64>() / aa.len() as f64),
            air: self.air.get(tag).copied().unwrap_or_default(),
            land_ic: roster.map(|v| v.iter().map(|u| u.ic).sum()),
            nearby: border.map(|_| nearby.map_or(0, |ids| ids.len())),
            nearby_ic: border.and_then(|_| {
                let ids = self.unit_ids.get(tag)?;
                Some(
                    ids.iter()
                        .zip(roster?)
                        .filter(|(id, _)| nearby.is_some_and(|set| set.contains(*id)))
                        .map(|(_, u)| u.ic)
                        .sum(),
                )
            }),
            provinces: border.map(|b| b.provinces),
            empty: border.map(|b| b.empty),
            outnumbered: border.map(|b| b.outnumbered),
            missing: status.map(|v| v[1]),
            retained: status.map(|v| v[2]),
            air_score: score,
        }
    }
}

/// Last recorded counters for each battle side in this campaign.
pub(super) fn air_samples(days: &BTreeMap<i64, Snapshot>) -> [[f64; 7]; 5] {
    let mut last = BTreeMap::new();
    for snap in days.values() {
        for (tag, battles) in &snap.air_battles {
            for battle in battles {
                last.insert(
                    (tag, &battle.opponent, &battle.id, &battle.province),
                    battle,
                );
            }
        }
    }
    let mut bins = [[0.; 7]; 5];
    for b in last.values() {
        let band = match b.aa {
            None => 4,
            Some(x) if x <= 0. => 0,
            Some(x) if x < 5. => 1,
            Some(x) if x < 15. => 2,
            _ => 3,
        };
        let bin = &mut bins[band];
        bin[0] += 1.;
        if b.damage_str + b.prevented_str + b.damage_org + b.prevented_org > 0. || b.kills > 0. {
            bin[1] += 1.;
        }
        bin[2] += b.kills;
        bin[3] += b.damage_str;
        bin[4] += b.prevented_str;
        bin[5] += b.damage_org;
        bin[6] += b.prevented_org;
    }
    bins
}

pub(super) fn nations(save: &Save, s: &Snapshot) -> String {
    let mut rows = String::new();
    for n in save.nations.values() {
        let tag = &n.tag;
        let e = &n.economy;
        let a = &s.armies[tag];
        let air = s.air[tag];
        let ground = s
            .rosters
            .get(tag)
            .map(|v| v.iter().map(|u| u.ic).sum::<f64>())
            .or_else(|| (n.size() == 0).then_some(0.));
        let templates: Vec<_> = n
            .divisions
            .iter()
            .map(|(t, count)| {
                serde_json::json!({
                    "id":t.id,"name":t.name,"role":t.role,"count":count,
                    "line":t.division.regiments.iter().collect::<BTreeMap<_,_>>(),
                    "support":t.division.support.iter().collect::<BTreeMap<_,_>>()
                })
            })
            .collect();
        let training: Vec<_> = n
            .training
            .iter()
            .map(|t| serde_json::json!({"template":t.template_id,"role":t.role,"count":t.amount}))
            .collect();
        let mut held = BTreeMap::<&str, f64>::new();
        for u in &n.readiness.fielded {
            for (_, name, count) in &u.gear {
                *held.entry(name).or_default() += count;
            }
        }
        let fronts:BTreeMap<_,_>=s.active_foes[tag].iter().map(|foe|{
            let f=s.front(tag,foe,s,None);
            let r=n.relations.get(foe);
            let roles= s.near_units.get(&(tag.clone(),foe.clone())).map(|ids|{
                let mut roles=BTreeMap::new();
                for u in &n.readiness.fielded {
                    if ids.contains(&u.identity) {*roles.entry(u.template.role.as_deref().unwrap_or("unassigned")).or_insert(0usize)+=1;}
                }
                roles
            });
            (foe,serde_json::json!({"local_aa":f.local_aa,"nearby":f.nearby,"nearby_ic":f.nearby_ic,"roles":roles,
                "provinces":f.provinces,"empty":f.empty,"outnumbered":f.outnumbered,
                "air_scores":r.map(|r|r.air_scores),"casualties":r.map(|r|[r.lost,r.inflicted]),
                "captured":r.and_then(|r|r.captured),"equipment_damage":r.and_then(|r|r.equipment_damage)}))
        }).collect();
        let lines: BTreeMap<_,_>=e.efficiencies.iter().map(|(id,(variant,count,eff))|{
            (id,serde_json::json!({"variant_id":variant,"factories":count,"effective":eff,"base_ic_day":Costs::get().daily_ic(*eff)}))
        }).collect();
        let row = serde_json::json!({
            "date":save.date,"tag":tag,"states":e.assets.states,"fronts":fronts,
            "forces":{"divisions":n.size(),"field_men":a.force.men,"training_men":a.training_men,"available":a.available,
                "land_ic":ground,"air":air,"wings":n.wings,"air_battles":n.air_battles,"division_aa":s.rosters.get(tag).map(|v|v.iter().map(|u|(&u.name,u.aa)).collect::<Vec<_>>()),"combined_ic":ground.zip(air.complete_ic()).map(|(g,w)|g+w),
                "equipment_fill":a.condition[2],"staff_fill":a.condition[3],"army_xp":n.army_xp,"templates":templates,"gear":held},
            "industry":{"civ":e.assets.healthy_civ,"mil":e.assets.healthy_mil,"construction":e.construction,"building_civs":e.building_civs,
                "building_mils":e.building_mils,"inventory":e.inventory,"assignments":n.lines.iter().collect::<BTreeMap<_,_>>(),"lines":lines},
            "decisions":{"plan":s.focus.get(tag),"wanted":n.wanted,"role_wishes":n.wishes.iter().collect::<BTreeMap<_,_>>(),
                "training":training,"completed":e.completed,"technologies":n.techs.iter().collect::<std::collections::BTreeSet<_>>(),"ideas":n.ideas}
        });
        rows.push_str(&row.to_string());
        rows.push('\n');
    }
    rows
}

pub(super) struct Export {
    file: BufWriter<std::fs::File>,
    path: std::path::PathBuf,
}
impl Export {
    pub(super) fn new(page: &Path) -> std::io::Result<Self> {
        let path = page.with_extension("nations.jsonl");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = BufWriter::new(std::fs::File::create(
            path.with_extension(format!("{}.tmp", std::process::id())),
        )?);
        Ok(Self { file, path })
    }
    pub(super) fn append(
        &mut self,
        index: usize,
        batch: &Path,
        run: usize,
        version: &str,
        days: &BTreeMap<i64, String>,
    ) -> std::io::Result<()> {
        let mut prefix =
            serde_json::json!({"report_run":index+1,"batch":batch,"run":run,"version":version})
                .to_string();
        prefix.pop();
        for text in days.values() {
            for row in text.lines() {
                writeln!(self.file, "{},{}", prefix, &row[1..])?;
            }
        }
        Ok(())
    }
    pub(super) fn finish(mut self) -> std::io::Result<()> {
        self.file.flush()?;
        drop(self.file);
        std::fs::rename(
            self.path
                .with_extension(format!("{}.tmp", std::process::id())),
            &self.path,
        )?;
        println!("Nation checkpoints written to {}", self.path.display());
        Ok(())
    }
}

/// Prewar aircraft investment relative to land IC, local concentration, air capability and exposure to opposing AA.
pub(crate) fn features([a, b]: [Front; 2]) -> [f64; 7] {
    let share = |v: Front| Some((v.air.complete_ic()? / v.land_ic?.max(1.)).ln_1p());
    let concentration = |v: Front| Some(v.nearby_ic? / v.land_ic?.max(1.));
    let difference = |x: Option<f64>, y: Option<f64>| x.zip(y).map_or(0., |(l, r)| l - r);
    let aa = |v: Front| v.local_aa.or(v.avg_aa).map(f64::ln_1p);
    let opposed = |own: Front, foe: Front| Some(own.air.ground_attack.ln_1p() * aa(foe)?);
    [
        difference(share(a), share(b)),
        difference(concentration(a), concentration(b)),
        a.air.cas.ln_1p() - b.air.cas.ln_1p(),
        a.air.air_attack.ln_1p() - b.air.air_attack.ln_1p(),
        a.air.ground_attack.ln_1p() - b.air.ground_attack.ln_1p(),
        difference(aa(a), aa(b)),
        difference(opposed(a, b), opposed(b, a)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opposing_aa_interacts_only_with_exposed_air_strength() {
        let mut a = Front {
            avg_aa: Some(1.),
            land_ic: Some(100.),
            ..Default::default()
        };
        let mut b = Front {
            avg_aa: Some(3.),
            ..a
        };
        assert_eq!(features([a, b])[6], 0.);
        a.air.ground_attack = 15.;
        let x = features([a, b]);
        assert!(x[6] > 0.);
        assert_eq!(x, features([b, a]).map(|v| -v));
        b.local_aa = Some(0.);
        assert_eq!(features([a, b])[6], 0.);
        a.air.planes = 20.;
        assert_eq!(a.air.complete_ic(), None);
    }
}
