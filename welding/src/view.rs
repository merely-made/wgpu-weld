use dpi::PhysicalSize;

use crate::surface::PopupRect;

#[derive(Debug, Clone, Copy)]
pub(crate) struct ViewMetrics {
    size: PhysicalSize<u32>,
    scale: f32,
}

impl ViewMetrics {
    pub(crate) fn new(size: PhysicalSize<u32>, scale: f32) -> Self {
        Self {
            size,
            scale: sane_scale(scale),
        }
    }

    pub(crate) fn set_size(&mut self, size: PhysicalSize<u32>) {
        self.size = size;
    }

    pub(crate) fn set_scale(&mut self, scale: f32) {
        self.scale = sane_scale(scale);
    }

    pub(crate) fn size(&self) -> PhysicalSize<u32> {
        self.size
    }

    pub(crate) fn scale(&self) -> f32 {
        self.scale
    }

    pub(crate) fn logical(&self) -> (i32, i32) {
        let w = (self.size.width as f32 / self.scale).round().max(1.0);
        let h = (self.size.height as f32 / self.scale).round().max(1.0);
        (w as i32, h as i32)
    }

    pub(crate) fn point_to_dip(&self, x: i32, y: i32) -> (i32, i32) {
        (
            (x as f32 / self.scale).round() as i32,
            (y as f32 / self.scale).round() as i32,
        )
    }

    pub(crate) fn rect_to_physical(&self, rect: PopupRect) -> PopupRect {
        PopupRect {
            x: (rect.x as f32 * self.scale).round() as i32,
            y: (rect.y as f32 * self.scale).round() as i32,
            width: (rect.width as f32 * self.scale).round() as u32,
            height: (rect.height as f32 * self.scale).round() as u32,
        }
    }
}

fn sane_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(0.25, 8.0)
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unscaled_view_is_reported_as_is() {
        let m = ViewMetrics::new(PhysicalSize::new(1280, 800), 1.0);
        assert_eq!(m.logical(), (1280, 800));
        assert_eq!(m.point_to_dip(640, 400), (640, 400));
    }

    #[test]
    fn hidpi_view_is_reported_in_dip() {
        let m = ViewMetrics::new(PhysicalSize::new(2560, 1600), 2.0);
        assert_eq!(m.logical(), (1280, 800));
        assert_eq!(m.point_to_dip(1280, 800), (640, 400));
        assert_eq!(
            m.rect_to_physical(PopupRect {
                x: 40,
                y: 80,
                width: 200,
                height: 95
            }),
            PopupRect {
                x: 80,
                y: 160,
                width: 400,
                height: 190
            }
        );
    }

    #[test]
    fn fractional_scale_rounds_without_collapsing() {
        let m = ViewMetrics::new(PhysicalSize::new(1920, 1080), 1.5);
        assert_eq!(m.logical(), (1280, 720));
    }

    #[test]
    fn nonsense_scales_are_clamped_not_fatal() {
        assert_eq!(
            ViewMetrics::new(PhysicalSize::new(800, 600), 0.0).scale(),
            0.25
        );
        assert_eq!(
            ViewMetrics::new(PhysicalSize::new(800, 600), -3.0).scale(),
            0.25
        );
        assert_eq!(
            ViewMetrics::new(PhysicalSize::new(800, 600), f32::NAN).scale(),
            1.0
        );
        let m = ViewMetrics::new(PhysicalSize::new(1, 1), 8.0);
        assert_eq!(m.logical(), (1, 1));
    }
}
