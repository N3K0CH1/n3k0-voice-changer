//! Modular Slint UI callback wiring split by workspace area.

mod coach_lab;
mod persona;
mod stage_studio;
mod system_modals;
mod topbar;

use std::cell::RefCell;
use std::rc::Rc;

use super::state::StudioController;
use super::MainWindow;

pub fn wire_callbacks(win: &MainWindow, ctrl: &Rc<RefCell<StudioController>>) {
    topbar::wire(win, ctrl);
    stage_studio::wire(win, ctrl);
    persona::wire(win, ctrl);
    coach_lab::wire(win, ctrl);
    system_modals::wire(win, ctrl);
}
