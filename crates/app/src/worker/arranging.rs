//! The worker's side of "Arrange on real desktop": opens it, feeds it input and tells the UI
//! how it ended. Every way out goes through [`Worker::stop_arranging`] or drops the windows.

use std::time::Instant;

use wf_manager::ipc::MonitorInfo;
use wf_worker::Report;

use super::Worker;
use crate::arrange::stage::{self, Stage};
use crate::arrange::{Act, Board, Input};
use crate::manage;
use crate::widgets::draw::Pen;

pub(super) struct Arranging {
    pub board: Board,
    pub stage: Stage,
    pen: Pen,
    /// The outline, guides or bar changed since they were painted.
    dirty: bool,
}

impl Worker {
    /// Opens the arrange view on `monitor`, or takes one that is already open there.
    pub(super) fn arrange(&mut self, monitor: &str) {
        if let Some(a) = &mut self.arranging {
            if a.board.show(monitor) {
                self.move_stage();
            } else {
                a.stage.focus();
            }
            return;
        }
        if let Err(why) = self.start_arranging(monitor) {
            self.send(Report::Error { message: format!("Couldn't open the desktop for arranging: {why}") });
        }
    }

    fn start_arranging(&mut self, monitor: &str) -> Result<(), String> {
        let target = self.target.ok_or("Windows' desktop wasn't found.")?;
        let board = Board::new(self.settings.widgets.clone(), wf_manager::monitors(), monitor).ok_or("no monitor is connected.")?;
        let pen = Pen::new().map_err(|e| e.message())?;
        let stage = Stage::open(&self.gpu, target, board.monitor()).map_err(|e| e.message())?;
        self.arranging = Some(Arranging { board, stage, pen, dirty: true });
        self.sync_widgets();
        Ok(())
    }

    /// Opens the view on the board's monitor; the old one goes once the widgets have moved over.
    fn move_stage(&mut self) {
        let (Some(a), Some(target)) = (&mut self.arranging, self.target) else { return };
        let m: &MonitorInfo = a.board.monitor();
        match Stage::open(&self.gpu, target, m) {
            Ok(new) => {
                self.old_stage = Some(std::mem::replace(&mut a.stage, new));
                a.dirty = true;
                self.show_arranged();
            }
            Err(_) => self.stop_arranging(false),
        }
    }

    /// Ends it. With `save` the UI gets the result; otherwise nothing has changed.
    pub(super) fn stop_arranging(&mut self, save: bool) {
        let Some(a) = self.arranging.take() else { return };
        if save {
            let (changed, removed) = a.board.result();
            let changed: Vec<_> = changed.iter().filter_map(|w| serde_json::to_value(w).ok()).collect();
            // Shown right away; the settings the UI sends back say the same.
            manage::arranged(&mut self.settings, &changed, &removed);
            self.send(Report::WidgetsArranged { changed, removed });
        } else {
            self.send(Report::ArrangeCancelled);
        }
        self.old_stage = Some(a.stage);
        self.show_arranged();
    }

    /// The widgets moved between windows or came back, so they may have to start again.
    fn show_arranged(&mut self) {
        self.sync_widgets();
        self.apply_playback(Instant::now());
    }

    /// Mouse and keyboard since the last loop turn.
    pub(super) fn tick_arranging(&mut self) {
        let inputs = stage::take_inputs();
        let Some(a) = &mut self.arranging else { return };
        a.stage.keep_order();
        let mut moved = false;
        for input in inputs {
            let act = a.board.apply(input);
            if let Input::Move(x, y) = input {
                stage::set_pointer(a.board.pointer(x, y));
            }
            match act {
                Act::Nothing => {}
                Act::Redraw => moved = true,
                Act::Switch => return self.move_stage(),
                Act::Done => return self.stop_arranging(true),
                Act::Cancel => return self.stop_arranging(false),
            }
        }
        if moved {
            a.dirty = true;
            self.sync_widgets();
        }
    }

    /// Paints the arrange view if it changed, and closes one that is over. Runs after the widgets
    /// were drawn, and so are already where they belong now.
    pub(super) fn render_arranging(&mut self) {
        if let Some(a) = &mut self.arranging
            && std::mem::take(&mut a.dirty)
        {
            let _ = a.stage.draw(&self.gpu, &a.pen, &a.board);
            let _ = self.gpu.commit();
        }
        if let Some(old) = self.old_stage.take() {
            let _ = self.gpu.commit();
            old.close();
        }
    }
}
