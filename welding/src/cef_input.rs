use crate::surface::{
    EventModifiers, FocusReason, KeyEventKind, KeyboardInput, MouseAction, MouseButton, MouseInput,
};
use cef::ImplBrowserHost;

const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;
const EVENTFLAG_ALT_DOWN: u32 = 1 << 3;
const EVENTFLAG_LEFT_MOUSE_BUTTON: u32 = 1 << 4;
const EVENTFLAG_MIDDLE_MOUSE_BUTTON: u32 = 1 << 5;
const EVENTFLAG_RIGHT_MOUSE_BUTTON: u32 = 1 << 6;
const EVENTFLAG_COMMAND_DOWN: u32 = 1 << 7;

fn modifiers(m: EventModifiers) -> u32 {
    let mut f = 0u32;
    if m.shift {
        f |= EVENTFLAG_SHIFT_DOWN;
    }
    if m.control {
        f |= EVENTFLAG_CONTROL_DOWN;
    }
    if m.alt {
        f |= EVENTFLAG_ALT_DOWN;
    }
    if m.left_button {
        f |= EVENTFLAG_LEFT_MOUSE_BUTTON;
    }
    if m.middle_button {
        f |= EVENTFLAG_MIDDLE_MOUSE_BUTTON;
    }
    if m.right_button {
        f |= EVENTFLAG_RIGHT_MOUSE_BUTTON;
    }
    if m.meta {
        f |= EVENTFLAG_COMMAND_DOWN;
    }
    f
}

pub fn send_mouse(host: &cef::BrowserHost, ev: &MouseInput) {
    let cef_ev = cef::MouseEvent {
        x: ev.x,
        y: ev.y,
        modifiers: modifiers(ev.modifiers),
    };
    match ev.action {
        MouseAction::Pressed => {
            host.send_mouse_click_event(Some(&cef_ev), cef_button(ev.button), 0, 1);
        },
        MouseAction::Released => {
            host.send_mouse_click_event(Some(&cef_ev), cef_button(ev.button), 1, 1);
        },
        MouseAction::Moved => {
            host.send_mouse_move_event(Some(&cef_ev), 0);
        },
        MouseAction::WheelScrolled { delta_x, delta_y } => {
            host.send_mouse_wheel_event(Some(&cef_ev), delta_x, delta_y);
        },
    }
}

#[rustfmt::skip]
fn cef_button(b: MouseButton) -> cef::MouseButtonType {
    match b {
        MouseButton::Left   => cef::MouseButtonType::LEFT,
        MouseButton::Middle => cef::MouseButtonType::MIDDLE,
        MouseButton::Right  => cef::MouseButtonType::RIGHT,
    }
}

#[rustfmt::skip]
pub fn send_key(host: &cef::BrowserHost, ev: &KeyboardInput) {
    let type_ = match ev.kind {
        KeyEventKind::RawKeyDown => cef::KeyEventType::RAWKEYDOWN,
        KeyEventKind::KeyDown    => cef::KeyEventType::KEYDOWN,
        KeyEventKind::KeyUp      => cef::KeyEventType::KEYUP,
        KeyEventKind::Char       => cef::KeyEventType::CHAR,
    };
    let ch = ev.character.map(|c| c as u16).unwrap_or(0);
    let cef_ev = cef::KeyEvent {
        type_,
        modifiers: modifiers(ev.modifiers),
        windows_key_code: ev.windows_key_code,
        native_key_code: ev.native_key_code,
        character: ch,
        unmodified_character: ch,
        ..cef::KeyEvent::default()
    };
    host.send_key_event(Some(&cef_ev));
}

pub fn set_focus(host: &cef::BrowserHost, _reason: FocusReason) {
    host.set_focus(1);
}

pub fn html_data_url(html: &str) -> String {
    use base64::Engine as _;
    format!(
        "data:text/html;charset=utf-8;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(html)
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn inline_html_survives_url_syntax_and_non_ascii() {
        assert_eq!(
            super::html_data_url("<p>#%é</p>"),
            "data:text/html;charset=utf-8;base64,PHA+IyXDqTwvcD4="
        );
    }
}
