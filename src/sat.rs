//! A small SAT solver that learns from conflicts, for `Logic::possible`.
//!
//! The problems are small (hundreds of variables), but trying every option in turn can take
//! hours when they have no solution. Learning a clause from each conflict stops the search
//! from running into the same dead end again.

/// A variable and whether it is true: `var * 2`, plus 1 when negated.
pub type Lit = u32;

pub fn lit(var: u32, positive: bool) -> Lit {
    var * 2 + u32::from(!positive)
}

pub fn negate(l: Lit) -> Lit {
    l ^ 1
}

fn var_of(l: Lit) -> usize {
    (l >> 1) as usize
}

const NO_REASON: usize = usize::MAX;

#[derive(Default)]
pub struct Solver {
    clauses: Vec<Vec<Lit>>,
    /// For each literal, the clauses to look at when it becomes false.
    watches: Vec<Vec<usize>>,
    /// Per variable: 0 unknown, 1 true, -1 false.
    value: Vec<i8>,
    level: Vec<usize>,
    reason: Vec<usize>,
    activity: Vec<f64>,
    phase: Vec<bool>,
    trail: Vec<Lit>,
    levels: Vec<usize>,
    head: usize,
    bump: f64,
    broken: bool,
}

impl Solver {
    pub fn new() -> Self {
        Self {
            bump: 1.0,
            ..Self::default()
        }
    }

    pub fn new_var(&mut self) -> u32 {
        let var = self.value.len() as u32;
        self.value.push(0);
        self.level.push(0);
        self.reason.push(NO_REASON);
        self.activity.push(0.0);
        self.phase.push(false);
        self.watches.push(Vec::new());
        self.watches.push(Vec::new());
        var
    }

    fn lit_value(&self, l: Lit) -> i8 {
        let v = self.value[var_of(l)];
        if l & 1 == 0 {
            v
        } else {
            -v
        }
    }

    /// Adds a clause: at least one of these literals is true. Only before `solve`.
    pub fn add_clause(&mut self, mut clause: Vec<Lit>) {
        clause.sort_unstable();
        clause.dedup();
        if clause.windows(2).any(|w| w[1] == negate(w[0])) {
            return;
        }
        match clause.len() {
            0 => self.broken = true,
            1 => match self.lit_value(clause[0]) {
                1 => {}
                -1 => self.broken = true,
                _ => self.assign(clause[0], NO_REASON),
            },
            _ => {
                let index = self.clauses.len();
                self.watches[clause[0] as usize].push(index);
                self.watches[clause[1] as usize].push(index);
                self.clauses.push(clause);
            }
        }
    }

    fn assign(&mut self, l: Lit, reason: usize) {
        let v = var_of(l);
        self.value[v] = if l & 1 == 0 { 1 } else { -1 };
        self.level[v] = self.levels.len();
        self.reason[v] = reason;
        self.trail.push(l);
    }

    /// Follows every clause left with one way to be true. Returns a clause that can't be.
    fn propagate(&mut self) -> Option<usize> {
        while self.head < self.trail.len() {
            let falsified = negate(self.trail[self.head]);
            self.head += 1;
            let mut watching = std::mem::take(&mut self.watches[falsified as usize]);
            let mut kept = 0;
            let mut conflict = None;
            let mut i = 0;
            while i < watching.len() {
                let index = watching[i];
                i += 1;
                if self.clauses[index][0] == falsified {
                    self.clauses[index].swap(0, 1);
                }
                let first = self.clauses[index][0];
                if self.lit_value(first) == 1 {
                    watching[kept] = index;
                    kept += 1;
                    continue;
                }
                let replacement = (2..self.clauses[index].len())
                    .find(|&k| self.lit_value(self.clauses[index][k]) != -1);
                if let Some(k) = replacement {
                    self.clauses[index].swap(1, k);
                    let watch = self.clauses[index][1];
                    self.watches[watch as usize].push(index);
                    continue;
                }
                watching[kept] = index;
                kept += 1;
                if self.lit_value(first) == -1 {
                    conflict = Some(index);
                    while i < watching.len() {
                        watching[kept] = watching[i];
                        kept += 1;
                        i += 1;
                    }
                } else {
                    self.assign(first, index);
                }
            }
            watching.truncate(kept);
            self.watches[falsified as usize] = watching;
            if conflict.is_some() {
                return conflict;
            }
        }
        None
    }

    fn bump_var(&mut self, v: usize) {
        self.activity[v] += self.bump;
        if self.activity[v] > 1e100 {
            for a in &mut self.activity {
                *a *= 1e-100;
            }
            self.bump *= 1e-100;
        }
    }

    /// Works out a clause that rules out the choices behind this conflict.
    fn analyze(&mut self, conflict: usize) -> (Vec<Lit>, usize) {
        let current = self.levels.len();
        let mut seen = vec![false; self.value.len()];
        let mut learnt: Vec<Lit> = vec![0];
        let mut pending = 0;
        let mut index = self.trail.len();
        let mut clause = conflict;
        let mut implied: Option<Lit> = None;
        loop {
            let start = usize::from(implied.is_some());
            for k in start..self.clauses[clause].len() {
                let q = self.clauses[clause][k];
                let v = var_of(q);
                if seen[v] || self.level[v] == 0 {
                    continue;
                }
                seen[v] = true;
                self.bump_var(v);
                if self.level[v] == current {
                    pending += 1;
                } else {
                    learnt.push(q);
                }
            }
            loop {
                index -= 1;
                if seen[var_of(self.trail[index])] {
                    break;
                }
            }
            let p = self.trail[index];
            seen[var_of(p)] = false;
            pending -= 1;
            if pending == 0 {
                learnt[0] = negate(p);
                break;
            }
            implied = Some(p);
            clause = self.reason[var_of(p)];
        }
        let mut back = 0;
        if learnt.len() > 1 {
            let mut highest = 1;
            for k in 2..learnt.len() {
                if self.level[var_of(learnt[k])] > self.level[var_of(learnt[highest])] {
                    highest = k;
                }
            }
            learnt.swap(1, highest);
            back = self.level[var_of(learnt[1])];
        }
        (learnt, back)
    }

    fn undo_to(&mut self, level: usize) {
        if self.levels.len() <= level {
            return;
        }
        let keep = self.levels[level];
        for &l in &self.trail[keep..] {
            let v = var_of(l);
            self.phase[v] = l & 1 == 0;
            self.value[v] = 0;
            self.reason[v] = NO_REASON;
        }
        self.trail.truncate(keep);
        self.head = keep;
        self.levels.truncate(level);
    }

    fn pick(&self) -> Option<usize> {
        let mut best: Option<usize> = None;
        for v in 0..self.value.len() {
            if self.value[v] == 0 && best.map_or(true, |b| self.activity[v] > self.activity[b]) {
                best = Some(v);
            }
        }
        best
    }

    /// Whether every clause can be true at once.
    pub fn solve(&mut self) -> bool {
        if self.broken {
            return false;
        }
        loop {
            if let Some(conflict) = self.propagate() {
                if self.levels.is_empty() {
                    return false;
                }
                let (learnt, back) = self.analyze(conflict);
                self.undo_to(back);
                let first = learnt[0];
                if learnt.len() == 1 {
                    self.assign(first, NO_REASON);
                } else {
                    let index = self.clauses.len();
                    self.watches[learnt[0] as usize].push(index);
                    self.watches[learnt[1] as usize].push(index);
                    self.clauses.push(learnt);
                    self.assign(first, index);
                }
                self.bump /= 0.95;
            } else {
                let Some(v) = self.pick() else {
                    return true;
                };
                self.levels.push(self.trail.len());
                self.assign(lit(v as u32, self.phase[v]), NO_REASON);
            }
        }
    }
}
