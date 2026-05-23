use std::process::{Command as StdCommand, Stdio};
use tauri::Manager;
use tokio::io::AsyncBufReadExt;

#[derive(serde::Serialize, Clone, Debug)]
#[serde(tag = "type", content = "data")]
pub enum DownloadEvent {
    Starting,
    Progress {
        percent: f32,
        speed: String,
        eta: String,
    },
    Postprocessing,
    Done {
        path: String,
    },
    Error {
        message: String,
    },
    DebugLog {
        level: String,
        message: String,
    },
    RetryWait {
        attempt: u32,
        wait_secs: u64,
        remaining_secs: u64,
    },
}

/// Locate a binary by checking in order:
///   1. Env var override (YTDLP_PATH / FFMPEG_PATH) — test hook
///   2. User-saved custom path (app-settings.json via AppState)
///   3. Bundled sidecar next to executable (full version)
///   4. System PATH (no-preinstall version — e.g. brew install yt-dlp)
pub fn locate_sidecar(name: &str) -> Result<std::path::PathBuf, String> {
    // 1. Env var override
    let env_key = if name == "yt-dlp" { "YTDLP_PATH" } else { "FFMPEG_PATH" };
    if let Ok(p) = std::env::var(env_key) {
        let path = std::path::PathBuf::from(&p);
        if sidecar_candidate_is_usable(name, &path) {
            return Ok(path);
        }
    }

    // 2. User-saved custom path (written by set_dep_path command)
    let settings_key = if name == "yt-dlp" { "dep_path_ytdlp" } else { "dep_path_ffmpeg" };
    if let Some(p) = read_dep_path_from_settings(settings_key) {
        let path = std::path::PathBuf::from(&p);
        if sidecar_candidate_is_usable(name, &path) {
            return Ok(path);
        }
    }

    // 3. Bundled sidecar next to executable
    let ext = if cfg!(target_os = "windows") { ".exe" } else { "" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Dev mode: no triple suffix
            let simple = dir.join(format!("{}{}", name, ext));
            if sidecar_candidate_is_usable(name, &simple) {
                return Ok(simple);
            }
            // Production mode: with target triple
            let triple: &str = if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
                "aarch64-apple-darwin"
            } else if cfg!(all(target_arch = "x86_64", target_os = "macos")) {
                "x86_64-apple-darwin"
            } else if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
                "x86_64-pc-windows-msvc"
            } else if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
                "x86_64-unknown-linux-gnu"
            } else {
                ""
            };
            if !triple.is_empty() {
                let with_triple = dir.join(format!("{}-{}{}", name, triple, ext));
                if sidecar_candidate_is_usable(name, &with_triple) {
                    return Ok(with_triple);
                }
            }
        }
    }

    // 4. System PATH
    let bin_name = format!("{}{}", name, ext);
    if let Ok(found) = which_in_path(&bin_name) {
        return Ok(found);
    }

    Err(format!(
        "'{}' not found. Install it or set a custom path in Settings.",
        name
    ))
}

/// Read a dependency path saved by set_dep_path from the JSON settings file.
/// Uses a blocking read since this is called at command-dispatch time (not on main thread).
fn read_dep_path_from_settings(key: &str) -> Option<String> {
    let config_dir = dirs_next::config_dir()?;
    let path = config_dir.join("mixtape").join("app-settings.json");
    let contents = std::fs::read_to_string(path).ok()?;
    let json: serde_json::Value = serde_json::from_str(&contents).ok()?;
    json.get(key)?.as_str().map(|s| s.to_string())
}

/// Locate a binary name on the system PATH.
fn which_in_path(name: &str) -> Result<std::path::PathBuf, String> {
    for dir in ytdlp_search_paths() {
        let candidate = dir.join(name);
        if sidecar_candidate_is_usable(name, &candidate) {
            return Ok(candidate);
        }
    }
    Err(format!("'{}' not found in PATH", name))
}

fn sidecar_candidate_is_usable(name: &str, path: &std::path::Path) -> bool {
    if !path.exists() {
        return false;
    }
    if name == "yt-dlp" {
        return true;
    }
    if !binary_runs(name, path) {
        return false;
    }
    name != "ffmpeg" || has_sibling_ffprobe(path)
}

fn binary_runs(name: &str, path: &std::path::Path) -> bool {
    let arg = if name == "ffmpeg" { "-version" } else { "--version" };
    StdCommand::new(path)
        .arg(arg)
        .output()
        .map(|out| out.status.success())
        .unwrap_or(false)
}

fn has_sibling_ffprobe(ffmpeg_path: &std::path::Path) -> bool {
    let Some(dir) = ffmpeg_path.parent() else {
        return false;
    };
    let ffprobe_name = if cfg!(target_os = "windows") {
        "ffprobe.exe"
    } else {
        "ffprobe"
    };
    binary_runs("ffmpeg", &dir.join(ffprobe_name))
}

pub fn ffmpeg_location_arg(ffmpeg_path: &std::path::Path) -> String {
    if has_sibling_ffprobe(ffmpeg_path) {
        if let Some(dir) = ffmpeg_path.parent() {
            return dir.to_string_lossy().to_string();
        }
    }
    ffmpeg_path.to_string_lossy().to_string()
}

/// Create a Command for a yt-dlp sidecar with UTF-8 forced on Windows.
/// On Windows, yt-dlp (Python) defaults to the system code page (e.g. CP949),
/// which corrupts Korean and other non-ASCII output. PYTHONUTF8=1 fixes this.
pub fn ytdlp_command(path: &std::path::Path) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(path);
    if let Some(path_env) = augmented_path_env() {
        cmd.env("PATH", path_env);
    }
    #[cfg(target_os = "windows")]
    cmd.env("PYTHONUTF8", "1");
    cmd
}

fn ytdlp_search_paths() -> Vec<std::path::PathBuf> {
    let mut paths: Vec<std::path::PathBuf> = std::env::var_os("PATH")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();

    // GUI apps launched from Finder/Homebrew do not inherit the user's shell PATH.
    // yt-dlp may still need Homebrew-installed deno/node to solve YouTube JS challenges.
    #[cfg(target_os = "macos")]
    for path in ["/opt/homebrew/bin", "/usr/local/bin"] {
        paths.push(std::path::PathBuf::from(path));
    }

    #[cfg(target_os = "linux")]
    for path in ["/usr/local/bin", "/usr/bin", "/bin"] {
        paths.push(std::path::PathBuf::from(path));
    }

    dedupe_paths(paths)
}

fn augmented_path_env() -> Option<std::ffi::OsString> {
    let paths = ytdlp_search_paths();
    if paths.is_empty() {
        return None;
    }
    std::env::join_paths(paths).ok()
}

fn dedupe_paths(paths: Vec<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.as_os_str().is_empty() || out.iter().any(|existing| existing == &path) {
            continue;
        }
        out.push(path);
    }
    out
}

pub fn parse_yt_dlp_line(line: &str) -> Option<DownloadEvent> {
    if line.starts_with("PROGRESS ") {
        let parts: Vec<&str> = line.splitn(4, ' ').collect();
        if parts.len() >= 4 {
            let percent = parts[1].parse::<f32>().ok()?;
            return Some(DownloadEvent::Progress {
                percent,
                speed: parts[2].to_string(),
                eta: parts[3].trim().to_string(),
            });
        }
    }
    if line.contains("[ExtractAudio]") || line.contains("Destination:") {
        return Some(DownloadEvent::Postprocessing);
    }
    if line.contains("ERROR:") {
        if let Some(msg) = crate::errors::parse_ytdlp_error(line) {
            return Some(DownloadEvent::Error { message: msg });
        }
    }
    if line.contains("HTTP Error 429")
        || line.contains("HTTP Error 403")
        || line.contains("Video unavailable")
        || line.contains("This video is not available")
        || line.contains("Sign in to confirm")
        || line.contains("Private video")
        || line.contains("only available to Music Premium")
        || line.contains("Music Premium members")
        || line.contains("rate-limited")
        || line.contains("rate_limited")
        || line.contains("ffmpeg not found")
        || line.contains("ffprobe and ffmpeg not found")
        || line.contains("urlopen error")
        || line.contains("Unable to connect")
        || line.contains("is not a valid URL")
        || line.contains("Unsupported URL")
    {
        if let Some(msg) = crate::errors::parse_ytdlp_error(line) {
            return Some(DownloadEvent::Error { message: msg });
        }
    }
    None
}

pub fn parse_yt_dlp_output_path(line: &str) -> Option<String> {
    if let Some(path) = line.strip_prefix("[ExtractAudio] Destination: ") {
        return Some(path.trim().to_string());
    }
    for marker in [
        "[Metadata] Adding metadata to ",
        "[EmbedThumbnail] ffmpeg: Adding thumbnail to ",
    ] {
        if let Some(rest) = line.strip_prefix(marker) {
            return Some(rest.trim().trim_matches('"').to_string());
        }
    }
    None
}

#[tauri::command]
pub async fn download(
    app: tauri::AppHandle,
    url: String,
    save_dir: String,
    on_event: tauri::ipc::Channel<DownloadEvent>,
    debug_mode: Option<bool>,
) -> Result<(), String> {
    let debug_mode = debug_mode.unwrap_or(false);
    let ytdlp_path = locate_sidecar("yt-dlp")?;
    let ffmpeg_path = locate_sidecar("ffmpeg")?;
    let ffmpeg_location = ffmpeg_location_arg(&ffmpeg_path);

    // Detect playlists: skip blocking title-fetch and use yt-dlp's own naming.
    // For single videos we pre-fetch the title so we can clean noise words.
    let is_playlist = url.contains("list=") || url.contains("/playlist");

    // Get cookie args from AppState before entering async branches
    let cookie_args = {
        let state = app.state::<crate::state::AppState>();
        crate::cookies::cookie_browser_args(&state)
    };

    // Emit Starting immediately — covers the title-fetch gap before progress begins
    let _ = on_event.send(DownloadEvent::Starting);
    if debug_mode {
        let _ = on_event.send(DownloadEvent::DebugLog {
            level: "info".to_string(),
            message: format!(
                "download start url={} ytdlp={} ffmpeg={} save_dir={}",
                url,
                ytdlp_path.display(),
                ffmpeg_path.display(),
                save_dir
            ),
        });
    }

    let (output_template, output_path) = if is_playlist {
        let template = format!("{}/%(playlist_index)02d - %(title)s.%(ext)s", save_dir);
        let path = save_dir.clone(); // report the folder, not a single file
        (template, path)
    } else {
        // Step 1: Get raw title (no download)
        let title_output = ytdlp_command(&ytdlp_path)
            .args(["--ignore-config", "--print", "title"])
            .args(&cookie_args)
            .arg(&url)
            .output()
            .await
            .map_err(|e| format!("Failed to get title: {}", e))?;

        let raw_title = String::from_utf8_lossy(&title_output.stdout)
            .trim()
            .to_string();
        let cleaned_title = crate::title::clean_title(&raw_title);
        let safe_title = crate::title::sanitize_filename(&cleaned_title);

        let path = format!("{}/{}.mp3", save_dir, safe_title);
        let template = format!("{}/{}.%(ext)s", save_dir, safe_title);
        (template, path)
    };

    // Step 2: Spawn download process with streaming output
    let mut child = ytdlp_command(&ytdlp_path)
        .args([
            "--ignore-config",
            "-f",
            "bestaudio/best",
            "-x",
            "--audio-format",
            "mp3",
            "--audio-quality",
            "0",
            "--embed-metadata",
            "--output-na-placeholder",
            "",
            "--ffmpeg-location",
            &ffmpeg_location,
            "--progress-template",
            "download:PROGRESS %(progress._percent)f %(progress._speed_str)s %(progress._eta_str)s",
            "--newline",
            "-o",
            &output_template,
        ])
        .args(&cookie_args)
        .arg(&url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn yt-dlp: {}", e))?;

    // Store PID in AppState for cleanup on app exit
    if let Some(pid) = child.id() {
        let state = app.state::<crate::state::AppState>();
        if let Ok(mut guard) = state.active_pid.lock() {
            *guard = Some(pid);
        };
    }

    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();

    let on_event_stdout = on_event.clone();
    let on_event_stderr = on_event.clone();
    let observed_output_path: std::sync::Arc<std::sync::Mutex<Option<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let observed_output_path_writer = observed_output_path.clone();

    // Stream stdout (progress lines)
    tauri::async_runtime::spawn(async move {
        let mut reader = tokio::io::BufReader::new(stdout).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if let Some(path) = parse_yt_dlp_output_path(&line) {
                if let Ok(mut guard) = observed_output_path_writer.lock() {
                    *guard = Some(path);
                }
            }
            if debug_mode {
                let _ = on_event_stdout.send(DownloadEvent::DebugLog {
                    level: "stdout".to_string(),
                    message: line.clone(),
                });
            }
            if let Some(evt) = parse_yt_dlp_line(&line) {
                let _ = on_event_stdout.send(evt);
            }
        }
    });

    // Stream stderr (error lines)
    tauri::async_runtime::spawn(async move {
        let mut reader = tokio::io::BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            if debug_mode {
                let _ = on_event_stderr.send(DownloadEvent::DebugLog {
                    level: "stderr".to_string(),
                    message: line.clone(),
                });
            }
            if let Some(evt) = parse_yt_dlp_line(&line) {
                let _ = on_event_stderr.send(evt);
            }
        }
    });

    // Wait for process and emit Done/Error
    tauri::async_runtime::spawn(async move {
        match child.wait().await {
            Ok(status) => {
                if status.success() {
                    let observed_path = observed_output_path
                        .lock()
                        .ok()
                        .and_then(|guard| guard.clone())
                        .unwrap_or(output_path);
                    let final_path = crate::title::clean_final_download_path(&observed_path);
                    if final_path != observed_path {
                        let _ = std::fs::rename(&observed_path, &final_path);
                    }
                    let _ = on_event.send(DownloadEvent::Done { path: final_path });
                } else {
                    let _ = on_event.send(DownloadEvent::Error {
                        message: format!(
                            "yt-dlp exited with code {}",
                            status.code().unwrap_or(-1)
                        ),
                    });
                }
            }
            Err(e) => {
                let _ = on_event.send(DownloadEvent::Error {
                    message: format!("Failed to wait for yt-dlp: {}", e),
                });
            }
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_progress_line() {
        let evt = parse_yt_dlp_line("PROGRESS 42.5 1.2MiB/s 00:30");
        assert!(evt.is_some(), "expected Some for valid PROGRESS line");
        match evt.unwrap() {
            DownloadEvent::Progress { percent, speed, eta } => {
                assert!((percent - 42.5).abs() < 0.01, "percent should be ~42.5, got {}", percent);
                assert_eq!(speed, "1.2MiB/s");
                assert_eq!(eta, "00:30");
            }
            other => panic!("expected Progress, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_error_keyword_video_unavailable() {
        let evt = parse_yt_dlp_line("ERROR: Video unavailable");
        assert!(evt.is_some(), "expected Some for ERROR line");
        match evt.unwrap() {
            DownloadEvent::Error { message } => {
                assert!(
                    message.contains("unavailable") || message.contains("removed"),
                    "message should mention unavailable, got: {}", message
                );
            }
            other => panic!("expected Error, got {:?}", other),
        }
    }

    // -- locate_sidecar tests (per D-03, D-06, D-07) --

    fn write_fake_binary(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 0").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        }
        #[cfg(windows)]
        {
            let path = dir.join(format!("{}.bat", name));
            std::fs::write(&path, "@exit /b 0").unwrap();
            path
        }
    }

    #[test]
    fn test_locate_sidecar_via_env_override() {
        let dir = tempfile::tempdir().unwrap();
        let fake_path = write_fake_binary(dir.path(), "yt-dlp-fake");

        std::env::set_var("YTDLP_PATH", fake_path.to_str().unwrap());
        let result = locate_sidecar("yt-dlp");
        std::env::remove_var("YTDLP_PATH");

        assert!(result.is_ok(), "locate_sidecar should succeed with YTDLP_PATH set");
        assert_eq!(result.unwrap(), fake_path);
    }

    #[test]
    fn test_locate_sidecar_missing_returns_err_in_ci() {
        std::env::remove_var("YTDLP_PATH");
        if std::env::var("CI").is_ok() {
            let result = locate_sidecar("yt-dlp-nonexistent-test-binary-xyz");
            assert!(result.is_err(), "locate_sidecar should fail for nonexistent binary in CI");
        }
    }
}
