use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use tauri::Manager;
use tokio::io::AsyncBufReadExt;

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub struct SearchResult {
    pub id: String,
    pub title: String,
    pub thumbnail_url: String,
    pub duration: String,
    pub channel: String,
}

#[derive(serde::Serialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub used_fallback: bool,
}

#[derive(serde::Serialize, Clone)]
#[serde(tag = "type", content = "data")]
pub enum SearchEvent {
    Result {
        id: String,
        title: String,
        thumbnail_url: String,
        duration: String,
        channel: String,
    },
    Done {
        total: usize,
        used_fallback: bool,
    },
    Error {
        message: String,
    },
    DebugLog {
        level: String,
        message: String,
    },
}

/// Parse ISO 8601 duration string (e.g. PT4M13S) into display format (e.g. "4:13")
fn parse_iso_duration(iso: &str) -> String {
    let re = Regex::new(r"PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?").unwrap();
    if let Some(caps) = re.captures(iso) {
        let hours: u32 = caps.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let minutes: u32 = caps.get(2).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
        let seconds: u32 = caps.get(3).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);

        if hours > 0 {
            format!("{}:{:02}:{:02}", hours, minutes, seconds)
        } else {
            format!("{}:{:02}", minutes, seconds)
        }
    } else {
        "?".to_string()
    }
}

/// Search YouTube using the Data API v3.
/// Makes two requests: search (snippet) + videos (contentDetails for duration).
#[tauri::command]
pub async fn search_youtube_api(
    query: String,
    api_key: String,
) -> Result<Vec<SearchResult>, String> {
    let client = reqwest::Client::new();

    // Step 1: Search for videos
    let search_resp = client
        .get("https://www.googleapis.com/youtube/v3/search")
        .query(&[
            ("part", "snippet"),
            ("q", &query),
            ("type", "video"),
            ("maxResults", "10"),
            ("key", &api_key),
        ])
        .send()
        .await
        .map_err(|e| format!("YouTube API search request failed: {}", e))?;

    let search_json: serde_json::Value = search_resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse YouTube API search response: {}", e))?;

    // Check for API error
    if let Some(error) = search_json.get("error") {
        let msg = error
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown API error");
        return Err(format!("YouTube API error: {}", msg));
    }

    let items = search_json
        .get("items")
        .and_then(|i| i.as_array())
        .ok_or("No items in YouTube API search response")?;

    // Collect video IDs and snippet data
    let mut id_to_snippet: HashMap<String, (String, String, String)> = HashMap::new();
    let mut video_ids: Vec<String> = Vec::new();

    for item in items {
        let video_id = item
            .pointer("/id/videoId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        if video_id.is_empty() {
            continue;
        }

        let title = item
            .pointer("/snippet/title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let channel = item
            .pointer("/snippet/channelTitle")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let thumbnail = item
            .pointer("/snippet/thumbnails/medium/url")
            .or_else(|| item.pointer("/snippet/thumbnails/default/url"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        id_to_snippet.insert(video_id.clone(), (title, channel, thumbnail));
        video_ids.push(video_id);
    }

    if video_ids.is_empty() {
        return Ok(vec![]);
    }

    // Step 2: Get content details (duration) for all video IDs
    let ids_param = video_ids.join(",");
    let details_resp = client
        .get("https://www.googleapis.com/youtube/v3/videos")
        .query(&[
            ("part", "contentDetails"),
            ("id", &ids_param),
            ("key", &api_key),
        ])
        .send()
        .await
        .map_err(|e| format!("YouTube API details request failed: {}", e))?;

    let details_json: serde_json::Value = details_resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse YouTube API details response: {}", e))?;

    let detail_items = details_json
        .get("items")
        .and_then(|i| i.as_array())
        .cloned()
        .unwrap_or_default();

    // Build a map of video ID → duration string
    let mut id_to_duration: HashMap<String, String> = HashMap::new();
    for item in &detail_items {
        let video_id = item
            .pointer("/id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let iso_duration = item
            .pointer("/contentDetails/duration")
            .and_then(|v| v.as_str())
            .unwrap_or("PT0S")
            .to_string();

        id_to_duration.insert(video_id, parse_iso_duration(&iso_duration));
    }

    // Merge results in original order
    let results = video_ids
        .into_iter()
        .filter_map(|id| {
            let (title, channel, thumbnail) = id_to_snippet.remove(&id)?;
            let duration = id_to_duration.get(&id).cloned().unwrap_or_else(|| "?".to_string());
            Some(SearchResult {
                id,
                title,
                thumbnail_url: thumbnail,
                duration,
                channel,
            })
        })
        .collect();

    Ok(results)
}

async fn search_youtube_web(query: &str) -> Result<Vec<SearchResult>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36")
        .build()
        .map_err(|e| format!("build YouTube web client: {}", e))?;

    let html = client
        .get("https://www.youtube.com/results")
        .query(&[("search_query", query)])
        .send()
        .await
        .map_err(|e| format!("YouTube web search request failed: {}", e))?
        .text()
        .await
        .map_err(|e| format!("YouTube web search response failed: {}", e))?;

    parse_youtube_web_results(&html)
}

fn parse_youtube_web_results(html: &str) -> Result<Vec<SearchResult>, String> {
    let json_text = extract_yt_initial_data(html)
        .ok_or_else(|| "YouTube web search did not include ytInitialData".to_string())?;
    let json: serde_json::Value = serde_json::from_str(&json_text)
        .map_err(|e| format!("parse ytInitialData: {}", e))?;
    let mut results = Vec::new();
    let mut seen = HashSet::new();
    collect_video_renderers(&json, &mut results, &mut seen);
    results.truncate(10);
    Ok(results)
}

fn extract_yt_initial_data(html: &str) -> Option<String> {
    let marker = "ytInitialData";
    let marker_pos = html.find(marker)?;
    let after_marker = &html[marker_pos..];
    let start_rel = after_marker.find('{')?;
    let json_start = marker_pos + start_rel;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;

    for (offset, ch) in html[json_start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(html[json_start..json_start + offset + ch.len_utf8()].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn collect_video_renderers(
    value: &serde_json::Value,
    results: &mut Vec<SearchResult>,
    seen: &mut HashSet<String>,
) {
    if results.len() >= 10 {
        return;
    }

    match value {
        serde_json::Value::Object(map) => {
            if let Some(renderer) = map.get("videoRenderer") {
                if let Some(result) = parse_video_renderer(renderer) {
                    if seen.insert(result.id.clone()) {
                        results.push(result);
                    }
                }
            }
            for child in map.values() {
                collect_video_renderers(child, results, seen);
                if results.len() >= 10 {
                    break;
                }
            }
        }
        serde_json::Value::Array(items) => {
            for child in items {
                collect_video_renderers(child, results, seen);
                if results.len() >= 10 {
                    break;
                }
            }
        }
        _ => {}
    }
}

fn parse_video_renderer(renderer: &serde_json::Value) -> Option<SearchResult> {
    let id = renderer.get("videoId")?.as_str()?.to_string();
    let title = text_value(renderer.get("title")?)?;
    let channel = renderer
        .get("ownerText")
        .and_then(text_value)
        .or_else(|| renderer.get("longBylineText").and_then(text_value))
        .unwrap_or_default();
    let duration = renderer
        .get("lengthText")
        .and_then(text_value)
        .unwrap_or_else(|| "?".to_string());
    let thumbnail_url = renderer
        .pointer("/thumbnail/thumbnails")
        .and_then(|v| v.as_array())
        .and_then(|items| items.last())
        .and_then(|item| item.get("url"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("https://img.youtube.com/vi/{}/mqdefault.jpg", id));

    Some(SearchResult {
        id,
        title,
        thumbnail_url,
        duration,
        channel,
    })
}

fn text_value(value: &serde_json::Value) -> Option<String> {
    if let Some(simple) = value.get("simpleText").and_then(|v| v.as_str()) {
        return Some(simple.to_string());
    }
    let runs = value.get("runs")?.as_array()?;
    let text = runs
        .iter()
        .filter_map(|run| run.get("text").and_then(|v| v.as_str()))
        .collect::<Vec<_>>()
        .join("");
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

/// Search YouTube using yt-dlp's built-in search (ytsearch5:).
/// Collects all stdout at once — do NOT stream line-by-line.
#[tauri::command]
pub async fn search_ytdlp(query: String) -> Result<Vec<SearchResult>, String> {
    let ytdlp_path = crate::download::locate_sidecar("yt-dlp")?;

    let search_arg = format!("ytsearch5:{}", query);

    let output = crate::download::ytdlp_command(&ytdlp_path)
        .args([
            "--ignore-config",
            "--print",
            "%(id)s\t%(title)s\t%(thumbnail)s\t%(duration_string)s\t%(channel)s",
            "--flat-playlist",
            "--no-warnings",
            &search_arg,
        ])
        .output()
        .await
        .map_err(|e| format!("Failed to spawn yt-dlp for search: {}", e))?;

    let stdout = String::from_utf8_lossy(&output.stdout);

    let results = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| {
            let parts: Vec<&str> = line.splitn(5, '\t').collect();
            if parts.len() < 5 {
                return None;
            }
            let id = parts[0].to_string();
            let thumbnail_url = format!("https://img.youtube.com/vi/{}/mqdefault.jpg", id);
            Some(SearchResult {
                id,
                title: parts[1].to_string(),
                thumbnail_url,
                duration: parts[3].to_string(),
                channel: parts[4].to_string(),
            })
        })
        .collect();

    Ok(results)
}

/// Unified search entry point.
/// - If query is a URL: use yt-dlp to fetch single-video metadata, emit via channel.
/// - If query is a keyword: try YouTube API first (if api_key provided), fall back to yt-dlp streaming.
#[tauri::command]
pub async fn search(
    app: tauri::AppHandle,
    query: String,
    api_key: Option<String>,
    on_result: tauri::ipc::Channel<SearchEvent>,
) -> Result<(), String> {
    // Normalize bare youtube.com / youtu.be URLs (without https:// prefix)
    let normalized_query = if (query.starts_with("youtube.com") || query.starts_with("youtu.be"))
        && !query.starts_with("http")
    {
        format!("https://{}", query)
    } else {
        query.clone()
    };

    let is_url = normalized_query.starts_with("http://")
        || normalized_query.starts_with("https://")
        || normalized_query.starts_with("youtu.be");

    let _ = on_result.send(SearchEvent::DebugLog {
        level: "info".to_string(),
        message: format!(
            "search start kind={} api_key={} query={}",
            if is_url { "url" } else { "keyword" },
            api_key.as_ref().is_some_and(|k| !k.trim().is_empty()),
            normalized_query
        ),
    });

    if is_url {
        // Single-video metadata via yt-dlp
        let ytdlp_path = crate::download::locate_sidecar("yt-dlp")?;
        let _ = on_result.send(SearchEvent::DebugLog {
            level: "info".to_string(),
            message: format!("url lookup using yt-dlp={}", ytdlp_path.display()),
        });

        let cookie_args = {
            let state = app.state::<crate::state::AppState>();
            crate::cookies::cookie_file_args(&state)
        };

        let output = crate::download::ytdlp_command(&ytdlp_path)
            .args([
                "--ignore-config",
                "--print",
                "%(id)s\t%(title)s\t%(thumbnail)s\t%(duration_string)s\t%(channel)s",
                "--no-warnings",
                "--no-playlist",
                &normalized_query,
            ])
            .args(&cookie_args)
            .output()
            .await
            .map_err(|e| format!("Failed to spawn yt-dlp for URL lookup: {}", e))?;

        let stderr = String::from_utf8_lossy(&output.stderr);
        for line in stderr.lines().filter(|l| !l.trim().is_empty()).take(8) {
            let _ = on_result.send(SearchEvent::DebugLog {
                level: "stderr".to_string(),
                message: line.trim().to_string(),
            });
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.trim();

        if line.is_empty() {
            // Surface the real yt-dlp error from stderr instead of failing silently
            let err_line = stderr
                .lines()
                .find(|l| l.contains("ERROR:"))
                .unwrap_or_else(|| stderr.lines().next().unwrap_or(""));
            if !err_line.is_empty() {
                let _ = on_result.send(SearchEvent::Error {
                    message: format!("yt-dlp: {}", err_line.trim()),
                });
            } else {
                let _ = on_result.send(SearchEvent::Done { total: 0, used_fallback: true });
            }
            return Ok(());
        }

        let parts: Vec<&str> = line.splitn(5, '\t').collect();
        if parts.len() < 5 {
            let _ = on_result.send(SearchEvent::Error {
                message: format!("Unexpected yt-dlp output format for URL: {}", line),
            });
            return Ok(());
        }

        let vid_id = parts[0].to_string();
        let thumbnail_url = format!("https://img.youtube.com/vi/{}/mqdefault.jpg", vid_id);
        let _ = on_result.send(SearchEvent::Result {
            id: vid_id,
            title: parts[1].to_string(),
            thumbnail_url,
            duration: parts[3].to_string(),
            channel: parts[4].to_string(),
        });
        let _ = on_result.send(SearchEvent::Done { total: 1, used_fallback: true });
        return Ok(());
    }

    // Keyword search
    let key = api_key.filter(|k| !k.trim().is_empty());

    if let Some(key) = key {
        // Try YouTube API first
        let _ = on_result.send(SearchEvent::DebugLog {
            level: "info".to_string(),
            message: "keyword search trying YouTube Data API".to_string(),
        });
        match search_youtube_api(query.clone(), key).await {
            Ok(results) => {
                let total = results.len();
                let _ = on_result.send(SearchEvent::DebugLog {
                    level: "info".to_string(),
                    message: format!("YouTube Data API returned {} results", total),
                });
                for r in results {
                    let _ = on_result.send(SearchEvent::Result {
                        id: r.id,
                        title: r.title,
                        thumbnail_url: r.thumbnail_url,
                        duration: r.duration,
                        channel: r.channel,
                    });
                }
                let _ = on_result.send(SearchEvent::Done { total, used_fallback: false });
                return Ok(());
            }
            Err(e) => {
                let _ = on_result.send(SearchEvent::DebugLog {
                    level: "warn".to_string(),
                    message: format!("YouTube Data API failed; falling back to web search: {}", e),
                });
                eprintln!("YouTube API search failed (falling back to web search): {}", e);
            }
        }
    }

    let _ = on_result.send(SearchEvent::DebugLog {
        level: "info".to_string(),
        message: "keyword search trying YouTube web fallback".to_string(),
    });
    match search_youtube_web(&query).await {
        Ok(results) if !results.is_empty() => {
            let total = results.len();
            let _ = on_result.send(SearchEvent::DebugLog {
                level: "info".to_string(),
                message: format!("YouTube web fallback returned {} results", total),
            });
            for r in results {
                let _ = on_result.send(SearchEvent::Result {
                    id: r.id,
                    title: r.title,
                    thumbnail_url: r.thumbnail_url,
                    duration: r.duration,
                    channel: r.channel,
                });
            }
            let _ = on_result.send(SearchEvent::Done { total, used_fallback: true });
            return Ok(());
        }
        Ok(_) => {
            let _ = on_result.send(SearchEvent::DebugLog {
                level: "warn".to_string(),
                message: "YouTube web fallback returned no results; trying yt-dlp".to_string(),
            });
        }
        Err(e) => {
            let _ = on_result.send(SearchEvent::DebugLog {
                level: "warn".to_string(),
                message: format!("YouTube web fallback failed; trying yt-dlp: {}", e),
            });
        }
    }

    // Last-resort fallback: stream yt-dlp results line-by-line
    let _ = on_result.send(SearchEvent::DebugLog {
        level: "info".to_string(),
        message: "locating yt-dlp for keyword search".to_string(),
    });
    let ytdlp_path = match crate::download::locate_sidecar("yt-dlp") {
        Ok(path) => path,
        Err(e) => {
            let _ = on_result.send(SearchEvent::Error { message: e.clone() });
            return Err(e);
        }
    };
    let search_arg = format!("ytsearch5:{}", query);
    let _ = on_result.send(SearchEvent::DebugLog {
        level: "info".to_string(),
        message: format!("keyword search using yt-dlp={} arg={}", ytdlp_path.display(), search_arg),
    });

    let mut child = crate::download::ytdlp_command(&ytdlp_path)
        .args([
            "--ignore-config",
            "--print",
            "%(id)s\t%(title)s\t%(thumbnail)s\t%(duration_string)s\t%(channel)s",
            "--flat-playlist",
            "--no-warnings",
            &search_arg,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            let msg = format!("Failed to spawn yt-dlp for search: {}", e);
            let _ = on_result.send(SearchEvent::Error { message: msg.clone() });
            msg
        })?;

    let stdout = child.stdout.take().unwrap();
    let stderr_handle = child.stderr.take().unwrap();
    let mut reader = tokio::io::BufReader::new(stdout).lines();
    let mut count = 0usize;

    let read_result = tokio::time::timeout(std::time::Duration::from_secs(45), async {
        while let Ok(Some(line)) = reader.next_line().await {
            let parts: Vec<&str> = line.splitn(5, '\t').collect();
            if parts.len() >= 2 {
                let id = parts[0].to_string();
                let thumbnail_url = if parts.get(2).map_or(true, |t| t.is_empty() || *t == "NA") {
                    format!("https://img.youtube.com/vi/{}/mqdefault.jpg", id)
                } else {
                    parts[2].to_string()
                };
                let duration = parts.get(3).unwrap_or(&"?").to_string();
                let channel = parts.get(4).unwrap_or(&"").to_string();

                let _ = on_result.send(SearchEvent::Result {
                    id,
                    title: parts[1].to_string(),
                    thumbnail_url,
                    duration,
                    channel,
                });
                count += 1;
            }
        }
    }).await;

    if read_result.is_err() {
        let _ = child.kill().await;
        let _ = on_result.send(SearchEvent::Error {
            message: "Search timed out after 45 seconds while waiting for yt-dlp.".to_string(),
        });
        return Ok(());
    }
    drop(reader);

    // Read stderr before waiting so we can surface yt-dlp error messages
    use tokio::io::AsyncReadExt;
    let mut stderr_buf = String::new();
    let _ = tokio::io::BufReader::new(stderr_handle).read_to_string(&mut stderr_buf).await;
    for line in stderr_buf.lines().filter(|l| !l.trim().is_empty()).take(12) {
        let _ = on_result.send(SearchEvent::DebugLog {
            level: "stderr".to_string(),
            message: line.trim().to_string(),
        });
    }

    let status = child.wait().await.map_err(|e| format!("yt-dlp wait: {}", e))?;
    if !status.success() && count == 0 {
        let err_line = stderr_buf
            .lines()
            .find(|l| l.contains("ERROR:"))
            .unwrap_or_else(|| stderr_buf.lines().next().unwrap_or(""));
        let message = if err_line.is_empty() {
            "yt-dlp search returned no results (unknown error)".to_string()
        } else {
            format!("yt-dlp: {}", err_line.trim())
        };
        let _ = on_result.send(SearchEvent::Error { message });
    } else {
        let _ = on_result.send(SearchEvent::Done { total: count, used_fallback: true });
    }

    Ok(())
}

/// Returns true only for playlist URLs (e.g. youtube.com/playlist?list=PLxxx).
/// Does NOT match watch?v=X&list=Y — those are single-video URLs with playlist context.
pub fn is_playlist_url(url: &str) -> bool {
    url.contains("/playlist?list=") || (url.contains("/playlist?") && url.contains("list="))
}

#[derive(serde::Serialize, Clone)]
#[serde(tag = "type", content = "data")]
pub enum PlaylistTrackEvent {
    Track {
        id: String,
        title: String,
        thumbnail_url: String,
        duration: String,
        channel: String,
    },
    Done {
        total: usize,
    },
    Error {
        message: String,
    },
    DebugLog {
        level: String,
        message: String,
    },
}

/// Streams playlist track metadata via yt-dlp --flat-playlist --print.
/// Sends a PlaylistTrackEvent::Track for each track found, then Done with total count.
#[tauri::command]
pub async fn search_playlist(
    url: String,
    on_track: tauri::ipc::Channel<PlaylistTrackEvent>,
) -> Result<(), String> {
    let ytdlp_path = crate::download::locate_sidecar("yt-dlp")?;
    let _ = on_track.send(PlaylistTrackEvent::DebugLog {
        level: "info".to_string(),
        message: format!("playlist search using yt-dlp={} url={}", ytdlp_path.display(), url),
    });

    let mut child = crate::download::ytdlp_command(&ytdlp_path)
        .args([
            "--ignore-config",
            "--flat-playlist",
            "--print",
            "%(id)s\t%(title)s\t%(thumbnail)s\t%(duration_string)s\t%(channel)s",
            "--no-warnings",
        ])
        .arg(&url)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Failed to spawn yt-dlp: {}", e))?;

    let stdout = child.stdout.take().unwrap();
    let mut reader = tokio::io::BufReader::new(stdout).lines();
    let mut count = 0usize;

    while let Ok(Some(line)) = reader.next_line().await {
        let parts: Vec<&str> = line.splitn(5, '\t').collect();
        if parts.len() >= 2 {
            let id = parts[0].to_string();
            let title = parts.get(1).unwrap_or(&"").to_string();
            let thumbnail_url = if parts.get(2).map_or(true, |t| t.is_empty() || *t == "NA") {
                format!("https://img.youtube.com/vi/{}/mqdefault.jpg", id)
            } else {
                parts[2].to_string()
            };
            let duration = parts.get(3).unwrap_or(&"?").to_string();
            let channel = parts.get(4).unwrap_or(&"").to_string();

            let _ = on_track.send(PlaylistTrackEvent::Track {
                id,
                title,
                thumbnail_url,
                duration,
                channel,
            });
            count += 1;
        }
    }

    let status = child.wait().await.map_err(|e| format!("yt-dlp wait: {}", e))?;
    if !status.success() && count == 0 {
        let _ = on_track.send(PlaylistTrackEvent::Error {
            message: "Failed to fetch playlist tracks".to_string(),
        });
    } else {
        let _ = on_track.send(PlaylistTrackEvent::DebugLog {
            level: "info".to_string(),
            message: format!("playlist search done total={}", count),
        });
        let _ = on_track.send(PlaylistTrackEvent::Done { total: count });
    }
    Ok(())
}
