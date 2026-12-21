//! Gets a test game going: waits for it to load, hands the nation to the AI, and sets the speed.

use std::fs;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

use regex::Regex;

use crate::files::read_latin1;

const KEYS_PS1: &str = include_str!("keys.ps1");
const CONSOLE: &str = "key:192";
const ENTER: &str = "key:13";
const SPEED_UP: &str = "key:107|wait:60";
const UNPAUSE: &str = "key:32";
/// Typing goes to the map unless the console's input line is clicked. This is where it is,
/// from the window's corner, at a gui_scale of 1, which `run` sets in the test's settings.
const INPUT_LINE: &str = "click:235,528";
/// The main menu's Single Player button and then the Continue button that loads the newest save,
/// measured from the middle of the window, where the menu sits.
const CONTINUE: &str = "middle:0,-93|wait:1500|middle:0,-77";
/// The Observe button of the dialog the game shows when the nation being watched is gone.
const OBSERVE: &str = "middle:334,338|wait:1500";
/// Turns on the monthly AI_STATE lines in game.log, which `decisions` reads.
const LOGGING_EVENT: &str = "ai_logging.1";

/// Events still pop up for a moment after it has loaded.
const SETTLE: Duration = Duration::from_millis(1500);
/// The game writes its first log within seconds, long before it can save.
const FOLDER_LIMIT: Duration = Duration::from_secs(60);
const LOAD_LIMIT: Duration = Duration::from_secs(600);
const MOVE_LIMIT: Duration = Duration::from_secs(90);
/// The menu takes a while to draw after the log says the game has reset.
const MENU_SETTLE: Duration = Duration::from_secs(20);
/// How much of the end of game.log to read for its last date: lines come every second or two.
const TAIL: u64 = 8192;
const CHECK_EVERY: Duration = Duration::from_millis(250);

fn loaded_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?s)Launching SINGLEPLAYER-game.*End RestoreDeviceObjects").unwrap()
    })
}

fn date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?m)^\[[\d:]+\]\[(\d{4}\.\d\d\.\d\d)").unwrap())
}

fn steps_arg() -> String {
    let event_step = format!("type:event {LOGGING_EVENT}");
    let steps = [
        CONSOLE,
        "wait:1000",
        INPUT_LINE,
        "wait:500",
        &event_step,
        ENTER,
        "wait:300",
        "type:observe",
        ENTER,
        "wait:300",
        CONSOLE,
        "wait:300",
        SPEED_UP,
        SPEED_UP,
        SPEED_UP,
        SPEED_UP,
        SPEED_UP,
        UNPAUSE,
    ];
    steps.join("|")
}

/// The game date of the last line of game.log, read from its end only, as it grows to tens of MB.
pub fn log_date(user: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = fs::File::open(user.join("logs").join("game.log")).ok()?;
    let size = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL))).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text: String = bytes.iter().map(|&b| b as char).collect();
    last_date(&text)
}

/// Sends steps to the game straight away and waits until they are done.
fn send_keys(game_id: u32, user: &Path, steps: &str) -> Result<(), String> {
    let script_file = user.join("ai_templates_keys.ps1");
    fs::write(&script_file, KEYS_PS1)
        .map_err(|e| format!("couldn't write {}: {e}", script_file.display()))?;
    let status = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_file.to_string_lossy(),
            "-GameId",
            &game_id.to_string(),
            "-Steps",
            steps,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = fs::remove_file(&script_file);
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) if s.code() == Some(3) => Err("Windows refused the click".into()),
        Ok(s) => Err(format!("typing into the game failed ({s})")),
        Err(e) => Err(format!(
            "couldn't start PowerShell to type the commands: {e}"
        )),
    }
}

/// Clicks Observe on the dialog the game stops on when the nation being watched is gone, which
/// hands the view to another nation, and unpauses. Saves a picture of the game first, so what it
/// was stuck on can be checked afterwards.
pub fn observe_again(game_id: u32, user: &Path, picture: &Path) -> Result<(), String> {
    let steps = format!(
        "snap:{}|{OBSERVE}|{UNPAUSE}",
        picture.to_string_lossy().replace('\\', "/")
    );
    send_keys(game_id, user, &steps)
}

/// Loads the newest save from the main menu of a game started without a nation, then types the
/// same commands as at the start, as a loaded save is played by you again rather than the AI.
/// game.log has to be one the new game wrote, or the old one's lines would count.
pub fn resume<R: FnMut() -> bool>(game_id: u32, user: &Path, mut running: R) -> Result<(), String> {
    let file = user.join("logs").join("game.log");
    if wait_until(
        || read_log(&file).contains("Resetting game"),
        LOAD_LIMIT,
        &mut running,
    ) != Wait::Met
    {
        return Err("the game didn't reach its main menu".into());
    }
    thread::sleep(MENU_SETTLE);
    send_keys(game_id, user, CONTINUE)?;
    if wait_until(
        || loaded_re().is_match(&read_log(&file)),
        LOAD_LIMIT,
        &mut running,
    ) != Wait::Met
    {
        return Err("the save didn't load".into());
    }
    thread::sleep(SETTLE);
    let before = log_date(user);
    send_keys(game_id, user, &steps_arg())?;
    match wait_until(|| log_date(user) != before, MOVE_LIMIT, running) {
        Wait::Met => Ok(()),
        Wait::Closed => Err("the game closed after the save loaded".into()),
        Wait::TimedOut => Err(format!(
            "the date hadn't moved {} seconds after the save loaded",
            MOVE_LIMIT.as_secs()
        )),
    }
}

fn read_log(file: &Path) -> String {
    read_latin1(file).unwrap_or_default()
}

/// The last game date in the log. Every log line starts with [time][game date], such as
/// [23:41:02][2275.02.28.01].
fn last_date(log: &str) -> Option<String> {
    date_re()
        .captures_iter(log)
        .last()
        .map(|cap| cap[1].to_string())
}

/// How a wait ended.
#[derive(PartialEq)]
enum Wait {
    Met,
    TimedOut,
    Closed,
}

fn wait_until<F, R>(mut condition: F, limit: Duration, mut running: R) -> Wait
where
    F: FnMut() -> bool,
    R: FnMut() -> bool,
{
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if !running() {
            return Wait::Closed;
        }
        if condition() {
            return Wait::Met;
        }
        thread::sleep(CHECK_EVERY);
    }
    Wait::TimedOut
}

/// Writes the embedded `keys.ps1` into the test user folder so the compiled binary
/// requires no external script files at runtime.
fn start_keys(game_id: u32, script_file: &Path, go: &Path) -> Result<Child, String> {
    fs::write(script_file, KEYS_PS1)
        .map_err(|e| format!("couldn't write {}: {e}", script_file.display()))?;
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_file.to_string_lossy(),
            "-GameId",
            &game_id.to_string(),
            "-Go",
            &go.to_string_lossy(),
            "-Steps",
            &steps_arg(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("couldn't start PowerShell to type the commands: {e}"))
}

/// Without this check, a folder the game ignores would mean it saves over your own games.
pub fn uses_folder<R: FnMut() -> bool>(user: &Path, running: R) -> bool {
    let sys_log = user.join("logs").join("system.log");
    wait_until(|| sys_log.exists(), FOLDER_LIMIT, running) == Wait::Met
}

/// Gets the date moving, or says why it didn't. `running` says if the game is still open.
/// Removing the two hand-off files can fail only when they are already gone, so that is ignored.
pub fn autostart<R: FnMut() -> bool>(
    game_id: u32,
    user: &Path,
    mut running: R,
) -> Result<(), String> {
    let file = user.join("logs").join("game.log");
    let go = user.join("ai_templates_go");
    let script_file = user.join("ai_templates_keys.ps1");
    let _ = fs::remove_file(&go);

    let mut typing = start_keys(game_id, &script_file, &go)?;
    let loaded = wait_until(
        || loaded_re().is_match(&read_log(&file)),
        LOAD_LIMIT,
        &mut running,
    );
    if loaded != Wait::Met {
        let _ = fs::write(&go, "stop");
        let _ = typing.wait();
        let _ = fs::remove_file(&script_file);
        return Err(match loaded {
            Wait::Closed => "the game closed while loading".into(),
            _ => format!(
                "the game hadn't loaded after {} seconds",
                LOAD_LIMIT.as_secs()
            ),
        });
    }

    thread::sleep(SETTLE);
    let before = last_date(&read_log(&file));
    println!(
        "Typing the commands into the game. Moving the mouse is fine, but don't click or type until it's done."
    );
    fs::write(&go, "go").map_err(|e| format!("couldn't write {}: {e}", go.display()))?;

    let typed = typing.wait();
    let _ = fs::remove_file(&go);
    let _ = fs::remove_file(&script_file);
    match typed {
        Ok(status) if status.success() => {}
        Ok(status) if status.code() == Some(3) => {
            return Err("Windows refused the click on the console's input line".into())
        }
        Ok(status) => return Err(format!("typing the commands failed ({status})")),
        Err(e) => return Err(format!("typing the commands failed: {e}")),
    }

    match wait_until(
        || last_date(&read_log(&file)) != before,
        MOVE_LIMIT,
        running,
    ) {
        Wait::Met => Ok(()),
        Wait::Closed => Err("the game closed after the commands were typed".into()),
        Wait::TimedOut => Err(format!(
            "the date hadn't moved {} seconds after the commands were typed",
            MOVE_LIMIT.as_secs()
        )),
    }
}
