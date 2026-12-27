// SPDX-License-Identifier: GPL-3.0-or-later
//! Modular Slint callback wiring for MobileWindow.

mod coach_lab;
mod routing_appearance;
mod shell_stage;
mod studio_persona;

use std::cell::RefCell;
use std::rc::Rc;

use crate::MobileWindow;

use super::state::MobileCtrl;

pub(crate) fn wire_all(win: &MobileWindow, ctrl: &Rc<RefCell<MobileCtrl>>) {
    shell_stage::wire(win, ctrl);
    studio_persona::wire(win, ctrl);
    coach_lab::wire(win, ctrl);
    routing_appearance::wire(win, ctrl);
}
