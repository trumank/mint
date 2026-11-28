//! Exercise dismissal policy without touching the real application-data journal,
//! and verify native egui modal input handling in a headless context.
use super::{AppdataPopupDismissal, dismiss_appdata_popup};
use std::cell::Cell;

struct Dialog {
    change_open: bool,
    reset_open: bool,
    error: Option<String>,
}

impl Dialog {
    fn change() -> Self {
        Self {
            change_open: true,
            reset_open: false,
            error: None,
        }
    }

    fn dismiss(
        &mut self,
        dismissal: AppdataPopupDismissal,
        cancel: impl FnOnce() -> std::io::Result<()>,
    ) {
        dismiss_appdata_popup(
            dismissal,
            &mut self.change_open,
            &mut self.reset_open,
            &mut self.error,
            cancel,
        );
    }
}

fn change_dismissal(
    pending_move: bool,
    restart_requested: bool,
    recovering: bool,
) -> AppdataPopupDismissal {
    AppdataPopupDismissal::Change {
        pending_move,
        restart_requested,
        recovering,
    }
}

#[test]
fn dismissal_cancels_pending_move_once_and_clears_error() {
    let mut dialog = Dialog::change();
    dialog.error = Some("previous error".into());
    let calls = Cell::new(0);
    dialog.dismiss(change_dismissal(true, false, false), || {
        calls.set(calls.get() + 1);
        Ok(())
    });
    assert_eq!(calls.get(), 1);
    assert!(!dialog.change_open);
    assert!(dialog.error.is_none());
}

#[test]
fn dismissal_without_pending_move_does_not_cancel() {
    let mut dialog = Dialog::change();
    dialog.dismiss(change_dismissal(false, false, false), || {
        panic!("nothing should be cancelled")
    });
    assert!(!dialog.change_open);
}

#[test]
fn restart_dismissal_preserves_pending_move() {
    let mut dialog = Dialog::change();
    dialog.dismiss(change_dismissal(true, true, false), || {
        panic!("restart must preserve the pending move")
    });
    assert!(!dialog.change_open);
}

#[test]
fn recovery_dismissal_never_cancels_transaction() {
    for pending in [false, true] {
        let mut dialog = Dialog::change();
        dialog.dismiss(change_dismissal(pending, false, true), || {
            panic!("recovery must preserve the journal")
        });
        assert!(!dialog.change_open);
    }
}

#[test]
fn cancellation_failure_reopens_dialog_and_reports_error() {
    let mut dialog = Dialog::change();
    dialog.dismiss(change_dismissal(true, false, false), || {
        Err(std::io::Error::other("injected cancellation failure"))
    });
    assert!(dialog.change_open);
    assert_eq!(
        dialog.error.as_deref(),
        Some("injected cancellation failure")
    );
}

#[test]
fn opening_reset_confirmation_does_not_cancel() {
    let mut dialog = Dialog::change();
    dialog.reset_open = true;
    dialog.dismiss(change_dismissal(true, false, false), || {
        panic!("transition to reset must not cancel")
    });
    assert!(!dialog.change_open);
    assert!(dialog.reset_open);
}

#[test]
fn dismissing_reset_returns_to_location_dialog_without_cancelling() {
    let mut dialog = Dialog::change();
    dialog.change_open = false;
    dialog.reset_open = true;
    dialog.dismiss(AppdataPopupDismissal::Reset, || {
        panic!("reset dismissal must not cancel")
    });
    assert!(dialog.change_open);
    assert!(!dialog.reset_open);
}

struct ModalFrame {
    background_button: egui::Rect,
    background_clicked: bool,
    explicit_clicked: bool,
    close_requested: bool,
    close_buttons: [egui::Rect; 3],
}

// A minimal native Modal over a real background button. Warm up its layout
// before sending pointer events because egui hit-tests the previous frame.
fn modal_frame(ctx: &egui::Context, events: Vec<egui::Event>) -> ModalFrame {
    let mut result = None;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            let background = egui::CentralPanel::default()
                .show(ctx, |ui| ui.button("Underlying settings action"))
                .inner;
            let modal = egui::Modal::new(egui::Id::new("appdata_modal_test")).show(ctx, |ui| {
                ui.set_width(260.0);
                ui.label("Change application data location");
                [ui.button("×"), ui.button("Close"), ui.button("Cancel move")]
            });
            let explicit_clicked = modal.inner.iter().any(egui::Response::clicked);
            result = Some(ModalFrame {
                background_button: background.rect,
                background_clicked: background.clicked(),
                explicit_clicked,
                close_requested: explicit_clicked || modal.should_close(),
                close_buttons: modal.inner.each_ref().map(|button| button.rect),
            });
        },
    );
    result.expect("egui rendered a frame")
}

fn warm_modal(ctx: &egui::Context) -> ModalFrame {
    for _ in 0..3 {
        let _ = modal_frame(ctx, Vec::new());
    }
    modal_frame(ctx, Vec::new())
}

fn pointer_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn click(ctx: &egui::Context, pos: egui::Pos2) -> ModalFrame {
    let press = modal_frame(
        ctx,
        vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
    );
    assert!(!press.background_clicked);
    modal_frame(ctx, vec![pointer_button(pos, false)])
}

fn assert_pending_cancelled(frame: &ModalFrame) {
    assert!(frame.close_requested);
    let mut dialog = Dialog::change();
    let called = Cell::new(false);
    dialog.dismiss(change_dismissal(true, false, false), || {
        called.set(true);
        Ok(())
    });
    assert!(called.get());
    assert!(!dialog.change_open);
}

#[test]
fn native_modal_escape_requests_cancellation() {
    let ctx = egui::Context::default();
    assert!(!warm_modal(&ctx).close_requested);
    let frame = modal_frame(
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_pending_cancelled(&frame);
}

#[test]
fn native_modal_backdrop_blocks_settings_and_requests_cancellation() {
    let ctx = egui::Context::default();
    let initial = warm_modal(&ctx);
    let frame = click(&ctx, initial.background_button.center());
    assert!(
        !frame.background_clicked,
        "click leaked through the backdrop"
    );
    assert!(!frame.explicit_clicked);
    assert_pending_cancelled(&frame);
}

#[test]
fn native_modal_explicit_buttons_request_cancellation() {
    for index in 0..3 {
        let ctx = egui::Context::default();
        let initial = warm_modal(&ctx);
        let frame = click(&ctx, initial.close_buttons[index].center());
        assert!(frame.explicit_clicked);
        assert!(!frame.background_clicked);
        assert_pending_cancelled(&frame);
    }
}
