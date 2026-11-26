use gpui_kit::{Keystroke, Modifiers};
use pulpo_server::screen::{Modes, MouseMode};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MouseKind {
    Down,
    Up,
    Drag,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    None,
}

#[derive(Debug, PartialEq)]
pub enum Wheel {
    Bytes(Vec<u8>),
    Scroll(i32),
}

pub fn key(keystroke: &Keystroke, modes: &Modes) -> Option<Vec<u8>> {
    let Modifiers { shift, alt, control: ctrl, platform, .. } = keystroke.modifiers;
    if platform {
        return None;
    }
    // xterm modifier parameter for special keys: 1 + shift + 2*alt + 4*ctrl.
    let m = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let esc = if alt { "\x1b" } else { "" };
    let cursor = |c: char| match (m, modes.app_cursor) {
        (1, false) => format!("\x1b[{c}"),
        (1, true) => format!("\x1bO{c}"),
        _ => format!("\x1b[1;{m}{c}"),
    };
    let tilde = |n: u8| if m > 1 { format!("\x1b[{n};{m}~") } else { format!("\x1b[{n}~") };

    let name = keystroke.key.as_str();
    let seq = match name {
        "enter" if shift => "\x1b\r".into(),
        "enter" => format!("{esc}\r"),
        "tab" if shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "backspace" => format!("{esc}\x7f"),
        "escape" => "\x1b".into(),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "f1" | "f2" | "f3" | "f4" => format!("\x1bO{}", (b'P' + name.as_bytes()[1] - b'1') as char),
        "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => {
            tilde([15, 17, 18, 19, 20, 21, 23, 24][name[1..].parse::<usize>().ok()? - 5])
        }
        _ => {
            if !ctrl && !alt {
                return keystroke.key_char.as_ref().map(|text| text.clone().into_bytes());
            }
            let base = if name == "space" { ' ' } else { single_char(name)? };
            if ctrl {
                return Some([esc.as_bytes(), &[control_byte(base)?]].concat());
            }
            if shift && !base.is_ascii_alphabetic() {
                return keystroke.key_char.as_ref().map(|text| format!("\x1b{text}").into_bytes());
            }
            return Some(format!("\x1b{}", if shift { base.to_ascii_uppercase() } else { base }).into_bytes());
        }
    };
    Some(seq.into_bytes())
}

fn single_char(name: &str) -> Option<char> {
    let mut chars = name.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn control_byte(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        ' ' | '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

pub fn paste(text: &str, modes: &Modes) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if !modes.bracketed_paste {
        return text.into_bytes();
    }
    format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
}

pub fn mouse(kind: MouseKind, button: Button, col: u16, row: u16, mods: Modifiers, modes: &Modes) -> Option<Vec<u8>> {
    let wanted = match modes.mouse {
        MouseMode::None => false,
        MouseMode::Click => matches!(kind, MouseKind::Down | MouseKind::Up),
        MouseMode::Drag => kind != MouseKind::Move,
        MouseMode::Motion => true,
    };
    if !wanted {
        return None;
    }
    let base = match button {
        Button::Left => 0,
        Button::Middle => 1,
        Button::Right => 2,
        Button::None => 3,
    };
    let motion = if matches!(kind, MouseKind::Drag | MouseKind::Move) { 32 } else { 0 };
    report(base + motion, kind == MouseKind::Up, col, row, mods, modes)
}

pub fn wheel(lines: i32, col: u16, row: u16, modes: &Modes) -> Wheel {
    let count = lines.unsigned_abs() as usize;
    let up = lines > 0;
    if modes.mouse != MouseMode::None {
        let one = report(if up { 64 } else { 65 }, false, col, row, Modifiers::default(), modes).unwrap_or_default();
        return Wheel::Bytes(one.repeat(count));
    }
    if modes.alt_screen && modes.alternate_scroll {
        let letter = if up { 'A' } else { 'B' };
        let one = if modes.app_cursor { format!("\x1bO{letter}") } else { format!("\x1b[{letter}") };
        return Wheel::Bytes(one.repeat(count).into_bytes());
    }
    Wheel::Scroll(lines)
}

fn report(mut code: u8, release: bool, col: u16, row: u16, mods: Modifiers, modes: &Modes) -> Option<Vec<u8>> {
    for (held, bit) in [(mods.shift, 4), (mods.alt, 8), (mods.control, 16)] {
        if held {
            code += bit;
        }
    }
    let (col, row) = (u32::from(col) + 1, u32::from(row) + 1);
    if modes.sgr_mouse {
        return Some(format!("\x1b[<{code};{col};{row}{}", if release { 'm' } else { 'M' }).into_bytes());
    }
    // The older encodings send a release as button 3 and each value + 32.
    let code = if release { 3 + (code & !3) } else { code };
    let mut out = b"\x1b[M".to_vec();
    for value in [u32::from(code), col, row] {
        let value = value + 32;
        if modes.utf8_mouse {
            out.extend(char::from_u32(value)?.to_string().bytes());
        } else {
            out.push(u8::try_from(value).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ks(source: &'static str) -> Keystroke {
        Keystroke::parse(source).unwrap().with_simulated_ime()
    }

    fn k(source: &'static str) -> Option<Vec<u8>> {
        key(&ks(source), &Modes::default())
    }

    fn bytes(s: &str) -> Option<Vec<u8>> {
        Some(s.as_bytes().to_vec())
    }

    fn app() -> Modes {
        Modes { app_cursor: true, ..Default::default() }
    }

    fn reporting(mouse: MouseMode, sgr: bool) -> Modes {
        Modes { mouse, sgr_mouse: sgr, ..Default::default() }
    }

    fn click(m: &Modes, kind: MouseKind, button: Button, col: u16, row: u16) -> Option<Vec<u8>> {
        mouse(kind, button, col, row, Modifiers::default(), m)
    }

    #[test]
    fn printable_and_control_keys() {
        assert_eq!(k("a"), bytes("a"));
        assert_eq!(k("shift-a"), bytes("A"));
        let bang = Keystroke { modifiers: Modifiers { shift: true, ..Default::default() }, key: "1".into(), key_char: Some("!".into()) };
        assert_eq!(key(&bang, &Modes::default()), bytes("!"));
        assert_eq!(k("space"), bytes(" "));
        assert_eq!(k("ctrl-c"), Some(vec![3]));
        assert_eq!(k("ctrl-shift-a"), Some(vec![1]));
        assert_eq!(k("ctrl-space"), Some(vec![0]));
        assert_eq!(k("ctrl-["), Some(vec![0x1b]));
        assert_eq!(k("ctrl-\\"), Some(vec![0x1c]));
        assert_eq!(k("ctrl-]"), Some(vec![0x1d]));
        assert_eq!(k("ctrl-_"), Some(vec![0x1f]));
        assert_eq!(k("ctrl-/"), Some(vec![0x1f]));
        assert_eq!(k("ctrl-?"), Some(vec![0x7f]));
        assert_eq!(k("ctrl-alt-c"), Some(vec![0x1b, 3]));
        assert_eq!(k("ctrl-;"), None);
    }

    #[test]
    fn option_is_meta() {
        assert_eq!(k("alt-b"), bytes("\x1bb"));
        assert_eq!(k("alt-shift-b"), bytes("\x1bB"));
        let option_b = Keystroke {
            modifiers: Modifiers { alt: true, ..Default::default() },
            key: "b".into(),
            key_char: Some("∫".into()),
        };
        assert_eq!(key(&option_b, &Modes::default()), bytes("\x1bb"));
        let option_bang = Keystroke { modifiers: Modifiers { alt: true, shift: true, ..Default::default() }, key: "1".into(), key_char: Some("!".into()) };
        assert_eq!(key(&option_bang, &Modes::default()), bytes("\x1b!"));
        assert_eq!(k("alt-backspace"), bytes("\x1b\x7f"));
        assert_eq!(k("alt-enter"), bytes("\x1b\r"));
    }

    #[test]
    fn typed_text_passes_through_as_utf8() {
        assert_eq!(k("é"), bytes("é"));
        assert_eq!(k("😀"), bytes("😀"));
        let ime = Keystroke { modifiers: Modifiers::default(), key: "日本".into(), key_char: Some("日本".into()) };
        assert_eq!(key(&ime, &Modes::default()), bytes("日本"));
    }

    #[test]
    fn command_combinations_are_app_shortcuts() {
        assert_eq!(k("cmd-c"), None);
        assert_eq!(k("cmd-up"), None);
        assert_eq!(k("cmd-shift-enter"), None);
    }

    #[test]
    fn whitespace_and_editing_keys() {
        assert_eq!(k("enter"), bytes("\r"));
        assert_eq!(k("shift-enter"), bytes("\x1b\r"));
        assert_eq!(k("tab"), bytes("\t"));
        assert_eq!(k("shift-tab"), bytes("\x1b[Z"));
        assert_eq!(k("backspace"), bytes("\x7f"));
        assert_eq!(k("escape"), bytes("\x1b"));
    }

    #[test]
    fn cursor_keys() {
        assert_eq!(key(&ks("up"), &Modes::default()), bytes("\x1b[A"));
        assert_eq!(key(&ks("down"), &Modes::default()), bytes("\x1b[B"));
        assert_eq!(key(&ks("right"), &Modes::default()), bytes("\x1b[C"));
        assert_eq!(key(&ks("left"), &Modes::default()), bytes("\x1b[D"));
        assert_eq!(k("home"), bytes("\x1b[H"));
        assert_eq!(k("end"), bytes("\x1b[F"));
        assert_eq!(key(&ks("up"), &app()), bytes("\x1bOA"));
        assert_eq!(key(&ks("home"), &app()), bytes("\x1bOH"));
        assert_eq!(k("shift-up"), bytes("\x1b[1;2A"));
        assert_eq!(k("alt-left"), bytes("\x1b[1;3D"));
        assert_eq!(k("ctrl-right"), bytes("\x1b[1;5C"));
        assert_eq!(k("ctrl-shift-alt-end"), bytes("\x1b[1;8F"));
        assert_eq!(key(&ks("shift-up"), &app()), bytes("\x1b[1;2A"));
    }

    #[test]
    fn tilde_and_function_keys() {
        assert_eq!(k("insert"), bytes("\x1b[2~"));
        assert_eq!(k("delete"), bytes("\x1b[3~"));
        assert_eq!(k("pageup"), bytes("\x1b[5~"));
        assert_eq!(k("pagedown"), bytes("\x1b[6~"));
        assert_eq!(k("shift-delete"), bytes("\x1b[3;2~"));
        let expected = ["\x1bOP", "\x1bOQ", "\x1bOR", "\x1bOS", "\x1b[15~", "\x1b[17~", "\x1b[18~", "\x1b[19~", "\x1b[20~", "\x1b[21~", "\x1b[23~", "\x1b[24~"];
        let names = ["f1", "f2", "f3", "f4", "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12"];
        for (name, seq) in names.iter().zip(expected) {
            assert_eq!(key(&Keystroke::parse(name).unwrap(), &Modes::default()), bytes(seq), "{name}");
        }
        assert_eq!(k("f13"), None);
    }

    #[test]
    fn pastes_with_and_without_brackets() {
        let bracketed = Modes { bracketed_paste: true, ..Default::default() };
        assert_eq!(paste("a\nb", &bracketed), b"\x1b[200~a\rb\x1b[201~".to_vec());
        assert_eq!(paste("a\r\nb", &bracketed), b"\x1b[200~a\rb\x1b[201~".to_vec());
        assert_eq!(paste("a\x1b[201~b", &bracketed), b"\x1b[200~a[201~b\x1b[201~".to_vec());
        assert_eq!(paste("a\nb", &Modes::default()), b"a\rb".to_vec());
    }

    #[test]
    fn mouse_sgr() {
        let m = reporting(MouseMode::Click, true);
        assert_eq!(click(&m, MouseKind::Down, Button::Left, 4, 2), bytes("\x1b[<0;5;3M"));
        assert_eq!(click(&m, MouseKind::Up, Button::Left, 4, 2), bytes("\x1b[<0;5;3m"));
        assert_eq!(click(&m, MouseKind::Down, Button::Middle, 0, 0), bytes("\x1b[<1;1;1M"));
        assert_eq!(click(&m, MouseKind::Down, Button::Right, 0, 0), bytes("\x1b[<2;1;1M"));
        let mods = Modifiers { shift: true, alt: true, control: true, ..Default::default() };
        assert_eq!(mouse(MouseKind::Down, Button::Left, 0, 0, mods, &m), bytes("\x1b[<28;1;1M"));
        assert_eq!(click(&m, MouseKind::Down, Button::Left, 1000, 500), bytes("\x1b[<0;1001;501M"));
    }

    #[test]
    fn mouse_modes_filter_events() {
        let none = reporting(MouseMode::None, true);
        assert_eq!(click(&none, MouseKind::Down, Button::Left, 0, 0), None);
        let c = reporting(MouseMode::Click, true);
        assert_eq!(click(&c, MouseKind::Drag, Button::Left, 0, 0), None);
        assert_eq!(click(&c, MouseKind::Move, Button::None, 0, 0), None);
        let d = reporting(MouseMode::Drag, true);
        assert_eq!(click(&d, MouseKind::Drag, Button::Left, 1, 1), bytes("\x1b[<32;2;2M"));
        assert_eq!(click(&d, MouseKind::Move, Button::None, 0, 0), None);
        let any = reporting(MouseMode::Motion, true);
        assert_eq!(click(&any, MouseKind::Move, Button::None, 1, 1), bytes("\x1b[<35;2;2M"));
    }

    #[test]
    fn mouse_legacy_and_utf8() {
        let m = reporting(MouseMode::Click, false);
        assert_eq!(click(&m, MouseKind::Down, Button::Left, 0, 0), Some(vec![0x1b, b'[', b'M', 32, 33, 33]));
        assert_eq!(click(&m, MouseKind::Up, Button::Right, 0, 0), Some(vec![0x1b, b'[', b'M', 35, 33, 33]));
        assert_eq!(click(&m, MouseKind::Down, Button::Left, 222, 0), Some(vec![0x1b, b'[', b'M', 32, 255, 33]));
        assert_eq!(click(&m, MouseKind::Down, Button::Left, 223, 0), None);
        let utf8 = Modes { utf8_mouse: true, ..m };
        assert_eq!(click(&utf8, MouseKind::Down, Button::Left, 300, 0), bytes("\x1b[M \u{14d}!"));
    }

    #[test]
    fn wheel_reports_scrolls_or_sends_arrows() {
        let m = reporting(MouseMode::Click, true);
        assert_eq!(wheel(1, 9, 4, &m), Wheel::Bytes(b"\x1b[<64;10;5M".to_vec()));
        assert_eq!(wheel(-2, 9, 4, &m), Wheel::Bytes(b"\x1b[<65;10;5M\x1b[<65;10;5M".to_vec()));
        let alt = Modes { alt_screen: true, alternate_scroll: true, ..Default::default() };
        assert_eq!(wheel(2, 0, 0, &alt), Wheel::Bytes(b"\x1b[A\x1b[A".to_vec()));
        assert_eq!(wheel(-1, 0, 0, &alt), Wheel::Bytes(b"\x1b[B".to_vec()));
        let alt_app = Modes { app_cursor: true, ..alt };
        assert_eq!(wheel(1, 0, 0, &alt_app), Wheel::Bytes(b"\x1bOA".to_vec()));
        assert_eq!(wheel(3, 0, 0, &Modes::default()), Wheel::Scroll(3));
        assert_eq!(wheel(-3, 0, 0, &Modes { alternate_scroll: true, ..Default::default() }), Wheel::Scroll(-3));
        assert_eq!(wheel(3, 0, 0, &Modes { alt_screen: true, ..Default::default() }), Wheel::Scroll(3));
        let both = Modes { mouse: MouseMode::Click, sgr_mouse: true, ..alt };
        assert_eq!(wheel(1, 0, 0, &both), Wheel::Bytes(b"\x1b[<64;1;1M".to_vec()));
    }
}
