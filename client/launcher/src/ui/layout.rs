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
/// The status row's button: Play, or the fix that Play needs first (`logic::button_label`).
pub const ID_PLAY: i32 = 113;
/// The red Quit game button, in Play's place while a session runs (Play is hidden then).
pub const ID_QUIT: i32 = 114;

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
    /// A push button that the window paints itself (`WM_DRAWITEM`), created hidden.
    OwnerDrawn,
}

/// One control: its id, kind, text, and rectangle (x, y, width, height) at 96 DPI.
pub struct Item {
    pub id: i32,
    pub kind: Kind,
    pub text: &'static str,
    pub rect: (i32, i32, i32, i32),
}

/// The client area at 96 DPI.
pub const CLIENT: (i32, i32) = (620, 266);
/// The painted header's height.
pub const HEADER_HEIGHT: i32 = 56;
pub const MARGIN: i32 = 16;
/// The status line (painted, on the row of the button): the dot and the text, which may wrap to a second line.
/// The dot's vertical centre is Play's.
pub const STATUS_DOT: (i32, i32, i32, i32) = (16, 217, 12, 12);
/// The box the status text may use. The paint code places the first line's vertical centre on the dot's centre
/// (`text_top`, from the font's line height); the box leaves room for a second line below it.
pub const STATUS_TEXT: (i32, i32, i32, i32) = (36, 214, 440, 36);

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
    item(ID_SERVER, Kind::Edit, "", (88, 106, 226, 24)),
    item(203, Kind::Label, "Login port", (330, 106, 66, 24)),
    item(ID_LOGIN_PORT, Kind::Number, "", (400, 106, 60, 24)),
    item(204, Kind::Label, "REST port", (476, 106, 64, 24)),
    item(ID_REST_PORT, Kind::Number, "", (544, 106, 60, 24)),
    item(205, Kind::Label, "Display", (16, 140, 64, 24)),
    item(ID_WINDOWED, Kind::FirstRadio, "Windowed", (88, 140, 90, 24)),
    item(ID_FULLSCREEN, Kind::Radio, "Full screen", (182, 140, 100, 24)),
    item(206, Kind::Label, "Resolution", (330, 140, 66, 24)),
    item(ID_RESOLUTION, Kind::Combo, "", (400, 140, 204, 24)),
    item(
        ID_TRAY,
        Kind::Check,
        "Keep running in the tray when closed",
        (88, 176, 270, 22),
    ),
    item(ID_STARTUP, Kind::Check, "Start with Windows", (400, 176, 196, 22)),
    item(ID_PLAY, Kind::Button, "Play", (488, 206, 116, 34)),
    item(ID_QUIT, Kind::OwnerDrawn, "Quit game", (488, 206, 116, 34)),
];

/// A size or position at 96 DPI, for a monitor with this DPI (rounded).
pub fn scale(value: i32, dpi: u32) -> i32 {
    (value * dpi as i32 + 48) / 96
}

/// Where the status text's first line starts, in pixels for this DPI, so that the line's vertical centre is the
/// dot's centre as the dot is painted. `line_height`: the status font's line height in pixels (its `tmHeight`). A
/// line too tall to be centred inside the box (a large text size) starts at the box's top: the text keeps to its box,
/// which is what a new status repaints.
pub fn text_top(dpi: u32, line_height: i32) -> i32 {
    let (_, y, _, h) = STATUS_DOT;
    let (dot_top, dot_bottom) = (scale(y, dpi), scale(y + h, dpi));
    ((dot_top + dot_bottom - line_height) / 2).max(scale(STATUS_TEXT.1, dpi))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Rect = (i32, i32, i32, i32);

    /// The two buttons of the status row: the window shows one of them, Play or (during a session) Quit game.
    const STATUS_BUTTONS: [i32; 2] = [ID_PLAY, ID_QUIT];

    /// The controls the window shows when `button` is the status row's visible button.
    fn shown(button: i32) -> impl Iterator<Item = &'static Item> {
        ITEMS
            .iter()
            .filter(move |item| item.id == button || !STATUS_BUTTONS.contains(&item.id))
    }

    fn everything(button: i32) -> Vec<(String, Rect)> {
        let mut all: Vec<(String, Rect)> = shown(button)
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
            ID_PLAY,
            ID_QUIT,
        ] {
            assert!(ids.contains(&id), "{id}");
        }
    }

    #[test]
    fn everything_lies_below_the_header_and_inside_the_margins() {
        for button in STATUS_BUTTONS {
            for (name, (x, y, w, h)) in everything(button) {
                assert!(w > 0 && h > 0, "{name}");
                assert!(x >= MARGIN && x + w <= CLIENT.0 - MARGIN, "{name}");
                assert!(y >= HEADER_HEIGHT + MARGIN && y + h <= CLIENT.1 - MARGIN, "{name}");
            }
        }
    }

    #[test]
    fn nothing_overlaps() {
        for button in STATUS_BUTTONS {
            let all = everything(button);
            for (i, (a_name, a)) in all.iter().enumerate() {
                for (b_name, b) in &all[i + 1..] {
                    let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                    assert!(apart, "{a_name} overlaps {b_name}");
                }
            }
        }
    }

    #[test]
    fn the_tab_order_is_the_reading_order() {
        for button in STATUS_BUTTONS {
            let order: Vec<i32> = shown(button)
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
                    button
                ]
            );
        }
        // the two radio buttons are neighbours, the first one opens the group
        let kinds: Vec<Kind> = ITEMS
            .iter()
            .filter(|item| item.id == ID_WINDOWED || item.id == ID_FULLSCREEN)
            .map(|item| item.kind)
            .collect();
        assert_eq!(kinds, vec![Kind::FirstRadio, Kind::Radio]);
    }

    fn rect_of(id: i32) -> Rect {
        ITEMS.iter().find(|item| item.id == id).map(|item| item.rect).unwrap()
    }

    #[test]
    fn the_right_column_ends_at_detects_right_edge() {
        let right = |(x, _, w, _): Rect| x + w;
        let detect = right(rect_of(ID_DETECT));
        assert_eq!(right(rect_of(ID_REST_PORT)), detect);
        assert_eq!(right(rect_of(ID_RESOLUTION)), detect);
        // the gap between the Server box and the "Login port" label stays 16
        let login_label = ITEMS.iter().find(|item| item.text == "Login port").unwrap().rect;
        assert_eq!(login_label.0 - right(rect_of(ID_SERVER)), 16);
    }

    #[test]
    fn the_status_row_has_one_button() {
        for button in STATUS_BUTTONS {
            let buttons: Vec<i32> = shown(button)
                .filter(|item| matches!(item.kind, Kind::Button | Kind::OwnerDrawn))
                .map(|item| item.id)
                .collect();
            assert_eq!(buttons, vec![ID_BROWSE, ID_DETECT, button]);
        }
    }

    #[test]
    fn quit_game_is_drawn_in_plays_place() {
        assert_eq!(rect_of(ID_QUIT), rect_of(ID_PLAY));
        let quit = ITEMS.iter().find(|item| item.id == ID_QUIT).unwrap();
        assert_eq!((quit.kind, quit.text), (Kind::OwnerDrawn, "Quit game"));
    }

    #[test]
    fn play_is_centred_on_the_status_dot() {
        let (_, y, _, h) = rect_of(ID_PLAY);
        let (_, dot_y, _, dot_h) = STATUS_DOT;
        assert_eq!(2 * y + h, 2 * dot_y + dot_h); // the vertical centres, doubled: no rounding
    }

    #[test]
    fn the_status_text_has_room_for_two_lines_beside_play() {
        let (x, _, w, h) = STATUS_TEXT;
        assert!(h >= 2 * 16, "two lines of 16 px");
        assert!(x + w <= rect_of(ID_PLAY).0, "the text ends left of Play");
    }

    #[test]
    fn the_status_texts_first_line_is_centred_on_the_dot_at_every_dpi() {
        let (_, dot_y, _, dot_h) = STATUS_DOT;
        let (_, box_y, _, box_h) = STATUS_TEXT;
        assert_eq!(text_top(96, 16), 215); // the line's centre 215 + 8 is the dot's 217 + 6
        for dpi in [96, 120, 144, 168, 192, 240, 288] {
            let line = scale(16, dpi); // the dialog font's line height scales with the DPI
            let top = text_top(dpi, line);
            let (dot_top, dot_bottom) = (scale(dot_y, dpi), scale(dot_y + dot_h, dpi));
            // the centres, doubled: they differ by half a pixel at most
            assert!((2 * top + line - (dot_top + dot_bottom)).abs() <= 1, "{dpi}");
            // the first line and a second one fit in the box
            assert!(top >= scale(box_y, dpi), "{dpi}");
            assert!(top + 2 * line <= scale(box_y + box_h, dpi), "{dpi}");
        }
        // a line too tall to be centred inside the box starts at the box's top
        assert_eq!(text_top(96, 40), box_y);
    }

    #[test]
    fn the_window_ends_one_margin_below_the_status_row() {
        let (_, y, _, h) = STATUS_TEXT;
        assert_eq!(CLIENT.1, y + h + MARGIN);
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
