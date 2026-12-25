//! Modular Slint UI callback wiring split by workspace area.

mod coach_lab;
mod persona;
mod stage_studio;
mod system_modals;
mod topbar;

use std::cell::RefCell;
use std::rc::Rc;

use super::flush_window_ops;
use super::state::StudioController;
use super::MainWindow;

/// Executes a controller mutation inside a scoped `RefCell::borrow_mut()` and then flushes
/// any queued `WindowOps` (`resize_logical`, `focus`, `show`/`hide`, HUD) OUTSIDE the borrow.
pub(super) fn run_ctrl(
    win: &MainWindow,
    ctrl: &Rc<RefCell<StudioController>>,
    f: impl FnOnce(&mut StudioController),
) {
    let ops = {
        let mut s = ctrl.borrow_mut();
        f(&mut s);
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
