//! What moves the jumping bars of a window ([`wp_ui::bars::Bars`]): the
//! main window's LCD and the mini strip each have a [`Runner`].
//!
//! The bars have no timer of their own. While they move the window ticks at
//! the frame rate ([`Runner::wants`]), as it does for a karaoke sweep, and
//! one tick moves both: they are painted in the same frame, each in its own
//! small rectangle. Nothing ticks once the song has stopped and the bars
//! have fallen, nor (see [`wp_ui::window::Handler::animation`]) while
//! nobody can see the window; the player then does no work for them either
//! ([`Shared::spectrum_off`]).

use wp_ui::bars::Bars;
use wp_ui::window::{Ui, Widget, WidgetId};

use super::model::{PlayState, Player};
use super::screens::{Shared, Snap};

/// Where a widget keeps its bars (`None`: they are off).
pub(super) type BarsOf<W> = fn(&mut W) -> Option<&mut Bars>;

/// Moves the bars of one window.
#[derive(Default)]
pub(super) struct Runner {
    /// A bar or a cap is still up.
    up: bool,
    /// The player was asked for levels since it was last told to stop.
    on: bool,
}

impl Runner {
    /// Whether the bars move now: they follow a playing song, and fall
    /// after it.
    pub fn wants(&self, s: &Snap, p: &Player) -> bool {
        let plays = p.state == PlayState::Playing && !p.no_sound && s.now.is_some();
        s.settings.bars && (plays || self.up)
    }

    /// One step, `dt` seconds after the last: asks for the levels and
    /// repaints the bars, if a block changed.
    pub fn step<W: Widget>(
        &mut self,
        ui: &mut Ui,
        sh: &Shared,
        id: WidgetId,
        of: BarsOf<W>,
        dt: f32,
    ) {
        let scale = ui.scale();
        let count = ui.update_quiet::<W, _>(id, |w| of(w).map(|b| b.count()));
        let Some(count) = count.flatten() else {
            self.up = false;
            return;
        };
        let mut stale = None;
        let up = sh.spectrum(count, dt, &mut |levels, caps| {
            stale = ui
                .update_quiet::<W, _>(id, |w| of(w).and_then(|b| b.set(levels, caps, scale)))
                .flatten();
        });
        if let Some(r) = stale {
            ui.invalidate_rect(r);
        }
        // (`None`: the model is busy. The bars stay as they are.)
        self.up = up.unwrap_or(self.up);
        self.on = true;
    }

    /// Nothing moves any more: puts the bars out and tells the player that
    /// nobody watches.
    pub fn rest<W: Widget>(&mut self, ui: &mut Ui, sh: &Shared, id: WidgetId, of: BarsOf<W>) {
        self.up = false;
        if std::mem::take(&mut self.on) {
            sh.spectrum_off();
        }
        let stale = ui.update_quiet::<W, _>(id, |w| of(w).and_then(Bars::clear));
        if let Some(r) = stale.flatten() {
            ui.invalidate_rect(r);
        }
    }
}
