//! Saved settings: `%APPDATA%\WoWForeverLauncher\settings.ini`, lines of `key=value`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Windowed,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The primary monitor's current mode, looked up when Play is pressed.
    System,
    Size(u32, u32),
}

impl Resolution {
    /// `system`, or `WxH` with 3 to 5 digits each (as play.ps1's -WindowSize).
    pub fn parse(text: &str) -> Option<Resolution> {
        let text = text.trim();
        if text.eq_ignore_ascii_case("system") {
            return Some(Resolution::System);
        }
        let (w, h) = text.split_once(|c: char| c == 'x' || c == 'X')?;
        let digits = |part: &str| (3..=5).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit());
        if !digits(w) || !digits(h) {
            return None;
        }
        Some(Resolution::Size(w.parse().ok()?, h.parse().ok()?))
    }

    pub fn to_ini(self) -> String {
        match self {
            Resolution::System => "system".to_string(),
            Resolution::Size(w, h) => format!("{w}x{h}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub game_dir: String,
    pub server: String,
    /// Kept as entered, so that Play can refuse a port outside 1-65535 with a reason.
    pub login_port: u32,
    pub rest_port: u32,
    pub display: Display,
    pub resolution: Resolution,
    pub tray_on_close: bool,
    /// Optional overrides that are not in the window. Kept as written, so that Play can refuse a bad value.
    pub public_key: Option<String>,
    pub region_group: Option<String>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            game_dir: String::new(),
            server: String::new(),
            login_port: 1119,
            rest_port: 8081,
            display: Display::Windowed,
            resolution: Resolution::System,
            tray_on_close: false,
            public_key: None,
            region_group: None,
        }
    }
}

/// 64 hex characters to 32 bytes.
pub fn parse_key(hex: &str) -> Option<[u8; 32]> {
    let hex = hex.as_bytes();
    if hex.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, byte) in key.iter_mut().enumerate() {
        let high = (hex[i * 2] as char).to_digit(16)?;
        let low = (hex[i * 2 + 1] as char).to_digit(16)?;
        *byte = (high * 16 + low) as u8;
    }
    Some(key)
}

impl Settings {
    /// Reads `key=value` lines. Unknown keys, comments and values that do not parse are skipped.
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "game_dir" => s.game_dir = value.to_string(),
                "server" => s.server = value.to_string(),
                "login_port" => s.login_port = value.parse().unwrap_or(s.login_port),
                "rest_port" => s.rest_port = value.parse().unwrap_or(s.rest_port),
                "display" => {
                    if value.eq_ignore_ascii_case("fullscreen") {
                        s.display = Display::Fullscreen;
                    } else if value.eq_ignore_ascii_case("windowed") {
                        s.display = Display::Windowed;
                    } // any other value keeps the current one, as the other keys do
                }
                "resolution" => s.resolution = Resolution::parse(value).unwrap_or(s.resolution),
                "tray_on_close" => s.tray_on_close = value == "1",
                "public_key" => s.public_key = Some(value.to_string()),
                "region_group" => s.region_group = Some(value.to_string()),
                _ => {}
            }
        }
        s
    }

    pub fn to_ini(&self) -> String {
        let display = match self.display {
            Display::Windowed => "windowed",
            Display::Fullscreen => "fullscreen",
        };
        let mut lines = vec![
            format!("game_dir={}", self.game_dir),
            format!("server={}", self.server),
            format!("login_port={}", self.login_port),
            format!("rest_port={}", self.rest_port),
            format!("display={display}"),
            format!("resolution={}", self.resolution.to_ini()),
            format!("tray_on_close={}", if self.tray_on_close { 1 } else { 0 }),
        ];
        if let Some(key) = &self.public_key {
            lines.push(format!("public_key={key}"));
        }
        if let Some(group) = &self.region_group {
            lines.push(format!("region_group={group}"));
        }
        lines.join("\r\n") + "\r\n"
    }

    /// The saved settings, or the defaults when the file is missing or unreadable (`load_reporting` says which).
    pub fn load(path: &Path) -> Settings {
        Settings::load_reporting(path).0
    }

    /// The saved settings and, when the file exists but cannot be read, Windows' error (then the settings are the
    /// defaults, and the window must not save over the file). A missing file is no error: the defaults, silently.
    pub fn load_reporting(path: &Path) -> (Settings, Option<io::Error>) {
        match fs::read(path) {
            Ok(bytes) => {
                let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
                (Settings::parse(&String::from_utf8_lossy(text)), None)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (Settings::default(), None),
            Err(e) => (Settings::default(), Some(e)),
        }
    }

    /// Atomic: writes a temporary file next to the target, then renames it over the target.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        crate::winutil::write_replacing(path, self.to_ini().as_bytes())
    }

    /// `%APPDATA%\WoWForeverLauncher\settings.ini`
    pub fn default_path() -> PathBuf {
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
            .join("WoWForeverLauncher")
            .join("settings.ini")
    }

    /// The server key to write: `public_key`, or the stock key.
    pub fn key(&self) -> Result<[u8; 32], String> {
        let hex = self.public_key.as_deref().unwrap_or(crate::DEFAULT_PUBLIC_KEY);
        match parse_key(hex) {
            Some(key) if key != [0u8; 32] => Ok(key),
            _ => Err("settings.ini: public_key must be 64 hex characters (and not all zeros).".to_string()),
        }
    }

    /// The region group whose record gets the key: `region_group`, or 8.
    pub fn group(&self) -> Result<u32, String> {
        match self.region_group.as_deref() {
            None => Ok(crate::DEFAULT_REGION_GROUP),
            Some(text) => match text.parse::<u32>() {
                Ok(n) if (1..=12).contains(&n) => Ok(n),
                _ => Err("settings.ini: region_group must be 1-12.".to_string()),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn defaults() {
        let s = Settings::default();
        assert_eq!((s.login_port, s.rest_port), (1119, 8081));
        assert_eq!(
            (s.display, s.resolution, s.tray_on_close),
            (Display::Windowed, Resolution::System, false)
        );
        assert!(s.game_dir.is_empty() && s.server.is_empty());
        assert!(s.public_key.is_none() && s.region_group.is_none());
    }

    #[test]
    fn round_trip_keeps_every_value() {
        let s = Settings {
            game_dir: r"C:\Games\World of Warcraft\_forever_".into(),
            server: "198.51.100.10".into(),
            login_port: 2119,
            rest_port: 9081,
            display: Display::Fullscreen,
            resolution: Resolution::Size(1920, 1080),
            tray_on_close: true,
            public_key: Some("AB".repeat(32)),
            region_group: Some("3".into()),
        };
        assert_eq!(Settings::parse(&s.to_ini()), s);
    }

    #[test]
    fn optional_keys_are_written_only_when_set() {
        let text = Settings::default().to_ini();
        assert!(!text.contains("public_key") && !text.contains("region_group"));
        assert!(text.contains("login_port=1119\r\n"));
        assert!(text.contains("display=windowed\r\n"));
        assert!(text.contains("resolution=system\r\n"));
        assert!(text.contains("tray_on_close=0\r\n"));
    }

    #[test]
    fn parse_skips_what_it_does_not_know_and_keeps_defaults_for_bad_values() {
        let s = Settings::parse(
            "# comment\r\nserver = 198.51.100.10 \r\nlogin_port=abc\r\nrest_port=0\r\nresolution=big\r\n\
             display=FULLSCREEN\r\nunknown=1\r\nno equals sign\r\n",
        );
        assert_eq!(s.server, "198.51.100.10");
        assert_eq!(s.login_port, 1119); // not a number: the default stays
        assert_eq!(s.rest_port, 0); // a number: kept, Play refuses it
        assert_eq!(s.resolution, Resolution::System);
        assert_eq!(s.display, Display::Fullscreen);
    }

    #[test]
    fn an_unknown_display_value_keeps_the_current_one() {
        assert_eq!(
            Settings::parse("display=fullscreen\r\ndisplay=maximised\r\n").display,
            Display::Fullscreen
        );
        assert_eq!(Settings::parse("display=big\r\n").display, Display::Windowed); // the default stays
        assert_eq!(
            Settings::parse("display=Fullscreen\r\ndisplay=WINDOWED\r\n").display,
            Display::Windowed
        );
    }

    #[test]
    fn resolution_text() {
        assert_eq!(Resolution::parse("system"), Some(Resolution::System));
        assert_eq!(Resolution::parse(" System "), Some(Resolution::System));
        assert_eq!(Resolution::parse("1600x900"), Some(Resolution::Size(1600, 900)));
        assert_eq!(Resolution::parse("1600X900"), Some(Resolution::Size(1600, 900)));
        for bad in [
            "",
            "1600",
            "1600x",
            "x900",
            "16x9",
            "1600x900x1",
            "1600 x 900",
            "123456x900",
            "-1600x900",
        ] {
            assert_eq!(Resolution::parse(bad), None, "{bad}");
        }
        assert_eq!(Resolution::System.to_ini(), "system");
        assert_eq!(Resolution::Size(2560, 1440).to_ini(), "2560x1440");
    }

    #[test]
    fn save_replaces_the_file_and_load_reads_it_back() {
        let dir = TempDir::new();
        let path = dir.path().join("sub").join("settings.ini");
        let mut s = Settings::default();
        s.server = "198.51.100.10".into();
        s.save(&path).unwrap(); // creates the folder
        assert_eq!(Settings::load(&path), s);
        s.tray_on_close = true;
        s.save(&path).unwrap(); // replaces the file
        assert_eq!(Settings::load(&path), s);
        assert!(!path.with_extension("ini.tmp").exists());
    }

    #[test]
    fn load_of_a_missing_file_gives_the_defaults() {
        let dir = TempDir::new();
        assert_eq!(Settings::load(&dir.path().join("settings.ini")), Settings::default());
    }

    #[test]
    fn an_unreadable_file_gives_the_defaults_and_says_why_but_a_missing_one_is_no_error() {
        let dir = TempDir::new();
        let (settings, error) = Settings::load_reporting(&dir.path().join("settings.ini"));
        assert_eq!((settings, error.is_none()), (Settings::default(), true));
        let folder = dir.path().join("taken");
        std::fs::create_dir(&folder).unwrap(); // a folder at the path cannot be read as a file
        let (settings, error) = Settings::load_reporting(&folder);
        assert_eq!(settings, Settings::default());
        let error = error.expect("an error");
        assert!(error.raw_os_error().is_some(), "{error}");
    }

    #[test]
    fn load_skips_a_byte_order_mark() {
        let dir = TempDir::new();
        let path = dir.path().join("settings.ini");
        std::fs::write(&path, b"\xEF\xBB\xBFserver=198.51.100.10\r\n").unwrap();
        assert_eq!(Settings::load(&path).server, "198.51.100.10");
    }

    #[test]
    fn key_and_region_group() {
        let mut s = Settings::default();
        let key = s.key().unwrap();
        assert_eq!(key[..4], [0x02, 0x59, 0x6F, 0x0D]);
        assert_eq!(key[31], 0x69);
        assert_eq!(s.group(), Ok(8));

        s.public_key = Some("a0".repeat(32));
        assert_eq!(s.key(), Ok([0xA0; 32]));
        for bad in ["xyz".to_string(), "0".repeat(64), "A0".repeat(31), "G0".repeat(32)] {
            s.public_key = Some(bad.clone());
            assert!(s.key().is_err(), "{bad}");
        }

        s.region_group = Some("12".into());
        assert_eq!(s.group(), Ok(12));
        for bad in ["0", "13", "x", ""] {
            s.region_group = Some(bad.into());
            assert!(s.group().is_err(), "{bad}");
        }
    }
}
