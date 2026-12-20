use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

use crate::surface::PopupRect;

#[derive(Debug, Default)]
pub(crate) struct PopupState {
    visible: AtomicBool,
    rect: Mutex<PopupRect>,
}

impl PopupState {
    pub(crate) fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::Release);
    }

    pub(crate) fn set_rect(&self, rect: PopupRect) {
        *self.rect.lock().unwrap() = rect;
    }

    pub(crate) fn is_visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }

    pub(crate) fn rect_if_visible(&self) -> Option<PopupRect> {
        if !self.is_visible() {
            return None;
        }
        let rect = *self.rect.lock().unwrap();
        (rect.width > 0 && rect.height > 0).then_some(rect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_popup_has_no_placement() {
        let state = PopupState::default();
        state.set_rect(PopupRect {
            x: 10,
            y: 20,
            width: 100,
            height: 50,
        });
        assert_eq!(state.rect_if_visible(), None);

        state.set_visible(true);
        assert_eq!(
            state.rect_if_visible(),
            Some(PopupRect {
                x: 10,
                y: 20,
                width: 100,
                height: 50
            })
        );

        state.set_visible(false);
        assert_eq!(state.rect_if_visible(), None);
    }

    #[test]
    fn visible_but_unsized_popup_has_no_placement() {
        let state = PopupState::default();
        state.set_visible(true);
        assert_eq!(state.rect_if_visible(), None);
    }
}
