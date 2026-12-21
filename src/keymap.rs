use std::borrow::Cow;

use alacritty_terminal::term::TermMode;
use gpui::Keystroke;

enum Modifiers {
    None,
    Alt,
    Ctrl,
    Shift,
    CtrlShift,
    Other,
}

impl Modifiers {
    fn new(keystroke: &Keystroke) -> Self {
        match (
            keystroke.modifiers.alt,
            keystroke.modifiers.control,
            keystroke.modifiers.shift,
            keystroke.modifiers.platform,
        ) {
            (false, false, false, false) => Self::None,
            (true, false, false, false) => Self::Alt,
            (false, true, false, false) => Self::Ctrl,
            (false, false, true, false) => Self::Shift,
            (false, true, true, false) => Self::CtrlShift,
            _ => Self::Other,
        }
    }
}

pub fn keystroke_esc_map(keystroke: &Keystroke, mode: &TermMode) -> Option<Cow<'static, str>> {
    let key_mod = Modifiers::new(keystroke);

    let result = match (keystroke.key.as_ref(), &key_mod) {
        //Basic special keys
        ("tab", Modifiers::None) => Some("\x09"),
        ("escape", Modifiers::None) => Some("\x1b"),
        ("enter", Modifiers::None) => Some("\x0d"),
        ("enter", Modifiers::Shift) => Some("\x0a"),
        ("enter", Modifiers::Alt) => Some("\x1b\x0d"),
        ("backspace", Modifiers::None) => Some("\x7f"),
        //Interesting escape codes
        ("tab", Modifiers::Shift) => Some("\x1b[Z"),
        ("backspace", Modifiers::Ctrl) => Some("\x08"),
        ("backspace", Modifiers::Alt) => Some("\x1b\x7f"),
        ("backspace", Modifiers::Shift) => Some("\x7f"),
        ("space", Modifiers::Ctrl) => Some("\x00"),
        ("home", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOH"),
        ("home", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[H"),
        ("end", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOF"),
        ("end", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[F"),
        ("up", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOA"),
        ("up", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[A"),
        ("down", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOB"),
        ("down", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[B"),
        ("right", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOC"),
        ("right", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[C"),
        ("left", Modifiers::None) if mode.contains(TermMode::APP_CURSOR) => Some("\x1bOD"),
        ("left", Modifiers::None) if !mode.contains(TermMode::APP_CURSOR) => Some("\x1b[D"),
        ("back", Modifiers::None) => Some("\x7f"),
        ("insert", Modifiers::None) => Some("\x1b[2~"),
        ("delete", Modifiers::None) => Some("\x1b[3~"),
        ("pageup", Modifiers::None) => Some("\x1b[5~"),
        ("pagedown", Modifiers::None) => Some("\x1b[6~"),
        ("f1", Modifiers::None) => Some("\x1bOP"),
        ("f2", Modifiers::None) => Some("\x1bOQ"),
        ("f3", Modifiers::None) => Some("\x1bOR"),
        ("f4", Modifiers::None) => Some("\x1bOS"),
        ("f5", Modifiers::None) => Some("\x1b[15~"),
        ("f6", Modifiers::None) => Some("\x1b[17~"),
        ("f7", Modifiers::None) => Some("\x1b[18~"),
        ("f8", Modifiers::None) => Some("\x1b[19~"),
        ("f9", Modifiers::None) => Some("\x1b[20~"),
        ("f10", Modifiers::None) => Some("\x1b[21~"),
        ("f11", Modifiers::None) => Some("\x1b[23~"),
        ("f12", Modifiers::None) => Some("\x1b[24~"),
        ("f13", Modifiers::None) => Some("\x1b[25~"),
        ("f14", Modifiers::None) => Some("\x1b[26~"),
        ("f15", Modifiers::None) => Some("\x1b[28~"),
        ("f16", Modifiers::None) => Some("\x1b[29~"),
        ("f17", Modifiers::None) => Some("\x1b[31~"),
        ("f18", Modifiers::None) => Some("\x1b[32~"),
        ("f19", Modifiers::None) => Some("\x1b[33~"),
        ("f20", Modifiers::None) => Some("\x1b[34~"),
        //Mappings for caret notation keys
        ("a", Modifiers::Ctrl) => Some("\x01"),      //1
        ("A", Modifiers::CtrlShift) => Some("\x01"), //1
        ("b", Modifiers::Ctrl) => Some("\x02"),      //2
        ("B", Modifiers::CtrlShift) => Some("\x02"), //2
        ("c", Modifiers::Ctrl) => Some("\x03"),      //3
        ("C", Modifiers::CtrlShift) => Some("\x03"), //3
        ("d", Modifiers::Ctrl) => Some("\x04"),      //4
        ("D", Modifiers::CtrlShift) => Some("\x04"), //4
        ("e", Modifiers::Ctrl) => Some("\x05"),      //5
        ("E", Modifiers::CtrlShift) => Some("\x05"), //5
        ("f", Modifiers::Ctrl) => Some("\x06"),      //6
        ("F", Modifiers::CtrlShift) => Some("\x06"), //6
        ("g", Modifiers::Ctrl) => Some("\x07"),      //7
        ("G", Modifiers::CtrlShift) => Some("\x07"), //7
        ("h", Modifiers::Ctrl) => Some("\x08"),      //8
        ("H", Modifiers::CtrlShift) => Some("\x08"), //8
        ("i", Modifiers::Ctrl) => Some("\x09"),      //9
        ("I", Modifiers::CtrlShift) => Some("\x09"), //9
        ("j", Modifiers::Ctrl) => Some("\x0a"),      //10
        ("J", Modifiers::CtrlShift) => Some("\x0a"), //10
        ("k", Modifiers::Ctrl) => Some("\x0b"),      //11
        ("K", Modifiers::CtrlShift) => Some("\x0b"), //11
        ("l", Modifiers::Ctrl) => Some("\x0c"),      //12
        ("L", Modifiers::CtrlShift) => Some("\x0c"), //12
        ("m", Modifiers::Ctrl) => Some("\x0d"),      //13
        ("M", Modifiers::CtrlShift) => Some("\x0d"), //13
        ("n", Modifiers::Ctrl) => Some("\x0e"),      //14
        ("N", Modifiers::CtrlShift) => Some("\x0e"), //14
        ("o", Modifiers::Ctrl) => Some("\x0f"),      //15
        ("O", Modifiers::CtrlShift) => Some("\x0f"), //15
        ("p", Modifiers::Ctrl) => Some("\x10"),      //16
        ("P", Modifiers::CtrlShift) => Some("\x10"), //16
        ("q", Modifiers::Ctrl) => Some("\x11"),      //17
        ("Q", Modifiers::CtrlShift) => Some("\x11"), //17
        ("r", Modifiers::Ctrl) => Some("\x12"),      //18
        ("R", Modifiers::CtrlShift) => Some("\x12"), //18
        ("s", Modifiers::Ctrl) => Some("\x13"),      //19
        ("S", Modifiers::CtrlShift) => Some("\x13"), //19
        ("t", Modifiers::Ctrl) => Some("\x14"),      //20
        ("T", Modifiers::CtrlShift) => Some("\x14"), //20
        ("u", Modifiers::Ctrl) => Some("\x15"),      //21
        ("U", Modifiers::CtrlShift) => Some("\x15"), //21
        ("v", Modifiers::Ctrl) => Some("\x16"),      //22
        ("V", Modifiers::CtrlShift) => Some("\x16"), //22
        ("w", Modifiers::Ctrl) => Some("\x17"),      //23
        ("W", Modifiers::CtrlShift) => Some("\x17"), //23
        ("x", Modifiers::Ctrl) => Some("\x18"),      //24
        ("X", Modifiers::CtrlShift) => Some("\x18"), //24
        ("y", Modifiers::Ctrl) => Some("\x19"),      //25
        ("Y", Modifiers::CtrlShift) => Some("\x19"), //25
        ("z", Modifiers::Ctrl) => Some("\x1a"),      //26
        ("Z", Modifiers::CtrlShift) => Some("\x1a"), //26
        ("@", Modifiers::Ctrl) => Some("\x00"),      //0
        ("[", Modifiers::Ctrl) => Some("\x1b"),      //27
        ("\\", Modifiers::Ctrl) => Some("\x1c"),     //28
        ("]", Modifiers::Ctrl) => Some("\x1d"),      //29
        ("^", Modifiers::Ctrl) => Some("\x1e"),      //30
        ("_", Modifiers::Ctrl) => Some("\x1f"),      //31
        ("?", Modifiers::Ctrl) => Some("\x7f"),      //127
        _ => None,
    };
    if let Some(str) = result {
        return Some(Cow::Borrowed(str));
    }

    if !matches!(key_mod, Modifiers::None) {
        let mut modifier_code = 0;
        if keystroke.modifiers.shift {
            modifier_code |= 1;
        }
        if keystroke.modifiers.alt {
            modifier_code |= 1 << 1;
        }
        if keystroke.modifiers.control {
            modifier_code |= 1 << 2;
        }
        if keystroke.modifiers.platform {
            modifier_code |= 1 << 3;
        }
        modifier_code += 1;

        let result = match keystroke.key.as_ref() {
            "up" => Some(format!("\x1b[1;{}A", modifier_code)),
            "down" => Some(format!("\x1b[1;{}B", modifier_code)),
            "right" => Some(format!("\x1b[1;{}C", modifier_code)),
            "left" => Some(format!("\x1b[1;{}D", modifier_code)),
            "f1" => Some(format!("\x1b[1;{}P", modifier_code)),
            "f2" => Some(format!("\x1b[1;{}Q", modifier_code)),
            "f3" => Some(format!("\x1b[1;{}R", modifier_code)),
            "f4" => Some(format!("\x1b[1;{}S", modifier_code)),
            "f5" => Some(format!("\x1b[15;{}~", modifier_code)),
            "f6" => Some(format!("\x1b[17;{}~", modifier_code)),
            "f7" => Some(format!("\x1b[18;{}~", modifier_code)),
            "f8" => Some(format!("\x1b[19;{}~", modifier_code)),
            "f9" => Some(format!("\x1b[20;{}~", modifier_code)),
            "f10" => Some(format!("\x1b[21;{}~", modifier_code)),
            "f11" => Some(format!("\x1b[23;{}~", modifier_code)),
            "f12" => Some(format!("\x1b[24;{}~", modifier_code)),
            "f13" => Some(format!("\x1b[25;{}~", modifier_code)),
            "f14" => Some(format!("\x1b[26;{}~", modifier_code)),
            "f15" => Some(format!("\x1b[28;{}~", modifier_code)),
            "f16" => Some(format!("\x1b[29;{}~", modifier_code)),
            "f17" => Some(format!("\x1b[31;{}~", modifier_code)),
            "f18" => Some(format!("\x1b[32;{}~", modifier_code)),
            "f19" => Some(format!("\x1b[33;{}~", modifier_code)),
            "f20" => Some(format!("\x1b[34;{}~", modifier_code)),
            "insert" => Some(format!("\x1b[2;{}~", modifier_code)),
            "pageup" => Some(format!("\x1b[5;{}~", modifier_code)),
            "pagedown" => Some(format!("\x1b[6;{}~", modifier_code)),
            "end" => Some(format!("\x1b[1;{}F", modifier_code)),
            "home" => Some(format!("\x1b[1;{}H", modifier_code)),
            _ => None,
        };

        if let Some(str) = result {
            return Some(Cow::Owned(str));
        }
    }

    if !cfg!(target_os = "macos")
        && keystroke.modifiers.alt
        && keystroke.key.is_ascii()
        && keystroke.key.len() == 1
    {
        let key = keystroke.key.chars().next().unwrap();

        if matches!(key_mod, Modifiers::Alt) {
            return Some(Cow::Owned(format!("\x1b{}", key)));
        } else if keystroke.modifiers.shift {
            return Some(Cow::Owned(format!("\x1b{}", key.to_ascii_uppercase())));
        } else if keystroke.modifiers.control && key.is_ascii_lowercase() {
            return Some(Cow::Owned(format!(
                "\x1b{}",
                (key as u8 - b'a' + 1) as char
            )));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_keystroke(
        key: &str,
        control: bool,
        alt: bool,
        shift: bool,
        platform: bool,
    ) -> Keystroke {
        Keystroke {
            modifiers: gpui::Modifiers {
                control,
                alt,
                shift,
                platform,
                function: false,
            },
            key: key.to_string(),
            key_char: None,
        }
    }

    fn assert_esc(keystroke: &Keystroke, mode: &TermMode, expected: Option<&str>) {
        let result = keystroke_esc_map(keystroke, mode);
        match (result, expected) {
            (Some(res), Some(exp)) => {
                assert_eq!(
                    res.as_ref(),
                    exp,
                    "Mismatch for key: '{}' (modifiers: ctrl={}, alt={}, shift={}, platform={})",
                    keystroke.key,
                    keystroke.modifiers.control,
                    keystroke.modifiers.alt,
                    keystroke.modifiers.shift,
                    keystroke.modifiers.platform,
                )
            }
            (None, None) => {}
            (res, exp) => panic!(
                "Expected {:?}, got {:?} for key: '{}'",
                exp, res, keystroke.key
            ),
        }
    }

    #[test]
    #[rustfmt::skip]
    fn test_basic_keys() {
        let mode = TermMode::empty();
        assert_esc(&make_keystroke("tab", false, false, false, false), &mode, Some("\x09"));
        assert_esc(&make_keystroke("escape", false, false, false, false), &mode, Some("\x1b"));
        assert_esc(&make_keystroke("enter", false, false, false, false), &mode, Some("\x0d"));
        assert_esc(&make_keystroke("enter", false, false, true, false), &mode, Some("\x0a")); // Shift+Enter
        assert_esc(&make_keystroke("enter", false, true, false, false), &mode, Some("\x1b\x0d")); // Alt+Enter
        assert_esc(&make_keystroke("backspace", false, false, false, false), &mode, Some("\x7f"));
        assert_esc(&make_keystroke("space", true, false, false, false), &mode, Some("\x00")); // Ctrl+Space
    }

    #[test]
    #[rustfmt::skip]
    fn test_cursor_keys_normal_mode() {
        let mode = TermMode::empty(); // Без APP_CURSOR

        assert_esc(&make_keystroke("up", false, false, false, false), &mode, Some("\x1b[A"));
        assert_esc(&make_keystroke("down", false, false, false, false), &mode, Some("\x1b[B"));
        assert_esc(&make_keystroke("right", false, false, false, false), &mode, Some("\x1b[C"));
        assert_esc(&make_keystroke("left", false, false, false, false), &mode, Some("\x1b[D"));
        assert_esc(&make_keystroke("home", false, false, false, false), &mode, Some("\x1b[H"));
        assert_esc(&make_keystroke("end", false, false, false, false), &mode, Some("\x1b[F"));
    }

    #[test]
    #[rustfmt::skip]
    fn test_cursor_keys_app_cursor_mode() {
        let mut mode = TermMode::empty();
        mode.insert(TermMode::APP_CURSOR);

        assert_esc(&make_keystroke("up", false, false, false, false), &mode, Some("\x1bOA"));
        assert_esc(&make_keystroke("down", false, false, false, false), &mode, Some("\x1bOB"));
        assert_esc(&make_keystroke("right", false, false, false, false), &mode, Some("\x1bOC"));
        assert_esc(&make_keystroke("left", false, false, false, false), &mode, Some("\x1bOD"));
        assert_esc(&make_keystroke("home", false, false, false, false), &mode, Some("\x1bOH"));
        assert_esc(&make_keystroke("end", false, false, false, false), &mode, Some("\x1bOF"));
    }

    #[test]
    #[rustfmt::skip]
    fn test_navigation_and_function_keys() {
        let mode = TermMode::empty();

        // Навигация
        assert_esc(&make_keystroke("insert", false, false, false, false), &mode, Some("\x1b[2~"));
        assert_esc(&make_keystroke("delete", false, false, false, false), &mode, Some("\x1b[3~"));
        assert_esc(&make_keystroke("pageup", false, false, false, false), &mode, Some("\x1b[5~"));
        assert_esc(&make_keystroke("pagedown", false, false, false, false), &mode, Some("\x1b[6~"));

        // Функциональные клавиши (SS3)
        assert_esc(&make_keystroke("f1", false, false, false, false), &mode, Some("\x1bOP"));
        assert_esc(&make_keystroke("f2", false, false, false, false), &mode, Some("\x1bOQ"));
        assert_esc(&make_keystroke("f3", false, false, false, false), &mode, Some("\x1bOR"));
        assert_esc(&make_keystroke("f4", false, false, false, false), &mode, Some("\x1bOS"));

        // Функциональные клавиши (CSI)
        assert_esc(&make_keystroke("f5", false, false, false, false), &mode, Some("\x1b[15~"));
        assert_esc(&make_keystroke("f12", false, false, false, false), &mode, Some("\x1b[24~"));
    }

    #[test]
    #[rustfmt::skip]
    fn test_caret_notation() {
        let mode = TermMode::empty();

        // Ctrl + lowercase
        assert_esc(&make_keystroke("a", true, false, false, false), &mode, Some("\x01"));
        assert_esc(&make_keystroke("z", true, false, false, false), &mode, Some("\x1a"));

        // Ctrl + Shift + uppercase (должно давать тот же результат, что и Ctrl + lowercase)
        assert_esc(&make_keystroke("A", true, false, true, false), &mode, Some("\x01"));
        assert_esc(&make_keystroke("Z", true, false, true, false), &mode, Some("\x1a"));

        // Специальные символы
        assert_esc(&make_keystroke("@", true, false, false, false), &mode, Some("\x00"));
        assert_esc(&make_keystroke("[", true, false, false, false), &mode, Some("\x1b"));
        assert_esc(&make_keystroke("?", true, false, false, false), &mode, Some("\x7f"));
    }

    #[test]
    #[rustfmt::skip]
    fn test_modifier_codes_fallback() {
        let mode = TermMode::empty();

        // Shift + Up (modifier_code: shift=1 -> 1+1=2) -> \x1b[1;2A
        assert_esc(&make_keystroke("up", false, false, true, false), &mode, Some("\x1b[1;2A"));

        // Ctrl + Alt + F1 (modifier_code: alt=2, ctrl=4 -> 6+1=7) -> \x1b[1;7P
        assert_esc(&make_keystroke("f1", true, true, false, false), &mode, Some("\x1b[1;7P"));

        // Shift + End (modifier_code: shift=1 -> 1+1=2) -> \x1b[1;2F
        assert_esc(&make_keystroke("end", false, false, true, false), &mode, Some("\x1b[1;2F"));
    }

    #[test]
    #[rustfmt::skip]
    fn test_alt_key_non_macos() {
        #[cfg(not(target_os = "macos"))]
        {
            let mode = TermMode::empty();

            // Alt + a
            assert_esc(&make_keystroke("a", false, true, false, false), &mode, Some("\x1ba"));

            // Alt + Shift + A
            assert_esc(&make_keystroke("A", false, true, true, false), &mode, Some("\x1bA"));

            // Alt + Ctrl + a (должно преобразовать 'a' в caret notation и добавить \x1b)
            // 'a' (97) - 'a' (97) + 1 = 1 -> \x01. Результат: \x1b\x01
            assert_esc(&make_keystroke("a", true, true, false, false), &mode, Some("\x1b\x01"));
        }
    }

    #[test]
    #[rustfmt::skip]
    fn test_unmapped_keys() {
         let mode = TermMode::empty();

         // Обычная буква без модификаторов не должна маппиться
         assert_esc(&make_keystroke("a", false, false, false, false), &mode, None);
         assert_esc(&make_keystroke("1", false, false, false, false), &mode, None);

         // Неизвестная клавиша
         assert_esc(&make_keystroke("unknown_key", false, false, false, false), &mode, None);
     }

    #[test]
     #[rustfmt::skip]
     fn test_platform_modifier_fallback() {
         let mode = TermMode::empty();

         assert_esc(&make_keystroke("f1", false, false, false, true), &mode, Some("\x1b[1;9P"));
         assert_esc(&make_keystroke("right", false, false, false, true), &mode, Some("\x1b[1;9C"));
     }
}
