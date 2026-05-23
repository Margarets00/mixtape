use regex::Regex;

static NOISE_PATTERNS: &[&str] = &[
    r"(?i)\[official\s*(music\s*)?video\]",
    r"(?i)\[official\s*mv\]",
    r"(?i)\(official\s*(music\s*)?video\)",
    r"(?i)\(official\s*mv\)",
    r"(?i)\[lyrics?\]",
    r"(?i)\(lyrics?\)",
    r"(?i)\[audio\]",
    r"(?i)\(audio\)",
    r"(?i)\[hd\]",
    r"(?i)\[4k\]",
    r"(?i)\[mv\]",
    r"(?i)\(mv\)",
    r"(?i)\[visualizer\]",
    r"(?i)\(visualizer\)",
];

pub fn clean_title(raw: &str) -> String {
    let mut s = raw.to_string();
    for pattern in NOISE_PATTERNS {
        let re = Regex::new(pattern).unwrap();
        s = re.replace_all(&s, "").to_string();
    }
    // Normalize whitespace: collapse multiple spaces to one, trim
    let re_spaces = Regex::new(r"\s{2,}").unwrap();
    re_spaces.replace_all(s.trim(), " ").to_string()
}

pub fn sanitize_filename(name: &str) -> String {
    let re = Regex::new(r#"[<>:"/\\|?*]"#).unwrap();
    re.replace_all(name, "").to_string()
}

pub fn clean_empty_template_parts(name: &str) -> String {
    let source = std::path::Path::new(name);
    let ext = source.extension().and_then(|value| value.to_str());
    let stem = source.file_stem().and_then(|value| value.to_str()).unwrap_or(name);
    let mut s = stem.to_string();
    for (pattern, replacement) in [
        (r"(?i)\s*[-_]\s*NA\s*$", ""),
        (r"(?i)^\s*NA\s*[-_]\s*", ""),
        (r"(?i)\s*[-_]\s*NA\s*[-_]\s*", " - "),
        (r"\s*[-_]\s*$", ""),
        (r"^\s*[-_]\s*", ""),
        (r"\s{2,}", " "),
    ] {
        let re = Regex::new(pattern).unwrap();
        s = re.replace_all(&s, replacement).to_string();
    }
    let cleaned_stem = s.trim()
        .trim_matches('-')
        .trim_matches('_')
        .trim()
        .to_string();
    match ext {
        Some(ext) if !cleaned_stem.is_empty() => format!("{}.{}", cleaned_stem, ext),
        _ => cleaned_stem,
    }
}

pub fn clean_final_download_path(path: &str) -> String {
    let source = std::path::Path::new(path);
    let Some(file_name) = source.file_name().and_then(|name| name.to_str()) else {
        return path.to_string();
    };
    let cleaned = clean_empty_template_parts(file_name);
    if cleaned.is_empty() || cleaned == file_name {
        return path.to_string();
    }
    match source.parent() {
        Some(parent) => parent.join(cleaned).to_string_lossy().to_string(),
        None => cleaned,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_official_video() {
        assert_eq!(
            clean_title("Rick Astley - Never Gonna Give You Up [Official Video]"),
            "Rick Astley - Never Gonna Give You Up"
        );
    }

    #[test]
    fn test_clean_official_mv() {
        assert_eq!(
            clean_title("Some Song (Official MV)"),
            "Some Song"
        );
    }

    #[test]
    fn test_clean_lyrics() {
        assert_eq!(
            clean_title("Some Song (Lyrics)"),
            "Some Song"
        );
    }

    #[test]
    fn test_clean_audio() {
        assert_eq!(
            clean_title("Some Song [Audio]"),
            "Some Song"
        );
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(
            sanitize_filename("Song: Artist / Album"),
            "Song Artist  Album"
        );
    }

    #[test]
    fn test_clean_empty_template_parts() {
        assert_eq!(
            clean_empty_template_parts("DAUL - In Touch - NA.mp3"),
            "DAUL - In Touch.mp3"
        );
        assert_eq!(
            clean_empty_template_parts("DAUL - In Touch - .mp3"),
            "DAUL - In Touch.mp3"
        );
    }
}
