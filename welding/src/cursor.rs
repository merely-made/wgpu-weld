use std::sync::Mutex;

use crate::surface::CursorShape;

#[derive(Debug, Default)]
pub(crate) struct LatestCursor(Mutex<Option<CursorShape>>);

impl LatestCursor {
    pub(crate) fn set(&self, shape: CursorShape) {
        *self.0.lock().unwrap() = Some(shape);
    }

    pub(crate) fn take(&self) -> Option<CursorShape> {
        self.0.lock().unwrap().take()
    }
}

#[cfg(feature = "cef-runtime")]
pub(crate) fn from_cef(type_: cef::CursorType) -> CursorShape {
    use cef::CursorType as C;

    if type_ == C::POINTER {
        CursorShape::Default
    } else if type_ == C::HAND {
        CursorShape::Pointer
    } else if type_ == C::IBEAM || type_ == C::VERTICALTEXT {
        CursorShape::Text
    } else if type_ == C::CROSS || type_ == C::CELL {
        CursorShape::Crosshair
    } else if type_ == C::WAIT {
        CursorShape::Wait
    } else if type_ == C::PROGRESS {
        CursorShape::Progress
    } else if type_ == C::HELP {
        CursorShape::Help
    } else if type_ == C::MOVE || type_ == C::MIDDLEPANNING {
        CursorShape::Move
    } else if type_ == C::NOTALLOWED || type_ == C::NODROP || type_ == C::DND_NONE {
        CursorShape::NotAllowed
    } else if type_ == C::ZOOMIN {
        CursorShape::ZoomIn
    } else if type_ == C::ZOOMOUT {
        CursorShape::ZoomOut
    } else if type_ == C::GRAB {
        CursorShape::Grab
    } else if type_ == C::GRABBING {
        CursorShape::Grabbing
    } else if type_ == C::NORTHSOUTHRESIZE
        || type_ == C::NORTHRESIZE
        || type_ == C::SOUTHRESIZE
        || type_ == C::ROWRESIZE
    {
        CursorShape::ResizeNs
    } else if type_ == C::EASTWESTRESIZE
        || type_ == C::EASTRESIZE
        || type_ == C::WESTRESIZE
        || type_ == C::COLUMNRESIZE
    {
        CursorShape::ResizeEw
    } else if type_ == C::NORTHEASTSOUTHWESTRESIZE
        || type_ == C::NORTHEASTRESIZE
        || type_ == C::SOUTHWESTRESIZE
    {
        CursorShape::ResizeNeSw
    } else if type_ == C::NORTHWESTSOUTHEASTRESIZE
        || type_ == C::NORTHWESTRESIZE
        || type_ == C::SOUTHEASTRESIZE
    {
        CursorShape::ResizeNwSe
    } else if type_ == C::NONE {
        CursorShape::Custom("none".into())
    } else {
        CursorShape::Custom("cef-other".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_cursor_yields_once_per_change() {
        let c = LatestCursor::default();
        assert_eq!(c.take(), None);
        c.set(CursorShape::Text);
        assert_eq!(c.take(), Some(CursorShape::Text));
        assert_eq!(c.take(), None, "a shape should only be reported once");
    }

    #[cfg(feature = "cef-runtime")]
    #[test]
    fn the_crossed_pointer_names_map_the_right_way_round() {
        assert_eq!(from_cef(cef::CursorType::POINTER), CursorShape::Default);
        assert_eq!(from_cef(cef::CursorType::HAND), CursorShape::Pointer);
        assert_eq!(from_cef(cef::CursorType::IBEAM), CursorShape::Text);
    }
}
