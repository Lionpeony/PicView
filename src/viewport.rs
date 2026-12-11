//! 视口变换：图像坐标 <-> 屏幕坐标。
//! 独立成纯函数，方便单测（不依赖 egui 运行时）。

/// 视口状态。zoom 单位：屏幕 point / 图像像素；offset 单位：相对画布左上角的屏幕 point。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub zoom: f32,
    pub offset: (f32, f32),
}

/// 以光标为锚点缩放：缩放后光标下的图像点仍在光标位置。
///
/// 变换：screen = origin + offset + world * zoom
/// 因此 world = (cursor - origin - offset) / zoom，解出新 offset 即可。
pub fn zoom_about(
    cursor: (f32, f32),
    origin: (f32, f32),
    view: View,
    factor: f32,
    limits: (f32, f32),
) -> View {
    let (cx, cy) = cursor;
    let (ox, oy) = origin;
    let wx = (cx - ox - view.offset.0) / view.zoom;
    let wy = (cy - oy - view.offset.1) / view.zoom;
    let zoom = (view.zoom * factor).clamp(limits.0, limits.1);
    View {
        zoom,
        offset: (cx - ox - wx * zoom, cy - oy - wy * zoom),
    }
}

/// 适应窗口：等比缩放到画布内（留 `margin` 比例边距），并居中。
pub fn fit_view(
    canvas: (f32, f32),
    image: (f32, f32),
    limits: (f32, f32),
    margin: f32,
) -> View {
    let zoom = (canvas.0 * margin / image.0)
        .min(canvas.1 * margin / image.1)
        .clamp(limits.0, limits.1);
    let offset = (
        (canvas.0 - image.0 * zoom) / 2.0,
        (canvas.1 - image.1 * zoom) / 2.0,
    );
    View { zoom, offset }
}

/// 1:1 居中：一个图像像素对应一个设备像素（pixels_per_point = 每 point 的像素数）。
pub fn one_to_one(
    canvas: (f32, f32),
    image: (f32, f32),
    pixels_per_point: f32,
    limits: (f32, f32),
) -> View {
    let zoom = (1.0 / pixels_per_point).clamp(limits.0, limits.1);
    let offset = (
        (canvas.0 - image.0 * zoom) / 2.0,
        (canvas.1 - image.1 * zoom) / 2.0,
    );
    View { zoom, offset }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen_of(view: View, origin: (f32, f32), world: (f32, f32)) -> (f32, f32) {
        (
            origin.0 + view.offset.0 + world.0 * view.zoom,
            origin.1 + view.offset.1 + world.1 * view.zoom,
        )
    }

    #[test]
    fn zoom_about_keeps_point_under_cursor() {
        let (origin, cursor) = ((100.0, 50.0), (420.0, 300.0));
        let view = View { zoom: 1.5, offset: (30.0, -20.0) };
        let world = (
            (cursor.0 - origin.0 - view.offset.0) / view.zoom,
            (cursor.1 - origin.1 - view.offset.1) / view.zoom,
        );
        for factor in [0.8_f32, 1.25, 4.0, 0.2] {
            let next = zoom_about(cursor, origin, view, factor, (0.01, 32.0));
            let (sx, sy) = screen_of(next, origin, world);
            assert!((sx - cursor.0).abs() < 0.01, "x {sx} != {}", cursor.0);
            assert!((sy - cursor.1).abs() < 0.01, "y {sy} != {}", cursor.1);
        }
    }

    #[test]
    fn zoom_about_clamps_to_limits() {
        let view = View { zoom: 1.0, offset: (0.0, 0.0) };
        let (min, max) = (0.1, 8.0);
        let big = zoom_about((0.0, 0.0), (0.0, 0.0), view, 1000.0, (min, max));
        let small = zoom_about((0.0, 0.0), (0.0, 0.0), view, 0.0001, (min, max));
        assert_eq!(big.zoom, max);
        assert_eq!(small.zoom, min);
    }

    #[test]
    fn fit_view_centers_and_fits_canvas() {
        let v = fit_view((800.0, 600.0), (4000.0, 3000.0), (0.01, 32.0), 0.96);
        assert!(4000.0 * v.zoom <= 800.0 + 0.001);
        assert!(3000.0 * v.zoom <= 600.0 + 0.001);
        // 居中：左右/上下边距相等
        assert!((v.offset.0 - (800.0 - 4000.0 * v.zoom) / 2.0).abs() < 0.001);
        assert!((v.offset.1 - (600.0 - 3000.0 * v.zoom) / 2.0).abs() < 0.001);
    }

    #[test]
    fn one_to_one_maps_pixel_to_device_pixel() {
        let v = one_to_one((800.0, 600.0), (1200.0, 900.0), 1.5, (0.01, 32.0));
        // 每图像像素占 1/1.5 point，即在 1.5x DPI 下正好一个设备像素
        assert!((v.zoom * 1.5 - 1.0).abs() < 1e-5);
    }
}
