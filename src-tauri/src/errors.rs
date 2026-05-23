pub fn parse_ytdlp_error(line: &str) -> Option<String> {
    // Check patterns in priority order (429 before 403 to handle bot detection)
    if line.contains("HTTP Error 429") {
        return Some("YouTube is rate limiting requests. Wait a few minutes and try again.".into());
    }
    if line.contains("HTTP Error 403") {
        return Some(
            "This video is not available in your region or YouTube is blocking the request.".into(),
        );
    }
    if line.contains("rate-limited") || line.contains("rate_limited") {
        return Some("YouTube rate limit reached. Wait up to an hour before retrying.".into());
    }
    if line.contains("Video unavailable") || line.contains("This video is not available") {
        return Some("This video is unavailable or has been removed.".into());
    }
    if line.contains("Sign in to confirm") || line.contains("Private video") {
        return Some("This video is private and cannot be downloaded.".into());
    }
    if line.contains("only available to Music Premium") || line.contains("Music Premium members") {
        return Some("This track is YouTube Music Premium exclusive. Enable cookie authentication in Settings and make sure you're logged in with a Premium account.".into());
    }
    if line.contains("ffmpeg not found") || line.contains("ffprobe and ffmpeg not found") {
        return Some("ffmpeg binary is missing. Reinstall the app.".into());
    }
    if line.contains("urlopen error") || line.contains("Unable to connect") {
        return Some("Network error. Check your internet connection.".into());
    }
    if line.contains("is not a valid URL") || line.contains("Unsupported URL") {
        return Some("This URL is not a recognized YouTube link.".into());
    }
    if line.contains("ERROR:") {
        return Some(format!("Download error: {}", line.trim()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_429_rate_limit() {
        let result = parse_ytdlp_error("ERROR: HTTP Error 429: Too Many Requests");
        assert!(result.is_some(), "should parse 429 error");
        let msg = result.unwrap();
        assert!(
            msg.contains("rate limit") || msg.contains("Rate limit"),
            "message should mention rate limit, got: {}", msg
        );
    }

    #[test]
    fn test_video_unavailable() {
        let result = parse_ytdlp_error("ERROR: Video unavailable");
        assert!(result.is_some(), "should parse Video unavailable");
        let msg = result.unwrap();
        assert!(
            msg.contains("unavailable") || msg.contains("removed"),
            "message should mention unavailable, got: {}", msg
        );
    }
}
