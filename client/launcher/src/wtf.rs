//! Writes `WTF\ForeverLauncher.wtf`: the game's settings file with the portal and the display mode set.
//! The game is started with `-config ForeverLauncher.wtf`; `Config.wtf` itself is never changed.

use std::fs;
use std::io;
use std::path::Path;

/// Whether full screen writes `GxFullscreenResolution`. Plan Task 16 checks that the real client honours the
/// setting; if it does not, this becomes `false`: full screen then uses the desktop resolution, and the window
/// greys out the Resolution list while Full screen is chosen.
pub const FULLSCREEN_RESOLUTION: bool = true;

/// The display mode to write: Windowed or Full screen, and the size (already looked up when it was "System").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub fullscreen: bool,
    pub size: (u32, u32),
}

/// Replaces every `SET <name> ...` line (the game does not care about the case of a name) or appends one.
pub fn set_cvar(lines: &mut Vec<String>, name: &str, value: &str) {
    let new = format!("SET {name} \"{value}\"");
    let prefix = format!("SET {name} ");
    let mut seen = false;
    for line in lines.iter_mut() {
        let same = line.len() >= prefix.len()
            && line.is_char_boundary(prefix.len())
            && line[..prefix.len()].eq_ignore_ascii_case(&prefix);
        if same {
            *line = new.clone();
            seen = true;
        }
    }
    if !seen {
        lines.push(new);
    }
}

/// Sets the portal and the display mode.
pub fn apply(lines: &mut Vec<String>, portal: &str, mode: DisplayMode, fullscreen_resolution: bool) {
    let size = format!("{}x{}", mode.size.0, mode.size.1);
    set_cvar(lines, "portal", portal);
    if mode.fullscreen {
        set_cvar(lines, "gxMaximize", "1");
        if fullscreen_resolution {
            set_cvar(lines, "GxFullscreenResolution", &size);
        }
    } else {
        set_cvar(lines, "gxMaximize", "0");
        set_cvar(lines, "GxWindowedResolution", &size);
    }
}

/// A settings file's lines (UTF-8; a byte order mark is dropped).
pub fn read_lines(path: &Path) -> io::Result<Vec<String>> {
    let bytes = fs::read(path)?;
    let text = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    Ok(String::from_utf8_lossy(text).lines().map(str::to_string).collect())
}

/// Writes `WTF\ForeverLauncher.wtf` from itself, or from `Config.wtf` when it does not exist yet: UTF-8 without
/// byte order mark, CRLF lines, every other line kept.
pub fn write_launcher_wtf(game_dir: &Path, portal: &str, mode: DisplayMode) -> io::Result<()> {
    let dir = game_dir.join("WTF");
    let target = dir.join("ForeverLauncher.wtf");
    let config = dir.join("Config.wtf");
    let mut lines = if target.is_file() {
        read_lines(&target)?
    } else if config.is_file() {
        read_lines(&config)?
    } else {
        Vec::new()
    };
    apply(&mut lines, portal, mode, FULLSCREEN_RESOLUTION);
    fs::create_dir_all(&dir)?;
    crate::winutil::write_replacing(&target, (lines.join("\r\n") + "\r\n").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use std::fs;

    const WINDOWED: DisplayMode = DisplayMode {
        fullscreen: false,
        size: (1600, 900),
    };
    const FULLSCREEN: DisplayMode = DisplayMode {
        fullscreen: true,
        size: (1920, 1080),
    };

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn set_cvar_replaces_a_line_whatever_its_case_and_keeps_the_others() {
        let mut l = lines(&[
            "SET textLocale \"enUS\"",
            "set GXWINDOWEDRESOLUTION \"800x600\"",
            "SET portalx \"1\"",
        ]);
        set_cvar(&mut l, "GxWindowedResolution", "1600x900");
        assert_eq!(
            l,
            lines(&[
                "SET textLocale \"enUS\"",
                "SET GxWindowedResolution \"1600x900\"",
                "SET portalx \"1\""
            ])
        );
    }

    #[test]
    fn set_cvar_appends_when_the_cvar_is_missing_and_replaces_every_copy() {
        let mut l = lines(&["SET a \"1\""]);
        set_cvar(&mut l, "portal", "p");
        assert_eq!(l, lines(&["SET a \"1\"", "SET portal \"p\""]));
        let mut l = lines(&["SET portal \"x\"", "SET portal \"y\""]);
        set_cvar(&mut l, "portal", "p");
        assert_eq!(l, lines(&["SET portal \"p\"", "SET portal \"p\""]));
    }

    #[test]
    fn windowed_writes_the_window_size() {
        let mut l = Vec::new();
        apply(&mut l, "trinity.actual.battle.net", WINDOWED, true);
        assert_eq!(
            l,
            lines(&[
                "SET portal \"trinity.actual.battle.net\"",
                "SET gxMaximize \"0\"",
                "SET GxWindowedResolution \"1600x900\""
            ])
        );
    }

    #[test]
    fn full_screen_writes_its_resolution_only_when_the_client_honours_it() {
        let mut l = lines(&["SET GxWindowedResolution \"1280x720\""]);
        apply(&mut l, "p", FULLSCREEN, true);
        assert_eq!(
            l,
            lines(&[
                "SET GxWindowedResolution \"1280x720\"",
                "SET portal \"p\"",
                "SET gxMaximize \"1\"",
                "SET GxFullscreenResolution \"1920x1080\""
            ])
        );
        let mut l = Vec::new();
        apply(&mut l, "p", FULLSCREEN, false);
        assert_eq!(l, lines(&["SET portal \"p\"", "SET gxMaximize \"1\""]));
    }

    #[test]
    fn the_file_is_built_from_itself_and_other_lines_are_kept() {
        let game = TempDir::new();
        let wtf = game.path().join("WTF");
        fs::create_dir_all(&wtf).unwrap();
        fs::write(
            wtf.join("ForeverLauncher.wtf"),
            "SET portal \"old\"\r\nSET graphicsQuality \"5\"\r\n",
        )
        .unwrap();
        fs::write(wtf.join("Config.wtf"), "SET fromConfig \"1\"\r\n").unwrap();
        write_launcher_wtf(game.path(), "trinity.actual.battle.net", WINDOWED).unwrap();
        assert_eq!(
            fs::read(wtf.join("ForeverLauncher.wtf")).unwrap(),
            b"SET portal \"trinity.actual.battle.net\"\r\nSET graphicsQuality \"5\"\r\nSET gxMaximize \"0\"\r\n\
              SET GxWindowedResolution \"1600x900\"\r\n"
        );
        assert_eq!(fs::read(wtf.join("Config.wtf")).unwrap(), b"SET fromConfig \"1\"\r\n");
        // never changed
    }

    #[test]
    fn without_the_file_config_wtf_is_the_start_and_a_byte_order_mark_is_dropped() {
        let game = TempDir::new();
        let wtf = game.path().join("WTF");
        fs::create_dir_all(&wtf).unwrap();
        fs::write(
            wtf.join("Config.wtf"),
            b"\xEF\xBB\xBFSET textLocale \"enUS\"\nSET gxMaximize \"1\"\n",
        )
        .unwrap();
        write_launcher_wtf(game.path(), "p", WINDOWED).unwrap();
        assert_eq!(
            fs::read(wtf.join("ForeverLauncher.wtf")).unwrap(),
            b"SET textLocale \"enUS\"\r\nSET gxMaximize \"0\"\r\nSET portal \"p\"\r\nSET GxWindowedResolution \"1600x900\"\r\n"
        );
    }

    #[test]
    fn without_any_file_the_folder_and_the_file_are_created() {
        let game = TempDir::new();
        write_launcher_wtf(game.path(), "p", WINDOWED).unwrap();
        let text = fs::read_to_string(game.path().join("WTF").join("ForeverLauncher.wtf")).unwrap();
        assert_eq!(
            text,
            "SET portal \"p\"\r\nSET gxMaximize \"0\"\r\nSET GxWindowedResolution \"1600x900\"\r\n"
        );
    }
}
