//! Modular Slint UI callback wiring split by workspace area.

mod coach_lab;
mod persona;
mod stage_studio;
mod system_modals;
mod topbar;

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use super::flush_window_ops;
use super::state::StudioController;
use super::{FocusBus, MainWindow};

/// Pre-mutation text-input focus policy applied outside `RefCell<StudioController>` borrows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPolicy {
    /// Leave active inline text inputs untouched.
    Keep,
    /// Commit active inline text inputs if any are focused.
    Commit,
    /// Unconditionally commit active inline text inputs and refocus shortcuts.
    CommitAlways,
    /// Cancel active inline text inputs if any are focused.
    Cancel,
    /// Unconditionally cancel active inline text inputs and refocus shortcuts.
    CancelAlways,
}

/// Executes a controller mutation inside a scoped `RefCell::borrow_mut()`, commits dirty
/// UI/optical/snapshot/save flags via `StudioController::commit()`, and flushes queued
/// `WindowOps` (`resize_logical`, `focus`, `show`/`hide`, HUD) OUTSIDE the borrow.
pub(crate) fn run_ctrl(
    win: &MainWindow,
    ctrl: &Rc<RefCell<StudioController>>,
    policy: EditPolicy,
    f: impl FnOnce(&mut StudioController),
) {
    match policy {
        EditPolicy::Keep => {}
        EditPolicy::Commit => {
            if win.global::<FocusBus>().get_text_input_count() > 0 {
                win.invoke_commit_and_refocus();
            }
        }
        EditPolicy::CommitAlways => win.invoke_commit_and_refocus(),
        EditPolicy::Cancel => {
            if win.global::<FocusBus>().get_text_input_count() > 0 {
                win.invoke_cancel_edits_and_refocus();
            }
        }
        EditPolicy::CancelAlways => win.invoke_cancel_edits_and_refocus(),
    }
    let ops = {
        let mut s = ctrl.borrow_mut();
        f(&mut s);
        s.commit(win);
        s.take_window_ops()
    };
    flush_window_ops(ops, win, ctrl);
}

pub fn wire_callbacks(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    topbar::wire(win, ctrl);
    stage_studio::wire(win, ctrl);
    persona::wire(win, ctrl);
    coach_lab::wire(win, ctrl);
    system_modals::wire(win, ctrl);
}
