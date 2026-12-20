//! Where the controls are: ids and rectangles at 96 DPI, scaled for the monitor.

pub const ID_GAME: i32 = 101;
pub const ID_BROWSE: i32 = 102;
pub const ID_DETECT: i32 = 103;
pub const ID_SERVER: i32 = 104;
pub const ID_LOGIN_PORT: i32 = 105;
pub const ID_REST_PORT: i32 = 106;
pub const ID_WINDOWED: i32 = 107;
pub const ID_FULLSCREEN: i32 = 108;
pub const ID_RESOLUTION: i32 = 109;
pub const ID_TRAY: i32 = 110;
pub const ID_STARTUP: i32 = 111;
pub const ID_FIX: i32 = 112;
pub const ID_PLAY: i32 = 113;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Label,
    Edit,
    /// An edit field for digits only.
    Number,
    Button,
    /// The first radio button of a group.
    FirstRadio,
    Radio,
    Check,
    /// A drop-down list.
    Combo,
}

/// One control: its id, kind, text, and rectangle (x, y, width, height) at 96 DPI.
pub struct Item {
    pub id: i32,
    pub kind: Kind,
    pub text: &'static str,
    pub rect: (i32, i32, i32, i32),
}

/// The client area at 96 DPI.
pub const CLIENT: (i32, i32) = (620, 306);
/// The painted header's height.
pub const HEADER_HEIGHT: i32 = 56;
pub const MARGIN: i32 = 16;
/// The status line (painted): the dot and the text, which may wrap to a second line.
pub const STATUS_DOT: (i32, i32, i32, i32) = (16, 216, 12, 12);
pub const STATUS_TEXT: (i32, i32, i32, i32) = (36, 210, 440, 40);

const fn item(id: i32, kind: Kind, text: &'static str, rect: (i32, i32, i32, i32)) -> Item {
    Item { id, kind, text, rect }
}

/// Every control, in creation order, which is the tab order.
pub const ITEMS: &[Item] = &[
    item(201, Kind::Label, "Game", (16, 72, 64, 24)),
    item(ID_GAME, Kind::Edit, "", (88, 72, 348, 24)),
    item(ID_BROWSE, Kind::Button, "Browse…", (444, 72, 80, 24)),
    item(ID_DETECT, Kind::Button, "Detect", (530, 72, 74, 24)),
    item(202, Kind::Label, "Server", (16, 106, 64, 24)),
    item(ID_SERVER, Kind::Edit, "", (88, 106, 190, 24)),
    item(203, Kind::Label, "Login port", (294, 106, 66, 24)),
    item(ID_LOGIN_PORT, Kind::Number, "", (364, 106, 60, 24)),
    item(204, Kind::Label, "REST port", (440, 106, 64, 24)),
    item(ID_REST_PORT, Kind::Number, "", (508, 106, 60, 24)),
    item(205, Kind::Label, "Display", (16, 140, 64, 24)),
    item(ID_WINDOWED, Kind::FirstRadio, "Windowed", (88, 140, 90, 24)),
    item(ID_FULLSCREEN, Kind::Radio, "Full screen", (182, 140, 100, 24)),
    item(206, Kind::Label, "Resolution", (294, 140, 66, 24)),
    item(ID_RESOLUTION, Kind::Combo, "", (364, 140, 204, 24)),
    item(
        ID_TRAY,
        Kind::Check,
        "Keep running in the tray when closed",
        (88, 176, 270, 22),
    ),
    item(ID_STARTUP, Kind::Check, "Start with Windows", (372, 176, 196, 22)),
    item(ID_FIX, Kind::Button, "Fix hosts…", (488, 214, 116, 28)),
    item(ID_PLAY, Kind::Button, "Play", (488, 256, 116, 34)),
];

/// A size or position at 96 DPI, for a monitor with this DPI (rounded).
pub fn scale(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}

#[cfg(test)]
mod tests {
    use super::*;

    type Rect = (i32, i32, i32, i32);

    fn everything() -> Vec<(String, Rect)> {
        let mut all: Vec<(String, Rect)> = ITEMS
            .iter()
            .map(|item| (format!("{} {:?}", item.id, item.text), item.rect))
            .collect();
        all.push(("status dot".into(), STATUS_DOT));
        all.push(("status text".into(), STATUS_TEXT));
        all
    }

    #[test]
    fn ids_are_unique_and_the_named_ones_exist() {
        let mut ids: Vec<i32> = ITEMS.iter().map(|item| item.id).collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count);
        for id in [
            ID_GAME,
            ID_BROWSE,
            ID_DETECT,
            ID_SERVER,
            ID_LOGIN_PORT,
            ID_REST_PORT,
            ID_WINDOWED,
            ID_FULLSCREEN,
            ID_RESOLUTION,
            ID_TRAY,
            ID_STARTUP,
            ID_FIX,
            ID_PLAY,
        ] {
            assert!(ids.contains(&id), "{id}");
        }
    }

    #[test]
    fn everything_lies_below_the_header_and_inside_the_margins() {
        for (name, (x, y, w, h)) in everything() {
            assert!(w > 0 && h > 0, "{name}");
            assert!(x >= MARGIN && x + w <= CLIENT.0 - MARGIN, "{name}");
            assert!(y >= HEADER_HEIGHT + MARGIN && y + h <= CLIENT.1 - MARGIN, "{name}");
        }
    }

    #[test]
    fn nothing_overlaps() {
        let all = everything();
        for (i, (a_name, a)) in all.iter().enumerate() {
            for (b_name, b) in &all[i + 1..] {
                let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                assert!(apart, "{a_name} overlaps {b_name}");
            }
        }
    }

    #[test]
    fn the_tab_order_is_the_reading_order() {
        let order: Vec<i32> = ITEMS
            .iter()
            .filter(|item| item.kind != Kind::Label)
            .map(|item| item.id)
            .collect();
        assert_eq!(
            order,
            vec![
                ID_GAME,
                ID_BROWSE,
                ID_DETECT,
                ID_SERVER,
                ID_LOGIN_PORT,
                ID_REST_PORT,
                ID_WINDOWED,
                ID_FULLSCREEN,
                ID_RESOLUTION,
                ID_TRAY,
                ID_STARTUP,
                ID_FIX,
                ID_PLAY
            ]
        );
        // the two radio buttons are neighbours, the first one opens the group
        let kinds: Vec<Kind> = ITEMS
            .iter()
            .filter(|item| item.id == ID_WINDOWED || item.id == ID_FULLSCREEN)
            .map(|item| item.kind)
            .collect();
        assert_eq!(kinds, vec![Kind::FirstRadio, Kind::Radio]);
    }

    #[test]
    fn sizes_scale_with_the_monitors_dpi() {
        assert_eq!(scale(620, 96), 620);
        assert_eq!(scale(620, 144), 930);
        assert_eq!(scale(16, 120), 20);
        assert_eq!(scale(24, 192), 48);
        assert_eq!(scale(1, 144), 2); // 1.5 rounds up
        assert_eq!(scale(3, 120), 4); // 3.75 rounds to 4
    }
}
