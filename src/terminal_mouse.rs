use alacritty_terminal::term::TermMode;

#[derive(Debug, Clone, Copy)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    pub(crate) fn bit(&self) -> u8 {
        1 << match self {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum MouseEvent {
    Press(MouseButton),
    Release(MouseButton),
    Move(Option<MouseButton>),
    ScrollUp,
    ScrollDown,
    ScrollLeft,
    ScrollRight,
}

#[inline(always)]
fn button_code(button: MouseButton) -> usize {
    match button {
        MouseButton::Left => 0,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    }
}

pub(crate) fn button_conv(btn: gpui::MouseButton) -> Option<MouseButton> {
    match btn {
        gpui::MouseButton::Left => Some(MouseButton::Left),
        gpui::MouseButton::Middle => Some(MouseButton::Middle),
        gpui::MouseButton::Right => Some(MouseButton::Right),
        _ => None,
    }
}

#[inline(always)]
fn mods_bits(mods: &gpui::Modifiers) -> usize {
    (mods.shift as usize) * 4 + (mods.alt as usize) * 8 + (mods.control as usize) * 16
}

#[inline]
fn should_report(event: &MouseEvent, mode: TermMode) -> bool {
    match event {
        MouseEvent::Press(_) | MouseEvent::Release(_) => mode.intersects(TermMode::MOUSE_MODE),
        MouseEvent::Move(Some(_)) => mode.intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION),
        MouseEvent::Move(None) => mode.intersects(TermMode::MOUSE_MOTION),

        MouseEvent::ScrollUp
        | MouseEvent::ScrollDown
        | MouseEvent::ScrollLeft
        | MouseEvent::ScrollRight => mode.intersects(TermMode::MOUSE_MODE),
    }
}

fn encode_utf8_value(value: usize, output: &mut Vec<u8>) -> Option<()> {
    let value = value.checked_add(32)?;
    if value < 128 {
        output.push(value as u8);
    } else {
        let ch = char::from_u32(value as u32)?;
        let mut buf = [0; 4];
        output.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    }
    Some(())
}

fn encode_sgr(event: MouseEvent, mods: &gpui::Modifiers, col: usize, row: usize) -> Vec<u8> {
    let (button, suffix) = match event {
        MouseEvent::Press(button) => (button_code(button), 'M'),
        MouseEvent::Release(button) => (button_code(button), 'm'),
        MouseEvent::Move(button) => {
            let code = button.map(button_code).unwrap_or(3);
            (32 + code, 'M')
        }
        MouseEvent::ScrollUp => (64, 'M'),
        MouseEvent::ScrollDown => (65, 'M'),
        MouseEvent::ScrollLeft => (66, 'M'),
        MouseEvent::ScrollRight => (67, 'M'),
    };

    let modifiers = mods_bits(mods);

    let cb = button + modifiers;

    format!("\x1b[<{};{};{}{}", cb, col, row, suffix).into_bytes()
}

fn encode_legacy(
    event: MouseEvent,
    mods: &gpui::Modifiers,
    col: usize,
    row: usize,
    utf8_enable: bool,
) -> Option<Vec<u8>> {
    let button = match event {
        MouseEvent::Press(button) => button_code(button),
        MouseEvent::Release(_) => 3,
        MouseEvent::Move(button) => 32 + button.map(button_code).unwrap_or(3),
        MouseEvent::ScrollUp => 64,
        MouseEvent::ScrollDown => 65,
        MouseEvent::ScrollLeft => 66,
        MouseEvent::ScrollRight => 67,
    };

    let mut output = vec![0x1b, b'[', b'M'];

    if !utf8_enable {
        let cb = button + mods_bits(mods) + 32;
        let cx = col.checked_add(32)?;
        let cy = row.checked_add(32)?;

        output.push(u8::try_from(cb).ok()?);
        output.push(u8::try_from(cx).ok()?);
        output.push(u8::try_from(cy).ok()?);
    } else {
        if col > 2015 || row > 2015 {
            return None;
        }
        let cb = button + mods_bits(mods);

        encode_utf8_value(cb, &mut output)?;
        encode_utf8_value(col, &mut output)?;
        encode_utf8_value(row, &mut output)?;
    }

    Some(output)
}

pub fn encode(
    event: MouseEvent,
    mods: &gpui::Modifiers,
    col: usize,
    row: usize,
    mode: TermMode,
) -> Option<Vec<u8>> {
    println!("{}", should_report(&event, mode));
    if !should_report(&event, mode) {
        return None;
    }

    if mode.contains(TermMode::SGR_MOUSE) {
        Some(encode_sgr(event, mods, col, row))
    } else if mode.contains(TermMode::UTF8_MOUSE) {
        encode_legacy(event, mods, col, row, true)
    } else {
        encode_legacy(event, mods, col, row, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_encode() {
        let sgr = TermMode::SGR_MOUSE | TermMode::MOUSE_MODE;
        let utf8 = TermMode::UTF8_MOUSE | TermMode::MOUSE_MODE;
        let x10 = TermMode::MOUSE_MODE;
        let mods = gpui::Modifiers::default();
        let ctrl = gpui::Modifiers {
            control: true,
            ..Default::default()
        };

        assert_eq!(
            encode(MouseEvent::Press(MouseButton::Left), &mods, 5, 3, sgr).unwrap(),
            b"\x1b[<0;5;3M"
        );
        assert_eq!(
            encode(MouseEvent::Release(MouseButton::Right), &mods, 5, 3, sgr).unwrap(),
            b"\x1b[<2;5;3m"
        );
        assert_eq!(
            encode(MouseEvent::Move(None), &mods, 5, 3, sgr).unwrap(),
            b"\x1b[<35;5;3M"
        );
        assert_eq!(
            encode(MouseEvent::ScrollUp, &mods, 5, 3, sgr).unwrap(),
            b"\x1b[<64;5;3M"
        );
        assert_eq!(
            encode(MouseEvent::ScrollUp, &ctrl, 5, 3, sgr).unwrap(),
            b"\x1b[<80;5;3M"
        );

        assert_eq!(
            encode(MouseEvent::Press(MouseButton::Left), &mods, 5, 3, x10).unwrap(),
            vec![0x1b, b'[', b'M', 32, 37, 35]
        );
        assert_eq!(
            encode(MouseEvent::Release(MouseButton::Right), &mods, 5, 3, x10).unwrap()[3],
            35
        ); // 3+32

        assert_eq!(
            encode(MouseEvent::Press(MouseButton::Left), &mods, 1025, 3, utf8).unwrap(),
            vec![0x1b, b'[', b'M', 32, 0xD0, 0xA1, 35]
        );
    }

    #[test]
    fn test_encode_edge() {
        let utf8 = TermMode::UTF8_MOUSE | TermMode::MOUSE_MODE;
        let x10 = TermMode::MOUSE_MODE;
        let mods = gpui::Modifiers::default();

        assert!(encode(MouseEvent::Press(MouseButton::Left), &mods, 224, 1, x10).is_none()); // 224 > 223
        assert!(encode(MouseEvent::Press(MouseButton::Left), &mods, 223, 1, x10).is_some()); // 223 ок

        assert!(encode(MouseEvent::Press(MouseButton::Left), &mods, 2015, 1, utf8).is_some()); // 2015
        assert!(encode(MouseEvent::Press(MouseButton::Left), &mods, 2016, 1, utf8).is_none()); // 2016
    }
}
