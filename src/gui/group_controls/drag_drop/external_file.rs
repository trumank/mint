//! One cursor sample per frame for external OS file drags.
use eframe::egui;

#[derive(Clone, Copy, Default)]
pub(in crate::gui) struct ExternalFileDrag {
    pub(in crate::gui) hovering: bool,
    pub(in crate::gui) dropping: bool,
    pub(in crate::gui) pointer: Option<egui::Pos2>,
}

impl ExternalFileDrag {
    pub(in crate::gui) fn contains(self, ui: &egui::Ui, rect: egui::Rect) -> bool {
        if !self.hovering && !self.dropping {
            return false;
        }
        let Some(pointer) = self.pointer else {
            return false;
        };
        let rect = ui.clip_rect().intersect(rect);
        let rect = if let Some(transform) = ui.ctx().layer_transform_to_global(ui.layer_id()) {
            transform * rect
        } else {
            rect
        };
        visible_hit(rect, pointer) && ui.ctx().layer_id_at(pointer) == Some(ui.layer_id())
    }
}

fn visible_hit(rect: egui::Rect, pointer: egui::Pos2) -> bool {
    rect.is_positive() && rect.contains(pointer)
}

fn drag_flags(raw: &egui::RawInput) -> (bool, bool) {
    let dropping = !raw.dropped_files.is_empty();
    // DroppedFile clears hovered_files. Still sample the final drop frame.
    (!dropping && !raw.hovered_files.is_empty(), dropping)
}

fn sample_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new("mintfixed-external-file-drag").with(ctx.viewport_id())
}

pub(in crate::gui) fn update_external_file_drag(ctx: &egui::Context, frame: &eframe::Frame) {
    let (hovering, dropping) = ctx.input(|i| drag_flags(&i.raw));
    let pointer = if hovering || dropping {
        native_pointer(ctx, frame)
    } else {
        None
    };
    let sample = ExternalFileDrag {
        hovering,
        dropping,
        pointer,
    };
    let id = sample_id(ctx);
    ctx.data_mut(|data| data.insert_temp(id, sample));
    if hovering {
        // Winit's Windows and X11 file drags do not emit cursor movement.
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

pub(in crate::gui) fn external_file_drag(ctx: &egui::Context) -> ExternalFileDrag {
    let id = sample_id(ctx);
    ctx.data(|data| data.get_temp::<ExternalFileDrag>(id).unwrap_or_default())
}

#[cfg(target_os = "windows")]
fn native_pointer(ctx: &egui::Context, frame: &eframe::Frame) -> Option<egui::Pos2> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn ScreenToClient(window: isize, point: *mut Point) -> i32;
    }
    // Use the receiving window, not GetActiveWindow: Explorer may have focus.
    let window_handle = frame.window_handle().ok()?;
    let RawWindowHandle::Win32(handle) = window_handle.as_raw() else {
        return None;
    };
    let mut point = Point { x: 0, y: 0 };
    // SAFETY: a live window handle and a writable POINT are provided.
    let ok = unsafe {
        GetCursorPos(&mut point) != 0 && ScreenToClient(handle.hwnd.get(), &mut point) != 0
    };
    if !ok {
        return None;
    }
    let scale = ctx.pixels_per_point().max(0.01);
    Some(egui::pos2(point.x as f32 / scale, point.y as f32 / scale))
}

#[cfg(target_os = "linux")]
fn native_pointer(ctx: &egui::Context, frame: &eframe::Frame) -> Option<egui::Pos2> {
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

    let window_handle = frame.window_handle().ok()?;
    match window_handle.as_raw() {
        RawWindowHandle::Xlib(window) => {
            let display_handle = frame.display_handle().ok()?;
            let RawDisplayHandle::Xlib(display) = display_handle.as_raw() else {
                return None;
            };
            let display = display.display?;
            // Reuse Winit's live Xlib connection. X11 and XWayland expose the same handles.
            // Cache the dynamically loaded functions, not the borrowed display pointer.
            thread_local! {
                static XLIB: Option<x11_dl::xlib::Xlib> = x11_dl::xlib::Xlib::open().ok();
            }
            XLIB.with(|xlib| {
                let xlib = xlib.as_ref()?;
                let (mut root, mut child) = (0, 0);
                let (mut root_x, mut root_y, mut x, mut y) = (0, 0, 0, 0);
                let mut mask = 0;
                // SAFETY: the display and window handles belong to the live frame;
                // all output pointers are valid for this synchronous query on the UI thread.
                let same_screen = unsafe {
                    (xlib.XQueryPointer)(
                        display.as_ptr().cast(),
                        window.window,
                        &mut root,
                        &mut child,
                        &mut root_x,
                        &mut root_y,
                        &mut x,
                        &mut y,
                        &mut mask,
                    )
                };
                // Never substitute stale egui coordinates when an X11 query fails.
                x11_pointer_to_points(same_screen != 0, x, y, ctx.pixels_per_point())
            })
        }
        // Native Wayland does not permit global pointer queries. Winit 0.30
        // also does not deliver Wayland file drops; retain the event-based fallback.
        _ => ctx.input(|i| i.pointer.interact_pos()),
    }
}

#[cfg(any(target_os = "linux", test))]
fn x11_pointer_to_points(same_screen: bool, x: i32, y: i32, scale: f32) -> Option<egui::Pos2> {
    if !same_screen || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    Some(egui::pos2(x as f32 / scale, y as f32 / scale))
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn native_pointer(ctx: &egui::Context, _frame: &eframe::Frame) -> Option<egui::Pos2> {
    ctx.input(|i| i.pointer.interact_pos())
}

#[cfg(test)]
mod external_file_drag_tests {
    use super::*;

    #[test]
    fn drop_is_active_even_after_hover_is_cleared() {
        let mut raw = egui::RawInput::default();
        assert_eq!(drag_flags(&raw), (false, false));
        raw.hovered_files.push(egui::HoveredFile::default());
        assert_eq!(drag_flags(&raw), (true, false));
        raw.hovered_files.clear();
        raw.dropped_files.push(egui::DroppedFile::default());
        assert_eq!(drag_flags(&raw), (false, true));
        raw.dropped_files.clear();
        assert_eq!(drag_flags(&raw), (false, false));
    }

    #[test]
    fn drop_takes_precedence_over_hover() {
        let mut raw = egui::RawInput::default();
        raw.hovered_files.push(egui::HoveredFile::default());
        raw.dropped_files.push(egui::DroppedFile::default());
        assert_eq!(drag_flags(&raw), (false, true));
    }

    #[test]
    fn x11_pointer_uses_window_relative_physical_pixels() {
        assert_eq!(
            x11_pointer_to_points(true, 300, 150, 1.5),
            Some(egui::pos2(200.0, 100.0))
        );
        assert_eq!(
            x11_pointer_to_points(true, -20, 40, 2.0),
            Some(egui::pos2(-10.0, 20.0))
        );
    }

    #[test]
    fn x11_pointer_rejects_failed_query_or_invalid_scale() {
        assert_eq!(x11_pointer_to_points(false, 300, 150, 1.5), None);
        assert_eq!(x11_pointer_to_points(true, 300, 150, 0.0), None);
        assert_eq!(x11_pointer_to_points(true, 300, 150, f32::NAN), None);
    }

    #[test]
    fn clipped_or_offscreen_groups_cannot_receive_drop() {
        let row = egui::Rect::from_min_max(egui::pos2(0.0, 10.0), egui::pos2(100.0, 30.0));
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(100.0, 80.0));
        let visible = row.intersect(clip);
        assert!(visible_hit(visible, egui::pos2(50.0, 25.0)));
        assert!(!visible_hit(visible, egui::pos2(50.0, 15.0)));
        assert!(!visible_hit(visible, egui::pos2(110.0, 25.0)));
        assert!(!visible_hit(egui::Rect::NOTHING, egui::pos2(50.0, 25.0)));
    }
}
