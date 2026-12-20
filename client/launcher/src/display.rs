//! The primary monitor's display modes: the Resolution list, and what "System" means when Play is pressed.

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE,
};

/// The smallest mode the Resolution list offers.
pub const MIN_SIZE: (u32, u32) = (1024, 768);

/// Distinct sizes of at least 1024x768 (each side), largest first.
pub fn distinct_modes(all: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let mut modes: Vec<(u32, u32)> = all
        .iter()
        .copied()
        .filter(|&(w, h)| w >= MIN_SIZE.0 && h >= MIN_SIZE.1)
        .collect();
    modes.sort_unstable_by(|a, b| b.cmp(a));
    modes.dedup();
    modes
}

/// One mode of the primary monitor (the device name is null), by index or `ENUM_CURRENT_SETTINGS`.
fn mode(index: ENUM_DISPLAY_SETTINGS_MODE) -> Option<(u32, u32)> {
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    if unsafe { EnumDisplaySettingsW(PCWSTR::null(), index, &mut dm) }.as_bool() {
        Some((dm.dmPelsWidth, dm.dmPelsHeight))
    } else {
        None
    }
}

/// The primary monitor's current mode: what "System" means.
pub fn current() -> (u32, u32) {
    mode(ENUM_CURRENT_SETTINGS).unwrap_or(MIN_SIZE)
}

/// The primary monitor's modes for the Resolution list.
pub fn modes() -> Vec<(u32, u32)> {
    let mut all = Vec::new();
    let mut index = 0u32;
    while let Some(m) = mode(ENUM_DISPLAY_SETTINGS_MODE(index)) {
        all.push(m);
        index += 1;
    }
    distinct_modes(&all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_are_distinct_big_enough_and_largest_first() {
        let all = [
            (800, 600),
            (1024, 768),
            (1920, 1080),
            (1024, 768),
            (2560, 1440),
            (1280, 720),
            (1920, 1200),
            (1024, 600),
        ];
        assert_eq!(
            distinct_modes(&all),
            vec![(2560, 1440), (1920, 1200), (1920, 1080), (1024, 768)]
        );
        assert_eq!(distinct_modes(&[]), Vec::<(u32, u32)>::new());
    }

    #[test]
    fn this_pc_has_a_current_mode_and_it_is_in_the_list_when_big_enough() {
        let now = current();
        assert!(now.0 >= 640 && now.1 >= 480, "{now:?}");
        if now.0 >= MIN_SIZE.0 && now.1 >= MIN_SIZE.1 {
            assert!(modes().contains(&now), "{now:?} is not in {:?}", modes());
        }
    }
}
