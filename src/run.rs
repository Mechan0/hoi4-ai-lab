//! Runs a test game in its own folder and keeps a save every so often.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use chrono::Local;
use regex::Regex;
use serde_json::json;

use crate::autostart::{autostart, log_date, observe_again, resume, uses_folder};
use crate::files::{base_name, in_mod, mod_root, read};
use crate::pdx::{Failure, Result};
use crate::save::{is_save_name, write_compressed};
use crate::version::{current_version, write_version};

const GAME_FOLDERS: &[&str] = &[
    "C:/Program Files (x86)/Steam/steamapps/common/Hearts of Iron IV",
    "C:/Program Files/Steam/steamapps/common/Hearts of Iron IV",
];
const COPIED_SETTINGS: &[&str] = &["settings.txt", "pdx_settings.txt"];
/// Saves have to be text, or they can't be read. The scale keeps the console where autostart.rs
/// expects it.
const TEST_SETTINGS: &[(&str, &str)] = &[
    ("gui_scale", "1.000000"),
    ("save_as_binary", "no"),
    ("autosave", "\"MONTHLY\""),
    ("autosave_tocloud", "no"),
];
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// A month took 25 to 35 seconds into 2278 in the SKY tests, so this is a game that has stopped.
const STALLED_AFTER: Duration = Duration::from_secs(600);
/// game.log gets a dated line every second or two while the game runs, and never went 31 seconds
/// without one in the SKY tests, so a minute without one is a game that has stopped, usually on
/// the dialog it shows when the nation being watched is gone.
const STUCK_AFTER: Duration = Duration::from_secs(60);
/// Clicks on Observe for one stop before waiting for STALLED_AFTER instead.
const OBSERVE_TRIES: u32 = 3;
/// After a crash the run goes on from the last save. If it crashes again before the game gets
/// this many months past that save, the run stops there and the next one starts.
const BAD_SAVE_MONTHS: u32 = 3;
const HEADER_SIZE: usize = 4096;

fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn user_folder() -> PathBuf {
    home_dir()
        .join("Documents")
        .join("Paradox Interactive")
        .join("Hearts of Iron IV")
}

pub fn test_folder() -> PathBuf {
    home_dir().join("owb_ai_tests")
}

fn tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Z][A-Z0-9]{2}$").unwrap())
}

fn year_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d{4}$").unwrap())
}

fn count_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[1-9]\d*$").unwrap())
}

/// Observers are saved as a player with no nation.
fn observer_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"player_countries=\{\s*---=").unwrap())
}

fn header_date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"\bdate="(\d+)\.(\d+)\."#).unwrap())
}

fn run_num_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^run_(\d+)$").unwrap())
}

/// A single run such as 5, or a range such as 1-3.
fn range_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(\d+)\s*(?:-\s*(\d+))?\s*$").unwrap())
}

pub fn tag_problem(tag: &str) -> Option<String> {
    if tag_re().is_match(tag) {
        None
    } else {
        Some(format!("{tag} is not a nation tag"))
    }
}

pub fn year_problem(year: &str) -> Option<String> {
    if year_re().is_match(year) && year.parse::<u32>().unwrap_or(0) > 2275 {
        None
    } else {
        Some("the year has to be after 2275, such as 2280".to_string())
    }
}

pub fn runs_problem(runs: &str) -> Option<String> {
    if count_re().is_match(runs) {
        None
    } else {
        Some("runs has to be a number, such as 5".to_string())
    }
}

/// The folder given, if any, comes before the usual Steam folders.
pub fn find_game(folder: Option<&str>) -> Result<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(f) = folder {
        if !f.is_empty() {
            candidates.push(PathBuf::from(f));
        }
    }
    for &g in GAME_FOLDERS {
        candidates.push(PathBuf::from(g));
    }
    for item in candidates {
        if item.join("hoi4.exe").exists() {
            return Ok(item);
        }
    }
    Err(Failure(
        "can't find hoi4.exe, give its folder with --game".to_string(),
    ))
}

fn change_settings(text: &str) -> String {
    let mut changed = text.to_string();
    for &(key, value) in TEST_SETTINGS {
        // keeps the indent, as some settings are inside a block.
        let re = Regex::new(&format!(r"(?m)^([\t ]*){key}=.*$")).unwrap();
        if re.is_match(&changed) {
            changed = re
                .replace(&changed, format!("${{1}}{key}={value}"))
                .into_owned();
        } else {
            changed = format!("{changed}\n{key}={value}\n");
        }
    }
    changed
}

/// A user folder with only this mod turned on, so your own saves and settings aren't touched.
fn prepare(folder: &Path) -> Result<PathBuf> {
    let user = folder.join("user");
    fs::create_dir_all(user.join("mod"))?;
    let uf = user_folder();
    for &name in COPIED_SETTINGS {
        let file = uf.join(name);
        let text = if file.exists() {
            read(&file).unwrap_or_default()
        } else {
            String::new()
        };
        let out = if name == "settings.txt" {
            change_settings(&text)
        } else {
            text
        };
        fs::write(user.join(name), out)?;
    }
    let path_re = Regex::new(r"(?m)^path=.*\n?").unwrap();
    let raw_desc = read(&in_mod(&["descriptor.mod"]))?;
    let descriptor = path_re.replace(&raw_desc, "");
    let mod_str = mod_root().to_string_lossy().replace('\\', "/");
    fs::write(
        user.join("mod").join("oldworldblues.mod"),
        format!("{descriptor}\npath=\"{mod_str}\"\n"),
    )?;
    let dlc_json = json!({
        "enabled_mods": ["mod/oldworldblues.mod"],
        "disabled_dlcs": []
    });
    fs::write(user.join("dlc_load.json"), dlc_json.to_string())?;
    Ok(user)
}

#[derive(Debug, Clone)]
pub struct SaveHeader {
    pub year: u32,
    pub month: u32,
    pub observing: bool,
}

/// The date of a save and whether it's AI only, or None while the game is still writing it.
fn header_of(file: &Path) -> Option<SaveHeader> {
    let mut handle = File::open(file).ok()?;
    let mut buf = vec![0u8; HEADER_SIZE];
    let n = handle.read(&mut buf).ok()?;
    let text: String = buf[..n].iter().map(|&b| b as char).collect();
    let cap = header_date_re().captures(&text)?;
    let year: u32 = cap[1].parse().ok()?;
    let month: u32 = cap[2].parse().ok()?;
    Some(SaveHeader {
        year,
        month,
        observing: observer_re().is_match(&text),
    })
}

pub struct Collected {
    pub date: SaveHeader,
    pub file: Option<PathBuf>,
}

/// Copies the autosave once the game has finished writing it, if enough months have passed. Always
/// keeps the last.
pub struct Collector {
    source: PathBuf,
    folder: PathBuf,
    every: u32,
    until: u32,
    state: Option<(u64, Option<SystemTime>)>,
    last: Option<u32>,
    latest: Option<u32>,
    moved: Instant,
}

impl Collector {
    pub fn new(user: &Path, folder: &Path, every: u32, until: u32) -> Self {
        Self {
            source: user.join("save games").join("autosave.hoi4"),
            folder: folder.to_path_buf(),
            every,
            until,
            state: None,
            last: None,
            latest: None,
            moved: Instant::now(),
        }
    }

    /// How long since the game date last moved on, or since this started watching.
    pub fn still_for(&self) -> Duration {
        self.moved.elapsed()
    }

    /// The latest game month it has seen, as year * 12 + month.
    pub fn latest(&self) -> Option<u32> {
        self.latest
    }

    /// Starts the wait for the date to move again, for a game that was just started again.
    pub fn restart(&mut self) {
        self.moved = Instant::now();
        self.state = None;
    }

    pub fn collect(&mut self) -> Option<Collected> {
        let meta = fs::metadata(&self.source).ok()?;
        let size = meta.len();
        let mtime = meta.modified().ok();
        let cur = Some((size, mtime));
        let settled = cur == self.state;
        self.state = cur;
        if !settled || size == 0 {
            return None;
        }
        let date = header_of(&self.source)?;
        let months = date.year * 12 + date.month;
        if self.latest.is_none_or(|l| months > l) {
            self.latest = Some(months);
            self.moved = Instant::now();
        }
        let too_soon = self
            .last
            .map(|l| months.saturating_sub(l) < self.every)
            .unwrap_or(false);
        if too_soon && date.year < self.until {
            return Some(Collected { date, file: None });
        }
        self.last = Some(months);
        let dest = self
            .folder
            .join(format!("{}_{:02}.hoi4.zst", date.year, date.month));
        write_compressed(&fs::read(&self.source).ok()?, &dest).ok()?;
        Some(Collected {
            date,
            file: Some(dest),
        })
    }
}

fn describe_steps(tag: &str) -> String {
    [
        "",
        "It couldn't start the game by itself, so you'll have to:",
        "  1: Open the console with the ` key, and click on its input line",
        &format!("  2: Type \"observe\" and press Enter, so the AI plays {tag} as well"),
        "  3: Close the console, set the speed to 5 and unpause",
        "",
    ]
    .join("\n")
}

const INTRODUCTION: &str =
    "\nThe game takes about 90 seconds to load. After that it starts by itself.\n\
Leave this window open. It saves as it goes, and closes the game when it is done.\n\
You can close the game early, the saves up to then are kept.\n";

pub struct TestOptions {
    pub tag: String,
    pub until: String,
    pub runs: String,
    pub every: String,
    pub game: Option<String>,
    pub dry: bool,
}

/// Plays the same game several times, one after another, as each one needs its own window. Returns
/// the last save of every run that got that far.
pub fn run_tests(opts: &TestOptions) -> Result<Vec<PathBuf>> {
    let every_problem = if count_re().is_match(&opts.every) {
        None
    } else {
        Some("every has to be a number of months".to_string())
    };
    if let Some(problem) = tag_problem(&opts.tag)
        .or_else(|| year_problem(&opts.until))
        .or_else(|| runs_problem(&opts.runs))
        .or(every_problem)
    {
        return Err(Failure(problem));
    }

    let program = find_game(opts.game.as_deref())?;
    // such as 2026_12_17_14_03_05.
    let time = Local::now().format("%Y_%m_%d_%H_%M_%S").to_string();
    let batch = test_folder().join(format!("{}_{time}", opts.tag));
    if batch.to_string_lossy().contains('-') {
        return Err(Failure(format!(
            "the game can't use a folder with a - in its name: {}",
            batch.display()
        )));
    }
    println!("Test folder: {}", batch.display());

    let num_runs: usize = opts.runs.parse().unwrap_or(1);
    let until_year: u32 = opts.until.parse().unwrap_or(2280);
    let every_months: u32 = opts.every.parse().unwrap_or(12);

    let mut saves = Vec::new();
    for run in 1..=num_runs {
        if num_runs > 1 {
            println!("\nRun {run} of {num_runs}");
        }
        let folder = batch.join(format!("run_{run}"));
        let res = run_single_test(
            &opts.tag,
            until_year,
            every_months,
            &program,
            opts.dry,
            &folder,
        )?;
        if let Some(save) = res.save {
            if res.finished {
                saves.push(save);
            }
        }
        if let Some(crash) = res.crash {
            println!(
                "The game crashed, so this run stops here. The crash report is in {}",
                crash.display()
            );
            continue;
        }
        if res.stalled {
            println!("This run stops here, its saves so far are kept");
            continue;
        }
        if !res.finished {
            println!("The game was closed early, so no more runs were started");
            break;
        }
    }
    Ok(saves)
}

struct SingleRunResult {
    save: Option<PathBuf>,
    finished: bool,
    stalled: bool,
    crash: Option<PathBuf>,
}

/// The game writes a folder to user/crashes when it crashes, and nothing when it is closed.
fn crash_report(user: &Path) -> Option<PathBuf> {
    let mut reports = folders_in(&user.join("crashes"));
    reports.sort();
    reports.pop()
}

/// One game, until the year given or until it is closed.
fn run_single_test(
    tag: &str,
    until: u32,
    every: u32,
    program: &Path,
    dry: bool,
    folder: &Path,
) -> Result<SingleRunResult> {
    let user = prepare(folder)?;
    write_version(folder, &current_version());
    let user_slash = user.to_string_lossy().replace('\\', "/");
    let args = vec![
        "-debug".to_string(),
        format!("-userdir={user_slash}"),
        format!("-start_tag={tag}"),
    ];
    if dry {
        println!("Would run: hoi4.exe {}", args.join(" "));
        return Ok(SingleRunResult {
            save: None,
            finished: true,
            stalled: false,
            crash: None,
        });
    }

    let crashes_before = folders_in(&user.join("crashes")).len();
    let mut child = launch(program, &args)?;

    println!("{INTRODUCTION}");

    let is_open = |c: &mut std::process::Child| matches!(c.try_wait(), Ok(None));
    let used_folder = uses_folder(&user, || is_open(&mut child));
    if !used_folder {
        let _ = child.kill();
        let _ = child.wait();
        return Err(Failure(
            "the game didn't use the test folder, so it was closed".into(),
        ));
    }

    let pid = child.id();
    match autostart(pid, &user, || is_open(&mut child)) {
        Ok(()) => println!("The game is running"),
        Err(why) => {
            println!("Couldn't start it by itself: {why}");
            if is_open(&mut child) {
                println!("{}", describe_steps(tag));
            }
        }
    }

    let mut collector = Collector::new(&user, folder, every, until);
    let mut newest: Option<PathBuf> = None;
    let mut warned = false;
    let mut finished = false;
    let mut stalled = false;
    let mut crash = None;
    let mut relaunches = 0;
    let mut reloaded_at: Option<u32> = None;

    loop {
        let mut date = log_date(&user);
        let mut since = Instant::now();
        let mut tries = 0;
        while is_open(&mut child) {
            thread::sleep(CHECK_EVERY);
            if let Some(found) = collector.collect() {
                if !found.date.observing && !warned {
                    warned = true;
                    println!(
                        "The AI isn't playing {tag}, type \"observe\" in the console if you want it to"
                    );
                }
                if let Some(file) = found.file {
                    println!("Saved {}", base_name(&file));
                    newest = Some(file);
                }
                if found.date.year >= until {
                    finished = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
            let now = log_date(&user);
            if now != date {
                date = now;
                since = Instant::now();
                tries = 0;
            } else if tries < OBSERVE_TRIES && since.elapsed() >= STUCK_AFTER * (tries + 1) {
                tries += 1;
                let picture = folder.join(format!(
                    "stopped_{}_{tries}.png",
                    date.as_deref().unwrap_or("unknown").replace('.', "_")
                ));
                println!(
                    "The game date hasn't moved for a minute, so it clicks Observe and unpauses (a picture of the game is in {})",
                    base_name(&picture)
                );
                if let Err(why) = observe_again(child.id(), &user, &picture) {
                    println!("Couldn't: {why}");
                }
            }
            if collector.still_for() >= STALLED_AFTER {
                stalled = true;
                println!(
                    "The game date hasn't moved for {} minutes, so the game was closed",
                    STALLED_AFTER.as_secs() / 60
                );
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
        if finished || stalled {
            break;
        }
        if folders_in(&user.join("crashes")).len() <= crashes_before + relaunches {
            break;
        }
        crash = crash_report(&user);
        let save = user.join("save games").join("autosave.hoi4");
        let Some(at) = header_of(&save).map(|d| d.year * 12 + d.month) else {
            println!("The game crashed before it saved anything to start again from");
            break;
        };
        if reloaded_at.is_some_and(|from| collector.latest().unwrap_or(0) < from + BAD_SAVE_MONTHS)
        {
            println!(
                "The game crashed again within {BAD_SAVE_MONTHS} months of the save it was started from, so that save is taken as bad"
            );
            break;
        }
        relaunches += 1;
        reloaded_at = Some(at);
        println!(
            "The game crashed, so it starts again from its save of {}.{:02} (crash report in {})",
            at / 12,
            at % 12,
            crash
                .as_ref()
                .map_or(String::new(), |c| c.display().to_string())
        );
        let logs = user.join("logs");
        let _ = fs::rename(
            logs.join("game.log"),
            logs.join(format!("game_before_crash_{relaunches}.log")),
        );
        let again: Vec<String> = args
            .iter()
            .filter(|a| !a.starts_with("-start_tag="))
            .cloned()
            .collect();
        child = match launch(program, &again) {
            Ok(c) => c,
            Err(why) => {
                println!("Couldn't start the game again: {why}");
                break;
            }
        };
        collector.restart();
        match resume(child.id(), &user, || is_open(&mut child)) {
            Ok(()) => println!("The game is running again"),
            Err(why) => println!("Couldn't start it again by itself: {why}"),
        }
    }

    if newest.is_none() {
        println!("The game was closed before it saved anything");
    }
    if let Some(file) = finish_saves(folder) {
        newest = Some(file);
    }
    Ok(SingleRunResult {
        save: newest,
        finished,
        stalled,
        crash: if finished || stalled { None } else { crash },
    })
}

/// Once a run is over, keeps a compressed copy of the game's last autosave if it is later than
/// every save the run kept, then removes the game's own uncompressed saves, as each is a few
/// hundred MB. Returns the copy it kept. The saves are left if the copy doesn't read back the same.
pub fn finish_saves(folder: &Path) -> Option<PathBuf> {
    let games = folder.join("user").join("save games");
    let autosave = games.join("autosave.hoi4");
    let mut kept = None;
    if let Some(date) = header_of(&autosave) {
        let name = format!("{}_{:02}", date.year, date.month);
        let later = saves_in(folder)
            .iter()
            .all(|s| s.name.get(..7).is_none_or(|stem| stem < name.as_str()));
        if later {
            let dest = folder.join(format!("{name}.hoi4.zst"));
            let bytes = fs::read(&autosave).ok()?;
            write_compressed(&bytes, &dest).ok()?;
            if crate::save::save_bytes(&dest).ok()? != bytes {
                let _ = fs::remove_file(&dest);
                return None;
            }
            kept = Some(dest);
        }
    }
    for entry in fs::read_dir(&games).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "hoi4") {
            let _ = fs::remove_file(path);
        }
    }
    kept
}

/// The run folders of a test, saves or not.
pub fn run_folders(batch: &Path) -> Vec<PathBuf> {
    folders_in(batch)
        .into_iter()
        .filter(|f| run_number(f) > 0)
        .collect()
}

fn launch(program: &Path, args: &[String]) -> Result<std::process::Child> {
    Command::new(program.join("hoi4.exe"))
        .args(args)
        .current_dir(program)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Failure(format!("the game didn't start: {e}")))
}

fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().map(|ft| ft.is_dir()).unwrap_or(false))
        .map(|e| e.path())
        .collect()
}

fn run_number(folder: &Path) -> usize {
    run_num_re()
        .captures(&base_name(folder))
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct RunInfo {
    pub run: usize,
    pub saves: Vec<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct BatchInfo {
    pub name: String,
    pub runs: Vec<RunInfo>,
    pub time: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct SaveItem {
    pub file: PathBuf,
    pub folder: String,
    pub name: String,
    pub time: Option<SystemTime>,
}

/// The runs of a test that kept a save, in order, each with its saves oldest first. Save names sort
/// by date.
pub fn runs_in(batch: &Path) -> Vec<RunInfo> {
    let mut runs = Vec::new();
    for folder in folders_in(batch) {
        let num = run_number(&folder);
        if num == 0 {
            continue;
        }
        let mut saves: Vec<PathBuf> = saves_in(&folder).into_iter().map(|s| s.file).collect();
        saves.sort();
        if !saves.is_empty() {
            runs.push(RunInfo { run: num, saves });
        }
    }
    runs.sort_by_key(|r| r.run);
    runs
}

/// Every test, newest first.
pub fn test_batches() -> Vec<BatchInfo> {
    let mut batches = Vec::new();
    for folder in folders_in(&test_folder()) {
        let runs = runs_in(&folder);
        if !runs.is_empty() {
            let time = fs::metadata(&folder).and_then(|m| m.modified()).ok();
            batches.push(BatchInfo {
                name: base_name(&folder),
                runs,
                time,
            });
        }
    }
    batches.sort_by(|a, b| b.time.cmp(&a.time));
    batches
}

/// Reads `1-3,5` as runs 1, 2, 3 and 5.
pub fn pick_runs(runs: Vec<RunInfo>, text: Option<&str>) -> Result<Vec<RunInfo>> {
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return Ok(runs);
    };
    let mut wanted = BTreeSet::new();
    for part in text.split(',') {
        let Some(cap) = range_re().captures(part) else {
            return Err(Failure(format!(
                "{text} is not a list of runs, such as 1-3,5"
            )));
        };
        let low: usize = cap[1].parse().unwrap_or(0);
        let high: usize = cap
            .get(2)
            .and_then(|m| m.as_str().parse().ok())
            .unwrap_or(low);
        for r in low..=high {
            wanted.insert(r);
        }
    }
    let picked: Vec<RunInfo> = runs
        .into_iter()
        .filter(|r| wanted.contains(&r.run))
        .collect();
    if picked.is_empty() {
        return Err(Failure(format!("none of the runs {text} have a save yet")));
    }
    Ok(picked)
}

/// Every save kept by test runs, newest first.
pub fn test_saves() -> Vec<SaveItem> {
    let tf = test_folder();
    let mut saves = Vec::new();
    for batch in folders_in(&tf) {
        for run in folders_in(&batch) {
            for mut save in saves_in(&run) {
                if let Some(parent) = save.file.parent() {
                    save.folder = parent
                        .strip_prefix(&tf)
                        .unwrap_or(parent)
                        .to_string_lossy()
                        .into_owned();
                }
                saves.push(save);
            }
        }
    }
    saves.sort_by(|a, b| b.time.cmp(&a.time));
    saves
}

/// Your own saves. The menu offers these after the ones from test runs.
pub fn own_saves() -> Vec<SaveItem> {
    saves_in(&user_folder().join("save games"))
}

fn saves_in(folder: &Path) -> Vec<SaveItem> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let folder_name = base_name(folder);
    let mut saves = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_save_name(&name) {
            continue;
        }
        let file = entry.path();
        let time = fs::metadata(&file).and_then(|m| m.modified()).ok();
        saves.push(SaveItem {
            file,
            folder: folder_name.clone(),
            name,
            time,
        });
    }
    saves
}
