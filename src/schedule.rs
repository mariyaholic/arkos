//! Quiet snapshots scheduled for idle time on AC power.

use crate::exit::{Error, Result};
use crate::paths::atomic_write;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Task Scheduler path of the one Arkos task.
pub const TASK_NAME: &str = r"\mariyaholic\Arkos quiet snapshot";
/// Minutes of no user input before the task may start.
pub const IDLE_MINUTES: u32 = 5;
/// Seconds between quiet checks while a scheduled scan runs.
pub const WATCH_SECONDS: u64 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Every {
    Daily,
    Weekly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Mon,
    Tue,
    Wed,
    Thu,
    Fri,
    Sat,
    Sun,
}

impl Weekday {
    fn xml(self) -> &'static str {
        match self {
            Weekday::Mon => "Monday",
            Weekday::Tue => "Tuesday",
            Weekday::Wed => "Wednesday",
            Weekday::Thu => "Thursday",
            Weekday::Fri => "Friday",
            Weekday::Sat => "Saturday",
            Weekday::Sun => "Sunday",
        }
    }
}

/// What `schedule install` registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub volume: String,
    pub path: Option<String>,
    pub every: Every,
    pub day: Weekday,
    /// Local time of day, `HH:MM`.
    pub at: String,
    pub keep: u32,
    pub home: PathBuf,
    pub exe: PathBuf,
}

/// Parse `H:MM` or `HH:MM` (24-hour) into a normalised `HH:MM`.
pub fn parse_time(value: &str) -> Result<String> {
    let bad = || {
        Error::Cli(format!(
            "--at takes a 24-hour time such as 03:00, not {value:?}"
        ))
    };
    let (h, m) = value.trim().split_once(':').ok_or_else(bad)?;
    let h: u8 = h.parse().map_err(|_| bad())?;
    let m: u8 = m.parse().map_err(|_| bad())?;
    if h > 23 || m > 59 {
        return Err(bad());
    }
    Ok(format!("{h:02}:{m:02}"))
}

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Quote one argument for a Windows command line (the `CommandLineToArgvW` rules).
pub fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            let escapes = if c == '"' {
                backslashes * 2 + 1
            } else {
                backslashes
            };
            out.extend(std::iter::repeat_n('\\', escapes));
            out.push(c);
            backslashes = 0;
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

/// The arguments the task passes to `arkos.exe`.
pub fn run_arguments(plan: &Plan) -> Vec<String> {
    let mut args = ["schedule", "run", "--volume", &plan.volume]
        .map(str::to_owned)
        .to_vec();
    if let Some(path) = &plan.path {
        args.extend(["--path".to_owned(), path.clone()]);
    }
    args.extend([
        "--keep".into(),
        plan.keep.to_string(),
        "--home".into(),
        plan.home.to_string_lossy().into_owned(),
    ]);
    args
}

/// The Task Scheduler 1.2 definition for `plan`. The action starts `conhost.exe --headless` so
/// the console program runs without a window in the user's session, where the fullscreen check
/// can see the screen.
pub fn task_xml(plan: &Plan) -> String {
    let schedule = match plan.every {
        Every::Daily => "<ScheduleByDay><DaysInterval>1</DaysInterval></ScheduleByDay>".to_owned(),
        Every::Weekly => format!(
            "<ScheduleByWeek><WeeksInterval>1</WeeksInterval><DaysOfWeek><{0} /></DaysOfWeek></ScheduleByWeek>",
            plan.day.xml()
        ),
    };
    let mut arguments = vec![
        "--headless".to_owned(),
        quote_arg(&plan.exe.to_string_lossy()),
    ];
    arguments.extend(run_arguments(plan).iter().map(|a| quote_arg(a)));
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Arkos: one read-only snapshot of {volume}, only when the machine is idle, on AC power and not in a fullscreen game. Remove with: arkos schedule remove</Description>
    <URI>{uri}</URI>
  </RegistrationInfo>
  <Triggers><CalendarTrigger>
      <StartBoundary>2026-01-01T{at}:00</StartBoundary>
      <Enabled>true</Enabled>
      {schedule}
  </CalendarTrigger></Triggers>
  <Principals><Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings>
      <Duration>PT{idle}M</Duration>
      <WaitTimeout>PT12H</WaitTimeout>
      <StopOnIdleEnd>false</StopOnIdleEnd>
      <RestartOnIdle>false</RestartOnIdle>
    </IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>true</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT2H</ExecutionTimeLimit>
    <Priority>7</Priority>
  </Settings>
  <Actions Context="Author"><Exec>
      <Command>%SystemRoot%\System32\conhost.exe</Command>
      <Arguments>{arguments}</Arguments>
  </Exec></Actions>
</Task>
"#,
        volume = xml_escape(&plan.volume),
        uri = xml_escape(TASK_NAME),
        at = xml_escape(&plan.at),
        schedule = schedule,
        idle = IDLE_MINUTES,
        arguments = xml_escape(&arguments.join(" ")),
    )
}

/// How the last `schedule run` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    /// A snapshot was taken.
    Scanned,
    /// The run did not start a scan.
    Skipped,
    /// A scan started and was stopped; its snapshot is marked abandoned on the next open.
    Stopped,
    /// The scan failed.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub at: i64,
    pub outcome: Outcome,
    pub reason: Option<String>,
    pub snapshot: Option<i64>,
    pub alerts: Option<usize>,
    pub pruned: Option<usize>,
}

/// `<home>/schedule.json`: the installed plan and the last run. Status reads it, so it never has
/// to parse localised `schtasks` output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub plan: Option<Plan>,
    pub last_run: Option<RunRecord>,
}

impl State {
    pub fn path(home: &Path) -> PathBuf {
        home.join("schedule.json")
    }

    /// Read the state; a missing or unreadable file reads as empty.
    pub fn load(home: &Path) -> State {
        fs::read(Self::path(home))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, home: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| Error::Cli(e.to_string()))?;
        atomic_write(
            &Self::path(home),
            &bytes,
            "arkos-schedule",
            "write schedule state",
        )
    }
}

/// Power as the quiet check sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Ac,
    Battery,
    Unknown,
}

/// What holds the screen, from `SHQueryUserNotificationState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Nothing blocks a background job (desktop, locked, screen saver, quiet hours).
    Free,
    /// A fullscreen Direct3D game.
    Game,
    /// A fullscreen app, a presentation, or an app in Windows' fullscreen mode.
    Fullscreen,
    Unknown,
}

/// Why a scheduled scan must not run now, or `None` when it may.
pub fn quiet_reason(power: Power, screen: Screen) -> Option<&'static str> {
    match (power, screen) {
        (Power::Battery, _) => Some("on battery"),
        (_, Screen::Game) => Some("a fullscreen game is running"),
        (_, Screen::Fullscreen) => Some("a fullscreen app or presentation is running"),
        _ => None,
    }
}

/// Probe power and screen now. Debug builds read `ARKOS_QUIET_TEST` (`battery`, `game` or
/// `fullscreen`) so the tests can drive both paths on any machine.
pub fn probe() -> (Power, Screen) {
    #[cfg(debug_assertions)]
    if let Ok(value) = std::env::var("ARKOS_QUIET_TEST") {
        match value.as_str() {
            "battery" => return (Power::Battery, Screen::Free),
            "game" => return (Power::Ac, Screen::Game),
            "fullscreen" => return (Power::Ac, Screen::Fullscreen),
            _ => {}
        }
    }
    (power(), screen())
}

#[cfg(windows)]
fn power() -> Power {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: `status` is a valid out pointer for the duration of the call.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return Power::Unknown;
    }
    match status.ACLineStatus {
        0 => Power::Battery,
        1 => Power::Ac,
        _ => Power::Unknown,
    }
}

#[cfg(target_os = "linux")]
fn power() -> Power {
    let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
        return Power::Unknown;
    };
    let mut mains = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        let kind = fs::read_to_string(dir.join("type")).unwrap_or_default();
        if kind.trim() != "Mains" {
            continue;
        }
        let online = fs::read_to_string(dir.join("online")).unwrap_or_default();
        match online.trim() {
            "1" => return Power::Ac,
            "0" => mains = Some(Power::Battery),
            _ => {}
        }
    }
    mains.unwrap_or(Power::Unknown)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn power() -> Power {
    Power::Unknown
}

#[cfg(windows)]
fn screen() -> Screen {
    use windows_sys::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_APP, QUNS_BUSY, QUNS_PRESENTATION_MODE,
        QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    let mut state = 0;
    // SAFETY: `state` is a valid out pointer for the duration of the call.
    if unsafe { SHQueryUserNotificationState(&mut state) } < 0 {
        return Screen::Unknown;
    }
    match state {
        QUNS_RUNNING_D3D_FULL_SCREEN => Screen::Game,
        QUNS_BUSY | QUNS_PRESENTATION_MODE | QUNS_APP => Screen::Fullscreen,
        _ => Screen::Free,
    }
}

#[cfg(not(windows))]
fn screen() -> Screen {
    Screen::Unknown
}

/// Lower this process's I/O and memory priority for the rest of the run (Windows background
/// mode). Elsewhere it does nothing.
pub fn enter_background_mode() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentProcess, SetPriorityClass, PROCESS_MODE_BACKGROUND_BEGIN,
        };
        // SAFETY: the pseudo handle of the current process is always valid.
        unsafe { SetPriorityClass(GetCurrentProcess(), PROCESS_MODE_BACKGROUND_BEGIN) != 0 }
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
fn run_schtasks(action: &str, extra: &[&std::ffi::OsStr]) -> Result<std::process::Output> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    std::process::Command::new(PathBuf::from(root).join(r"System32\schtasks.exe"))
        .args([action, "/TN", TASK_NAME])
        .args(extra)
        .output()
        .map_err(|source| Error::Io {
            context: "run schtasks",
            source,
        })
}

#[cfg(windows)]
fn require_task_success(what: &str, out: &std::process::Output) -> Result<()> {
    if out.status.success() {
        return Ok(());
    }
    Err(Error::Refused(format!(
        "Task Scheduler refused to {what} (schtasks exit {}): {}",
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

#[cfg(windows)]
pub fn install(plan: &Plan) -> Result<()> {
    use std::ffi::OsStr;
    let bytes: Vec<_> = [0xff, 0xfe]
        .into_iter()
        .chain(task_xml(plan).encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let file = plan
        .home
        .join(crate::paths::temp_name("arkos-schedule-task"))
        .with_extension("xml");
    atomic_write(&file, &bytes, "arkos-task-xml", "write the task definition")?;
    let output = run_schtasks(
        "/Create",
        &[OsStr::new("/XML"), file.as_os_str(), OsStr::new("/F")],
    );
    let _ = fs::remove_file(file);
    require_task_success("create the task", &output?)
}

#[cfg(not(windows))]
pub fn install(_plan: &Plan) -> Result<()> {
    Err(Error::Unsupported(
        "scheduled snapshots are installed through Windows Task Scheduler; on this system, run \
         `arkos schedule run --volume <root>` from cron or a systemd timer"
            .into(),
    ))
}

#[cfg(windows)]
pub fn remove() -> Result<bool> {
    if task_exists()? != Some(true) {
        return Ok(false);
    }
    let output = run_schtasks("/Delete", &[std::ffi::OsStr::new("/F")])?;
    require_task_success("delete the task", &output)?;
    Ok(true)
}

#[cfg(not(windows))]
pub fn remove() -> Result<bool> {
    Ok(false)
}

#[cfg(windows)]
pub fn task_exists() -> Result<Option<bool>> {
    Ok(Some(run_schtasks("/Query", &[])?.status.success()))
}

#[cfg(not(windows))]
pub fn task_exists() -> Result<Option<bool>> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> Plan {
        Plan {
            volume: "C:".into(),
            path: Some(r"C:\Users\Maria\My Games".into()),
            every: Every::Weekly,
            day: Weekday::Sat,
            at: "03:00".into(),
            keep: 6,
            home: PathBuf::from(r"C:\Users\Maria\AppData\Local\mariyaholic\shimatsu"),
            exe: PathBuf::from(r"C:\Program Files\Arkos\arkos.exe"),
        }
    }

    #[test]
    fn times_are_normalised_and_checked() {
        for (time, expected) in [("3:05", "03:05"), ("23:59", "23:59")] {
            assert_eq!(parse_time(time).unwrap(), expected);
        }
        for bad in ["24:00", "12:60", "noon", "12", ":30", "-1:00"] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn arguments_quote_like_windows_expects() {
        for (arg, expected) in [
            ("C:", "C:"),
            (r"C:\Program Files\x", r#""C:\Program Files\x""#),
            (r"C:\a b\", r#""C:\a b\\""#),
            (r#"say "hi""#, r#""say \"hi\"""#),
            ("", r#""""#),
        ] {
            assert_eq!(quote_arg(arg), expected);
        }
    }

    #[test]
    fn the_task_is_unelevated_idle_ac_only_and_headless() {
        let xml = task_xml(&plan());
        for needle in [
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<LogonType>InteractiveToken</LogonType>",
            "<DisallowStartIfOnBatteries>true</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>true</StopIfGoingOnBatteries>",
            "<RunOnlyIfIdle>true</RunOnlyIfIdle>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<Priority>7</Priority>",
            "<Saturday />",
            "<StartBoundary>2026-01-01T03:00:00</StartBoundary>",
            r"<Command>%SystemRoot%\System32\conhost.exe</Command>",
            r#"<Arguments>--headless &quot;C:\Program Files\Arkos\arkos.exe&quot; schedule run --volume C: --path &quot;C:\Users\Maria\My Games&quot; --keep 6 --home C:\Users\Maria\AppData\Local\mariyaholic\shimatsu</Arguments>"#,
        ] {
            assert!(xml.contains(needle), "missing {needle}\n{xml}");
        }
        assert!(!xml.contains("HighestAvailable"));
        assert!(!xml.contains("--mode"), "the run picks the walk itself");
    }

    #[test]
    fn daily_tasks_repeat_every_day() {
        let mut p = plan();
        p.every = Every::Daily;
        assert!(task_xml(&p).contains("<DaysInterval>1</DaysInterval>"));
    }

    #[test]
    fn battery_and_fullscreen_keep_the_scan_away() {
        assert_eq!(quiet_reason(Power::Ac, Screen::Free), None);
        assert_eq!(quiet_reason(Power::Unknown, Screen::Unknown), None);
        assert_eq!(
            quiet_reason(Power::Battery, Screen::Free),
            Some("on battery")
        );
        assert!(quiet_reason(Power::Ac, Screen::Game)
            .unwrap()
            .contains("game"));
        assert!(quiet_reason(Power::Unknown, Screen::Fullscreen).is_some());
    }

    #[test]
    fn state_round_trips_and_a_missing_file_reads_empty() {
        let dir = std::env::temp_dir().join(crate::paths::temp_name("arkos-schedule-test"));
        assert_eq!(State::load(&dir), State::default());
        let state = State {
            plan: Some(plan()),
            last_run: Some(RunRecord {
                at: 1,
                outcome: Outcome::Skipped,
                reason: Some("on battery".into()),
                snapshot: None,
                alerts: None,
                pruned: None,
            }),
        };
        state.save(&dir).unwrap();
        assert_eq!(State::load(&dir), state);
        fs::remove_dir_all(&dir).unwrap();
    }
}
