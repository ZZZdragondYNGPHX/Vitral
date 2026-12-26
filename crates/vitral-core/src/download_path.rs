// Shared by the core and the lightweight desktop settings process.
use std::path::PathBuf;

pub fn default_dir() -> Result<PathBuf, String> {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .map(|downloads| downloads.join("Vitral"))
        .ok_or_else(|| "无法定位系统下载目录".into())
}

pub fn safe_name(name: &str) -> String {
    let mut result = String::new();
    for ch in name.rsplit(['/', '\\']).next().unwrap_or("").chars() {
        if ch.is_control() || matches!(ch, ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            continue;
        }
        if result.len() + ch.len_utf8() > 230 {
            break;
        }
        result.push(ch);
    }
    let name = result.trim_matches(|ch: char| ch == '.' || ch.is_whitespace());
    if name.is_empty() {
        return "vitral-file.bin".into();
    }
    let stem = name
        .split('.')
        .next()
        .unwrap()
        .trim_end()
        .to_ascii_uppercase();
    match stem.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => format!("_{name}"),
        s if (s.starts_with("COM") || s.starts_with("LPT"))
            && s.len() == 4
            && s.as_bytes()[3].is_ascii_digit() =>
        {
            format!("_{name}")
        }
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filenames_are_portable_basenames() {
        assert_eq!(safe_name("../evil/report.pdf"), "report.pdf");
        assert_eq!(safe_name(r"C:\tmp\a:b*c?.txt"), "abc.txt");
        assert_eq!(safe_name("..."), "vitral-file.bin");
        assert_eq!(safe_name("nul.txt"), "_nul.txt");
        assert!(safe_name(&"文".repeat(300)).len() <= 230);
    }
}
