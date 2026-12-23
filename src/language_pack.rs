//! Installs the part of the English language pack that reads text from pictures.
//!
//! Windows itself downloads and installs it, in a hidden PowerShell with administrator
//! rights. That one writes its progress to a file, so it does not matter which program
//! shows it: the app does, and a terminal takes over when the app is closed.

use crate::ocr::LANGUAGE;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows::core::{HSTRING, PCWSTR, w};

/// How often to look at the progress.
pub const LOOK_EVERY: Duration = Duration::from_millis(500);
/// The installer writes twice a second, so after this long without news it is gone.
const SILENT_FOR: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Working(u8),
    Done,
    /// Installed, but Windows wants to restart first.
    Restart,
    Failed(String),
}

impl Progress {
    /// `None` if the file was only half written, or is not one of ours.
    fn parse(text: &str) -> Option<Self> {
        let (word, rest) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
        Some(match word {
            "working" => Self::Working(rest.parse().ok().filter(|p| *p <= 100)?),
            "done" => Self::Done,
            "restart" => Self::Restart,
            "failed" => Self::Failed(rest.trim().into()),
            _ => return None,
        })
    }
}

fn file() -> PathBuf {
    std::env::temp_dir().join("rust-mayhem-language-pack.txt")
}

/// Whether an installation is going on right now, possibly from before the app was closed.
pub fn is_installing() -> bool {
    let file = file();
    let recent = std::fs::metadata(&file)
        .and_then(|data| data.modified())
        .is_ok_and(|time| {
            let age = SystemTime::now().duration_since(time);
            age.unwrap_or_default() < SILENT_FOR
        });
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    recent && matches!(Progress::parse(&text), Some(Progress::Working(_)))
}

/// Starts the installation. Windows asks the player for permission first, and this waits
/// for the answer.
pub fn install() -> Result<()> {
    let file = file();
    // What the last installation wrote must not be mistaken for news.
    let _ = std::fs::remove_file(&file);
    let command = format!(
        "Add-WindowsCapability -Online -Name 'Language.OCR~~~{LANGUAGE}~0.0.1.0' -ErrorAction Stop"
    );
    powershell(&install_script(&file, &command), true)
}

/// Opens a terminal that shows the rest of the installation.
pub fn show_in_terminal() -> Result<()> {
    powershell(&terminal_script(&file()), false)
}

/// Follows an installation until it is over, and tells about every change.
pub fn follow(mut tell: impl FnMut(Progress)) {
    follow_file(&file(), SILENT_FOR, &mut tell);
}

fn follow_file(file: &Path, silent_for: Duration, tell: &mut dyn FnMut(Progress)) {
    let mut last = None;
    let mut last_change = None;
    // Counted instead of measured, so that a computer that slept is not mistaken for this.
    let mut silent = Duration::ZERO;
    while silent < silent_for {
        std::thread::sleep(LOOK_EVERY);
        let change = std::fs::metadata(file)
            .and_then(|data| data.modified())
            .ok();
        silent += LOOK_EVERY;
        if change.is_some() && change != last_change {
            last_change = change;
            silent = Duration::ZERO;
        }
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let Some(progress) = Progress::parse(&text) else {
            continue;
        };
        if last.as_ref() != Some(&progress) {
            tell(progress.clone());
        }
        if !matches!(progress, Progress::Working(_)) {
            return;
        }
        last = Some(progress);
    }
    tell(Progress::Failed("the installation was interrupted".into()));
}

/// Text for a PowerShell script, which also takes curly quotes for the end of a text.
fn quoted(path: &Path) -> String {
    let mut text = String::from("'");
    for c in path.to_string_lossy().chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            text.push(c);
        }
        text.push(c);
    }
    text + "'"
}

// The scripts are passed on a command line, so they cannot have double quotes in them.
// They are not saved as files, because anyone could change those before they run as
// administrator.

/// Runs `command` and writes to `file` how far it is.
fn install_script(file: &Path, command: &str) -> String {
    let file = quoted(file);
    format!(
        "$file = {file}
function Report($text) {{ try {{ [IO.File]::WriteAllText($file, $text) }} catch {{ }} }}
Report 'working 0'
try {{
  $shell = [PowerShell]::Create()
  [void]$shell.AddScript({{ {command} }})
  $job = $shell.BeginInvoke()
  $percent = 0
  while (-not $job.IsCompleted) {{
    $count = $shell.Streams.Progress.Count
    if ($count -gt 0) {{
      $now = $shell.Streams.Progress[$count - 1].PercentComplete
      if ($now -gt $percent) {{ $percent = [Math]::Min($now, 100) }}
    }}
    Report ('working ' + $percent)
    Start-Sleep -Milliseconds 500
  }}
  $result = $shell.EndInvoke($job)
  if ($shell.Streams.Error.Count -gt 0) {{ throw $shell.Streams.Error[0] }}
  if ($result | Where-Object {{ $_.RestartNeeded }}) {{ Report 'restart' }} else {{ Report 'done' }}
}} catch {{
  $cause = $_.Exception
  while ($cause.InnerException) {{ $cause = $cause.InnerException }}
  Report ('failed ' + ($cause.Message -replace '\\s+', ' '))
}}"
    )
}

/// Shows what is in `file` until the installation is over.
fn terminal_script(file: &Path) -> String {
    let file = quoted(file);
    let silent = SILENT_FOR.as_millis() / LOOK_EVERY.as_millis();
    let pause = LOOK_EVERY.as_millis();
    format!(
        "$file = {file}
$Host.UI.RawUI.WindowTitle = 'Rust Mayhem: English language pack'
Write-Host 'Rust Mayhem was closed, but Windows is still installing the English language pack.'
Write-Host 'Closing this window does not stop it.'
Write-Host ''
$silent = 0
$last = $null
while ($true) {{
  try {{ $text = [IO.File]::ReadAllText($file) }} catch {{ $text = '' }}
  $change = [IO.File]::GetLastWriteTimeUtc($file)
  if ($change -eq $last) {{ $silent++ }} else {{ $silent = 0; $last = $change }}
  if ($text -match '^working (\\d+)$') {{
    $percent = [int]$Matches[1]
    $full = [Math]::Floor($percent * 0.4)
    Write-Host ([char]13 + '[' + ('#' * $full) + ('-' * (40 - $full)) + '] ' + $percent + '%  ') -NoNewline
  }} elseif ($text -eq 'done') {{
    Write-Host ([char]13 + '[' + ('#' * 40) + '] 100%  ')
    Write-Host 'Installed. You can start Rust Mayhem again.' -ForegroundColor Green
    break
  }} elseif ($text -eq 'restart') {{
    Write-Host ''
    Write-Host 'Installed. Restart your computer to finish.' -ForegroundColor Yellow
    break
  }} elseif ($text -like 'failed *') {{
    Write-Host ''
    Write-Host ('Not installed: ' + $text.Substring(7)) -ForegroundColor Red
    break
  }}
  if ($silent -ge {silent}) {{
    Write-Host ''
    Write-Host 'The installation was interrupted. Start it again in Rust Mayhem.' -ForegroundColor Red
    break
  }}
  Start-Sleep -Milliseconds {pause}
}}
Write-Host ''
[void](Read-Host 'Press Enter to close this window')"
    )
}

/// Runs a script in a PowerShell of its own, which goes on when this program ends. Either
/// hidden and as administrator, or in a terminal that the player can see.
fn powershell(script: &str, hidden_as_admin: bool) -> Result<()> {
    debug_assert!(!script.contains('"'));
    let windows = std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into());
    let program = format!(r"{windows}\System32\WindowsPowerShell\v1.0\powershell.exe");
    let program = HSTRING::from(program);
    let arguments = HSTRING::from(format!(
        "-NoProfile -ExecutionPolicy Bypass -Command \"{script}\""
    ));
    let (verb, show) = match hidden_as_admin {
        true => (w!("runas"), SW_HIDE),
        false => (w!("open"), SW_SHOWNORMAL),
    };
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The app may be about to close, so this has to be done when the call returns.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb,
        lpFile: PCWSTR(program.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        nShow: show.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut info) } {
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => {
            bail!("Windows did not get your permission")
        }
        result => result?,
    }
    let _ = unsafe { CloseHandle(info.hProcess) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A progress file that is gone after the test. The name is as nasty as Windows allows.
    struct Temporary(PathBuf);

    impl Temporary {
        fn new(name: &str) -> Self {
            let file = format!("rust-mayhem it's a ‘{name}’ {}.txt", std::process::id());
            Self(std::env::temp_dir().join(file))
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Runs the real script without administrator rights, with something harmless to do.
    fn install_with(file: &Path, command: &str) -> Vec<Progress> {
        let script = install_script(file, command);
        assert!(!script.contains('"'));
        let mut shell = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .spawn()
            .unwrap();
        let mut seen = Vec::new();
        follow_file(file, SILENT_FOR, &mut |progress| seen.push(progress));
        shell.wait().unwrap();
        seen
    }

    #[test]
    fn reads_the_progress() {
        for (text, progress) in [
            ("working 0", Some(Progress::Working(0))),
            ("working 42\r\n", Some(Progress::Working(42))),
            ("done", Some(Progress::Done)),
            ("restart", Some(Progress::Restart)),
            (
                "failed no network",
                Some(Progress::Failed("no network".into())),
            ),
            ("", None),
            ("work", None),
            ("working", None),
            ("working 101", None),
        ] {
            assert_eq!(Progress::parse(text), progress, "{text}");
        }
    }

    #[test]
    fn reports_how_far_the_command_is() {
        let file = Temporary::new("steps");
        let steps = "foreach ($p in 10, 60) {
            Write-Progress -Activity 'x' -PercentComplete $p
            Start-Sleep -Seconds 2
        }";
        let seen = install_with(&file.0, steps);
        assert!(seen.contains(&Progress::Working(10)), "{seen:?}");
        assert!(seen.contains(&Progress::Working(60)), "{seen:?}");
        assert_eq!(seen.last(), Some(&Progress::Done));
    }

    #[test]
    fn reports_a_restart_and_a_failure() {
        let file = Temporary::new("ends");
        let restart = install_with(&file.0, "[pscustomobject]@{ RestartNeeded = $true }");
        assert_eq!(restart.last(), Some(&Progress::Restart));
        let _ = std::fs::remove_file(&file.0);
        let failed = install_with(&file.0, "throw 'no network'");
        assert_eq!(failed.last(), Some(&Progress::Failed("no network".into())));
    }

    #[test]
    fn notices_that_the_installer_is_gone() {
        let file = Temporary::new("gone");
        std::fs::write(&file.0, "working 30").unwrap();
        let mut seen = Vec::new();
        follow_file(&file.0, LOOK_EVERY * 3, &mut |progress| seen.push(progress));
        assert_eq!(seen[0], Progress::Working(30));
        assert!(matches!(seen[1..], [Progress::Failed(_)]), "{seen:?}");
    }

    #[test]
    fn the_terminal_shows_the_rest() {
        let file = Temporary::new("terminal");
        let script = terminal_script(&file.0);
        assert!(!script.contains('"'));
        std::fs::write(&file.0, "working 50").unwrap();
        let shell = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_secs(4));
        std::fs::write(&file.0, "failed no network").unwrap();
        let output = shell.wait_with_output().unwrap().stdout;
        let output = String::from_utf8_lossy(&output);
        let bar = format!("[{}{}] 50%", "#".repeat(20), "-".repeat(20));
        assert!(output.contains(&bar), "{output}");
        assert!(output.contains("Not installed: no network"), "{output}");
    }
}
