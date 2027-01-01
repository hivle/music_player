//! The design's vector icons as path geometry (transcribed from the
//! approved mockup's SVG). Colour icons (folder, plus, blue note, disc,
//! T-shirt) keep their hue in both themes; glyph icons take a colour.
//!
//! Every icon has a design box ([`Icon::size`]); [`draw`] fits it into a
//! destination rectangle (uniform scale, centred, like SVG's default
//! `xMidYMid meet`).

use crate::geom::{Rect, Xform};
use crate::paint::{Fill, Painter, Stroke};
use crate::theme::{IconGrad, Rgba, C};

/// Every icon of the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Icon {
    /// App logo, 18 × 18 (blue tile with a white note).
    Logo,
    /// Settings gear, 14.
    Gear,
    /// Small ▾, 7 × 4 (uses the colour).
    DropDown,
    /// Caption: go to mini mode, 14.
    ToMini,
    /// Caption: back to the full window, 14.
    ToFull,
    /// Caption: not always on top (a pushpin lying at an angle), 14.
    Pin,
    /// Caption: always on top (the pushpin stuck in, blue), 14.
    Pinned,
    /// Caption: skin T-shirt, half light / half dark, 16 × 14.
    Skin,
    /// Caption: minimise, 10.
    CapMin,
    /// Caption: close (white cross), 10.
    CapClose,
    /// Magnifier, 14 (uses the colour).
    Search,
    /// Cross hairs: where is the song playing now, 14 (uses the colour).
    Locate,
    /// Playlist tab / picker, 14.
    Playlist,
    /// Albums tab (disc), 14.
    Albums,
    /// Artists tab (head and shoulders), 14.
    Artists,
    /// Songs tab (two notes), 14.
    Songs,
    /// History tab (clock), 14.
    History,
    /// Shuffle arrows, 16 (uses the colour).
    Shuffle,
    /// Repeat arrows, 18 × 16 (uses the colour; drawn 2 DIPs into the gap).
    Repeat,
    /// Repeat with the accent "1" badge, 18 × 16.
    RepeatOne,
    /// Lyrics sheet, 16 (off).
    Lyrics,
    /// Lyrics sheet, 16 (on: accent outline).
    LyricsOn,
    /// Lyrics sheet, dimmed (no lyrics).
    LyricsDim,
    /// Speaker with waves, 16 (uses the colour).
    Speaker,
    /// Speaker with a red ×, 16 (uses the colour).
    SpeakerMuted,
    /// Small speaker marking the playing row, 12 (uses the colour).
    PlayingMark,
    /// Note marking the playing playlist, 10 × 12 (uses the colour).
    NoteMark,
    /// ▶ on a hovered row, 10 (uses the colour).
    RowPlay,
    /// Folder with a green plus, 16.
    FolderAdd,
    /// Folder, 16.
    Folder,
    /// Green plus, 16.
    Plus,
    /// Blue info disc, 16.
    Info,
    /// Blue back arrow, 14.
    Back,
    /// Menu radio dot, 16.
    Radio,
    /// Submenu ▸, 4 × 7 (uses the colour).
    SubMenu,
    /// The same to the left, ◂ (uses the colour).
    SubMenuLeft,
    /// Small ×, 8 (uses the colour).
    Remove,
    /// Scroll-bar up arrow, 7 × 4 (uses the colour).
    ScrollUp,
    /// Scroll-bar down arrow, 7 × 4 (uses the colour).
    ScrollDown,
    /// Size grip dots, 12.
    Grip,
    /// Disc placeholder, 14.
    Disc,
}

impl Icon {
    /// The design box (width, height) in icon units.
    pub fn size(self) -> (f32, f32) {
        match self {
            Icon::Logo => (18.0, 18.0),
            Icon::DropDown | Icon::ScrollUp | Icon::ScrollDown => (7.0, 4.0),
            Icon::Skin => (16.0, 14.0),
            Icon::CapMin | Icon::CapClose | Icon::RowPlay => (10.0, 10.0),
            Icon::Gear
            | Icon::ToMini
            | Icon::ToFull
            | Icon::Pin
            | Icon::Pinned
            | Icon::Search
            | Icon::Locate
            | Icon::Playlist
            | Icon::Albums
            | Icon::Artists
            | Icon::Songs => (14.0, 14.0),
            Icon::History | Icon::Back | Icon::Disc => (14.0, 14.0),
            Icon::Repeat | Icon::RepeatOne => (18.0, 16.0),
            Icon::PlayingMark | Icon::Grip => (12.0, 12.0),
            Icon::NoteMark => (10.0, 12.0),
            Icon::SubMenu | Icon::SubMenuLeft => (4.0, 7.0),
            Icon::Remove => (8.0, 8.0),
            _ => (16.0, 16.0),
        }
    }
}

/// The skin button's shirt.
fn shirt(p: &mut Painter, color: Rgba) {
    let t = p.theme;
    p.translate(0.0, 1.0);
    p.fill_path(SKIN_SHIRT, t.c(C::CapGlyphDrop));
    p.restore();
    p.fill_path(SKIN_SHIRT, color);
    p.stroke_path(SKIN_SHIRT, t.c(C::SkinStroke), 0.9, Stroke::Round);
}

/// Transport glyph shapes (design box 14 × 15).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transport {
    /// |◀
    Prev,
    /// ▶|
    Next,
    /// ▶
    Play,
    /// ❚❚
    Pause,
}

const SKIN_SHIRT: &str = "M5.4 1 L1 3.3 L2.6 6.9 L4.2 6.1 V13 H11.8 V6.1 L13.4 6.9 L15 3.3 L10.6 1 C9.8 2.6 6.2 2.6 5.4 1 Z";
const TO_MINI_FRAME: &str = "M0.5 1 H12 V10 H0.5 Z M1.5 3.5 V9 H11 V3.5 Z";
const TO_FULL_FRAME: &str = "M1 1 H13 V13 H1 Z M2 4.5 V12 H12 V4.5 Z";
const TO_FULL_ARROW: &str = "M3.6 10.2 L7.4 6.4 L6 5 H10 V9 L8.6 7.6 L4.8 11.4 Z";
/// A pushpin from the side: head, collar, flange; the needle is apart.
const PIN: &str = "M4 1 H10 V2.6 H9.2 V5.8 L11 7.6 V8.9 H3 V7.6 L4.8 5.8 V2.6 H4 Z";
const PIN_NEEDLE: &str = "M6.4 8.9 H7.6 V12.4 L7 13.4 L6.4 12.4 Z";
const CROSS: &str = "M1.6 1.6 L8.4 8.4 M8.4 1.6 L1.6 8.4";
const DD: &str = "M0 0 H7 L3.5 4 Z";
const SB_UP: &str = "M0 4 H7 L3.5 0 Z";
const LOGO_FLAG: &str = "M8.4 3.9 L13.4 5.3 V8.2 L9.8 7.1 V5.8 Z";
const PLAYLIST_FLAG: &str = "M10.5 10.6 V4.8 L13.2 5.7 V7.5 L11.7 7 V10.6 Z";
const ARTIST_BODY: &str = "M1.6 13 C1.6 9.6 4 8 7 8 C10 8 12.4 9.6 12.4 13 Z";
const SONGS_BEAM: &str = "M4.9 2.5 L11.8 1.2 V3.9 L4.9 5.2 Z";
const HISTORY_HANDS: &str = "M7 3.9 V7.2 L9.4 8.6";
const SHUFFLE_A: &str = "M1 4.5 H3.6 L9.4 11.5 H12.5";
const SHUFFLE_B: &str = "M1 11.5 H3.6 L5.4 9.3 M7.6 6.7 L9.4 4.5 H12.5";
const SHUFFLE_HEADS: &str = "M12 1.8 L15.6 4.5 L12 7.2 Z M12 8.8 L15.6 11.5 L12 14.2 Z";
const REPEAT_A: &str = "M2 8 V6.8 A2.3 2.3 0 0 1 4.3 4.5 H11";
const REPEAT_B: &str = "M14 8 V9.2 A2.3 2.3 0 0 1 11.7 11.5 H5";
const REPEAT_HEADS: &str = "M10.4 1.8 L14 4.5 L10.4 7.2 Z M5.6 8.8 L2 11.5 L5.6 14.2 Z";
const REPEAT_ONE: &str = "M12.2 8.4 H14 V14.9 H12.4 V10.4 L11 11.1 V9.5 Z";
const SHEET: &str = "M2.5 1.5 H10.5 L13.5 4.5 V14.5 H2.5 Z";
const SHEET_FOLD: &str = "M10.5 1.5 V4.5 H13.5";
const SPEAKER: &str = "M1.5 6 H4.2 L8 2.8 V13.2 L4.2 10 H1.5 Z";
const WAVE_1: &str = "M10.2 5.8 A3 3 0 0 1 10.2 10.2";
const WAVE_2: &str = "M12.2 3.6 A6 6 0 0 1 12.2 12.4";
const MUTE_X: &str = "M10 5.6 L14.6 10.4 M14.6 5.6 L10 10.4";
const MARK_SPEAKER: &str = "M1 4.2 H3.2 L6.2 1.6 V10.4 L3.2 7.8 H1 Z";
const MARK_WAVE_1: &str = "M8 4.2 A2.4 2.4 0 0 1 8 7.8";
const MARK_WAVE_2: &str = "M9.8 2.4 A5 5 0 0 1 9.8 9.6";
const NOTE_FLAG: &str = "M6.3 1 C6.8 3 9.8 3.4 9.3 6.8 C8.8 5 7.6 4.6 6.3 4.6 Z";
const ROW_PLAY: &str = "M2 1 L9 5 L2 9 Z";
const FOLDER: &str = "M1.5 3.5 H6 L7.5 5 H14.5 V13.5 H1.5 Z";
const FOLDER_LINE: &str = "M2.5 6.5 H13.5";
const FOLDER_PLUS: &str =
    "M11.2 9.2 H13.2 V11.2 H15.2 V13.2 H13.2 V15.2 H11.2 V13.2 H9.2 V11.2 H11.2 Z";
const PLUS: &str = "M6.5 2.5 H9.5 V6.5 H13.5 V9.5 H9.5 V13.5 H6.5 V9.5 H2.5 V6.5 H6.5 Z";
const BACK: &str = "M7.6 1.8 L1.8 7 L7.6 12.2 V9 H12.4 V5 H7.6 Z";
const SUB: &str = "M0 0 L4 3.5 L0 7 Z";
const FOLD: &str = "M4 0 L0 3.5 L4 7 Z";
const REMOVE: &str = "M1.2 1.2 L6.8 6.8 M6.8 1.2 L1.2 6.8";
const T_PREV: &str = "M12 2.5 L5 7 L12 11.5 Z";
const T_NEXT: &str = "M2 2.5 L9 7 L2 11.5 Z";
const T_PLAY: &str = "M3.8 1.8 L12.2 7 L3.8 12.2 Z";

fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::xywh(x, y, w, h)
}

fn circle(cx: f32, cy: f32, rad: f32) -> Rect {
    Rect::new(cx - rad, cy - rad, cx + rad, cy + rad)
}

/// Scale and offset that fit a `w × h` design box into `dest` (centred).
fn fit(dest: Rect, w: f32, h: f32) -> (f32, f32, f32) {
    let s = (dest.w() / w).min(dest.h() / h);
    (
        s,
        dest.l + (dest.w() - w * s) * 0.5,
        dest.t + (dest.h() - h * s) * 0.5,
    )
}

fn begin(p: &mut Painter, dest: Rect, w: f32, h: f32) {
    let (s, x, y) = fit(dest, w, h);
    p.save_transform(Xform::scale(s, s) * Xform::translation(x, y));
}

/// The fixed stroke used around blue icon parts.
fn blue_stroke(p: &Painter) -> Rgba {
    p.theme.pick(Rgba::hex(0x1b4f9c), Rgba::hex(0x0a3767))
}

fn steel_stroke(p: &Painter) -> Rgba {
    p.theme.pick(Rgba::hex(0x3c444c), Rgba::hex(0x1a2028))
}

fn stroke_ellipse_w(p: &mut Painter, e: Rect, col: Rgba, w: f32) {
    p.stroke_ellipse(e.inflate(w * 0.5, w * 0.5), col, w);
}

fn stroke_round_w(p: &mut Painter, rect: Rect, rad: f32, col: Rgba, w: f32) {
    p.stroke_round_centered(rect, rad, col, w);
}

/// Draws an icon fitted into `dest`. `color` is used by glyph icons (see
/// each variant); colour icons ignore it.
pub fn draw(p: &mut Painter, icon: Icon, dest: Rect, color: Rgba) {
    let (w, h) = icon.size();
    begin(p, dest, w, h);
    let t = p.theme;
    match icon {
        Icon::Logo => {
            p.fill_round(
                r(0.5, 0.5, 17.0, 17.0),
                3.5,
                Fill::Pair(t.icon(IconGrad::Blue)),
            );
            let bs = blue_stroke(p);
            stroke_round_w(p, r(0.5, 0.5, 17.0, 17.0), 3.5, bs, 1.0);
            p.fill_round(r(1.5, 1.5, 15.0, 7.0), 2.5, Rgba::WHITE.with_alpha(0.25));
            p.fill_ellipse(
                Rect::new(7.2 - 2.5, 12.6 - 1.9, 7.2 + 2.5, 12.6 + 1.9),
                Rgba::WHITE,
            );
            p.fill_rect(r(8.4, 4.2, 1.4, 8.4), Rgba::WHITE);
            p.fill_path(LOGO_FLAG, Rgba::WHITE);
        }
        Icon::Gear => {
            let steel = Fill::Pair(t.icon(IconGrad::Steel));
            let ss = steel_stroke(p);
            for i in 0..8 {
                p.save_transform(Xform::rotation(i as f32 * 45.0) * Xform::translation(7.0, 7.0));
                p.fill_round(r(-1.6, -6.6, 3.2, 3.6), 0.6, steel);
                p.stroke_round_centered(r(-1.6, -6.6, 3.2, 3.6), 0.6, ss, 0.7);
                p.restore();
            }
            p.fill_ellipse(circle(7.0, 7.0, 4.5), steel);
            stroke_ellipse_w(p, circle(7.0, 7.0, 4.5), ss, 0.7);
            p.fill_ellipse(circle(7.0, 7.0, 3.9), steel);
            p.fill_ellipse(
                circle(7.0, 7.0, 1.8),
                t.pick(Rgba::hex(0xf1f3f5), Rgba::hex(0x2b333e)),
            );
            stroke_ellipse_w(p, circle(7.0, 7.0, 1.8), ss, 0.7);
        }
        Icon::DropDown => p.fill_path(DD, color),
        Icon::ToMini => {
            p.translate(0.0, 1.0);
            p.fill_path_evenodd(TO_MINI_FRAME, t.c(C::CapGlyphDrop));
            p.restore();
            p.fill_path_evenodd(TO_MINI_FRAME, t.c(C::CapGlyph));
            p.fill_rect(r(5.5, 7.5, 8.0, 5.0), Fill::Pair(t.icon(IconGrad::Blue)));
            let bs = blue_stroke(p);
            stroke_round_w(p, r(5.5, 7.5, 8.0, 5.0), 0.0, bs, 1.0);
        }
        Icon::ToFull => {
            p.translate(0.0, 1.0);
            p.fill_path_evenodd(TO_FULL_FRAME, t.c(C::CapGlyphDrop));
            p.fill_path(TO_FULL_ARROW, t.c(C::CapGlyphDrop));
            p.restore();
            p.fill_path_evenodd(TO_FULL_FRAME, t.c(C::CapGlyph));
            p.fill_path(TO_FULL_ARROW, t.c(C::CapGlyph));
            p.fill_rect(r(2.0, 2.0, 10.0, 2.5), Fill::Pair(t.icon(IconGrad::Blue)));
        }
        Icon::Pin => {
            for (dy, col) in [(1.0, t.c(C::CapGlyphDrop)), (0.0, color)] {
                p.save_transform(
                    Xform::rotation_around(45.0, 7.0, 7.0) * Xform::translation(0.0, dy),
                );
                p.fill_path(PIN, col);
                p.fill_path(PIN_NEEDLE, col);
                p.restore();
            }
        }
        Icon::Pinned => {
            p.translate(0.0, 1.0);
            p.fill_path(PIN, t.c(C::CapGlyphDrop));
            p.restore();
            p.fill_path(PIN_NEEDLE, color);
            let hc = t.high_contrast.is_some();
            if hc {
                p.fill_path(PIN, color);
            } else {
                p.fill_path(PIN, Fill::Pair(t.icon(IconGrad::Blue)));
                let bs = blue_stroke(p);
                p.stroke_path(PIN, bs, 0.9, Stroke::Round);
            }
        }
        Icon::Skin => {
            if t.high_contrast.is_some() {
                shirt(p, color);
            } else {
                // Plain, in the colour of the skin.
                let [_, low] = t.icon(IconGrad::Blue);
                shirt(p, low.mix(Rgba::WHITE, 0.12));
            }
        }
        Icon::CapMin => {
            p.fill_rect(r(1.0, 7.0, 8.0, 2.0), t.c(C::CapGlyphDrop));
            p.fill_rect(r(1.0, 6.0, 8.0, 2.0), t.c(C::CapGlyph));
        }
        Icon::CapClose => {
            p.translate(0.0, 1.0);
            p.stroke_path(
                CROSS,
                Rgba::hex(0x7a1d10).with_alpha(0.55),
                2.1,
                Stroke::Plain,
            );
            p.restore();
            p.stroke_path(CROSS, Rgba::WHITE, 1.9, Stroke::Plain);
        }
        Icon::Search => {
            stroke_ellipse_w(p, circle(5.8, 5.8, 4.0), color, 1.5);
            p.line((9.0, 9.0), (12.6, 12.6), color, 2.2, Stroke::Round);
        }
        Icon::Locate => {
            stroke_ellipse_w(p, circle(7.0, 7.0, 4.2), color, 1.3);
            p.fill_ellipse(circle(7.0, 7.0, 1.5), color);
            for (a, b) in [
                ((7.0, 0.8), (7.0, 3.2)),
                ((7.0, 10.8), (7.0, 13.2)),
                ((0.8, 7.0), (3.2, 7.0)),
                ((10.8, 7.0), (13.2, 7.0)),
            ] {
                p.line(a, b, color, 1.3, Stroke::Round);
            }
        }
        Icon::Playlist => {
            let bars = t.pick(Rgba::hex(0x4d5660), Rgba::hex(0xc9d3dd));
            p.fill_rect(r(1.0, 2.5, 8.0, 1.5), bars);
            p.fill_rect(r(1.0, 5.6, 8.0, 1.5), bars);
            p.fill_rect(r(1.0, 8.7, 5.0, 1.5), bars);
            blue_note(p, Rect::new(7.5, 9.2, 11.7, 12.4), PLAYLIST_FLAG);
        }
        Icon::Albums => {
            let edge = t.pick(Rgba::hex(0x5b6570), Rgba::hex(0x3d4853));
            p.fill_ellipse(circle(7.0, 7.0, 6.0), Fill::Pair(t.icon(IconGrad::Disc)));
            stroke_ellipse_w(p, circle(7.0, 7.0, 6.0), edge, 0.8);
            p.fill_ellipse(circle(7.0, 7.0, 2.7), Fill::Pair(t.icon(IconGrad::Blue)));
            let bs = blue_stroke(p);
            stroke_ellipse_w(p, circle(7.0, 7.0, 2.7), bs, 0.6);
            p.fill_ellipse(circle(7.0, 7.0, 0.9), Rgba::WHITE);
        }
        Icon::Artists => {
            let blue = Fill::Pair(t.icon(IconGrad::Blue));
            let bs = blue_stroke(p);
            p.fill_path(ARTIST_BODY, blue);
            p.stroke_path(ARTIST_BODY, bs, 0.7, Stroke::Round);
            p.fill_ellipse(circle(7.0, 4.2, 2.9), blue);
            stroke_ellipse_w(p, circle(7.0, 4.2, 2.9), bs, 0.7);
        }
        Icon::Songs => {
            let blue = Fill::Pair(t.icon(IconGrad::Blue));
            let bs = blue_stroke(p);
            for (rect, rad) in [(r(4.9, 2.7, 1.3, 7.9), 0.0), (r(10.5, 1.8, 1.3, 7.6), 0.0)] {
                p.fill_round(rect, rad, blue);
                p.stroke_round_centered(rect, rad, bs, 0.6);
            }
            p.fill_path(SONGS_BEAM, blue);
            p.stroke_path(SONGS_BEAM, bs, 0.6, Stroke::Round);
            for e in [
                Rect::new(4.0 - 2.3, 10.7 - 1.8, 4.0 + 2.3, 10.7 + 1.8),
                Rect::new(9.6 - 2.3, 9.5 - 1.8, 9.6 + 2.3, 9.5 + 1.8),
            ] {
                p.fill_ellipse(e, blue);
                stroke_ellipse_w(p, e, bs, 0.6);
            }
        }
        Icon::History => {
            p.fill_ellipse(circle(7.0, 7.0, 5.6), Fill::Pair(t.icon(IconGrad::Paper)));
            stroke_ellipse_w(
                p,
                circle(7.0, 7.0, 5.6),
                t.pick(Rgba::hex(0x2563b8), Rgba::hex(0x2f8be0)),
                1.4,
            );
            p.stroke_path(
                HISTORY_HANDS,
                t.pick(Rgba::hex(0x333b43), Rgba::hex(0x333b43)),
                1.3,
                Stroke::Round,
            );
        }
        Icon::Shuffle => {
            p.stroke_path(SHUFFLE_A, color, 1.6, Stroke::Round);
            p.stroke_path(SHUFFLE_B, color, 1.6, Stroke::Round);
            p.fill_path(SHUFFLE_HEADS, color);
        }
        Icon::Repeat | Icon::RepeatOne => {
            p.stroke_path(REPEAT_A, color, 1.6, Stroke::Plain);
            p.stroke_path(REPEAT_B, color, 1.6, Stroke::Plain);
            p.fill_path(REPEAT_HEADS, color);
            if icon == Icon::RepeatOne {
                p.fill_round(r(8.0, 6.0, 10.0, 11.0), 2.5, t.c(C::RepeatBadgeRing));
                p.fill_round(r(9.0, 7.0, 8.0, 9.0), 1.8, t.c(C::RepeatBadge));
                p.fill_path(REPEAT_ONE, Rgba::WHITE);
            }
        }
        Icon::Lyrics | Icon::LyricsOn | Icon::LyricsDim => {
            let s = if icon == Icon::LyricsOn {
                t.pick(Rgba::hex(0x1b4f9c), Rgba::hex(0x2aa5ea))
            } else {
                t.pick(Rgba::hex(0x59626c), Rgba::hex(0x9fb0c0))
            };
            let a = if icon == Icon::LyricsDim {
                Rgba::hex(0x8a939d)
            } else {
                t.pick(Rgba::hex(0x2d6cc6), Rgba::hex(0x2aa5ea))
            };
            p.fill_path(SHEET, Fill::Pair(t.icon(IconGrad::Paper)));
            p.stroke_path(SHEET, s, 1.0, Stroke::Round);
            p.fill_path(SHEET_FOLD, Rgba::WHITE);
            p.stroke_path(SHEET_FOLD, s, 1.0, Stroke::Round);
            p.fill_rect(r(4.5, 6.0, 7.0, 1.5), a);
            p.fill_rect(r(4.5, 9.0, 4.0, 1.5), a);
            p.fill_rect(r(8.5, 9.0, 3.0, 1.5), Rgba::hex(0x8a939d));
            p.fill_rect(r(4.5, 12.0, 7.0, 1.5), Rgba::hex(0x8a939d));
        }
        Icon::Speaker => {
            p.fill_path(SPEAKER, color);
            p.stroke_path(WAVE_1, color, 1.4, Stroke::Round);
            p.stroke_path(WAVE_2, color, 1.4, Stroke::Round);
        }
        Icon::SpeakerMuted => {
            p.fill_path(SPEAKER, color);
            p.stroke_path(MUTE_X, t.c(C::MutedMark), 1.8, Stroke::Round);
        }
        Icon::PlayingMark => {
            p.fill_path(MARK_SPEAKER, color);
            p.stroke_path(MARK_WAVE_1, color, 1.2, Stroke::Round);
            p.stroke_path(MARK_WAVE_2, color, 1.2, Stroke::Round);
        }
        Icon::NoteMark => {
            p.save_transform(Xform::rotation_around(-20.0, 3.4, 9.5));
            p.fill_ellipse(Rect::new(3.4 - 2.7, 9.5 - 2.0, 3.4 + 2.7, 9.5 + 2.0), color);
            p.restore();
            p.fill_rect(r(4.9, 1.0, 1.4, 8.6), color);
            p.fill_path(NOTE_FLAG, color);
        }
        Icon::RowPlay => p.fill_path(ROW_PLAY, color),
        Icon::Folder | Icon::FolderAdd => {
            p.fill_path(FOLDER, Fill::Pair(t.icon(IconGrad::Folder)));
            p.stroke_path(FOLDER, Rgba::hex(0x8d6410), 1.0, Stroke::Round);
            p.stroke_path(FOLDER_LINE, Rgba::WHITE.with_alpha(0.7), 1.0, Stroke::Plain);
            if icon == Icon::FolderAdd {
                p.fill_path(FOLDER_PLUS, Fill::Pair(t.icon(IconGrad::Green)));
                p.stroke_path(FOLDER_PLUS, Rgba::hex(0x2c7a14), 0.8, Stroke::Round);
            }
        }
        Icon::Plus => {
            p.fill_path(PLUS, Fill::Pair(t.icon(IconGrad::Green)));
            p.stroke_path(PLUS, Rgba::hex(0x2c7a14), 1.0, Stroke::Round);
        }
        Icon::Info => {
            p.fill_ellipse(circle(8.0, 8.0, 6.5), Fill::Pair(t.icon(IconGrad::Blue)));
            let bs = blue_stroke(p);
            stroke_ellipse_w(p, circle(8.0, 8.0, 6.5), bs, 1.0);
            p.fill_rect(r(7.1, 6.8, 1.8, 5.0), Rgba::WHITE);
            p.fill_ellipse(circle(8.0, 4.7, 1.1), Rgba::WHITE);
        }
        Icon::Back => {
            p.fill_path(BACK, Fill::Pair(t.icon(IconGrad::Blue)));
            let bs = blue_stroke(p);
            p.stroke_path(BACK, bs, 1.0, Stroke::Round);
        }
        Icon::Radio => {
            p.fill_ellipse(circle(8.0, 8.0, 3.4), t.c(C::RadioDot));
            p.fill_ellipse(circle(7.0, 7.0, 1.1), Rgba::WHITE.with_alpha(0.55));
        }
        Icon::SubMenu => p.fill_path(SUB, color),
        Icon::SubMenuLeft => p.fill_path(FOLD, color),
        Icon::Remove => p.stroke_path(REMOVE, color, 1.5, Stroke::Round),
        Icon::ScrollUp => p.fill_path(SB_UP, color),
        Icon::ScrollDown => p.fill_path(DD, color),
        Icon::Grip => {
            let (dark, light) = (
                t.pick(Rgba::hex(0x8b9199), Rgba::hex(0x0a0d11)),
                t.pick(Rgba::WHITE, Rgba::WHITE.with_alpha(0.18)),
            );
            for (x, y) in [
                (8.0, 2.0),
                (5.0, 5.0),
                (8.0, 5.0),
                (2.0, 8.0),
                (5.0, 8.0),
                (8.0, 8.0),
            ] {
                p.fill_rect(r(x, y, 2.0, 2.0), dark);
                p.fill_rect(r(x + 1.0, y + 1.0, 1.0, 1.0), light);
            }
        }
        Icon::Disc => {
            let edge = t.pick(Rgba::hex(0x8a939d), Rgba::hex(0x3d4853));
            p.fill_ellipse(circle(7.0, 7.0, 6.0), Fill::Pair(t.icon(IconGrad::Disc)));
            stroke_ellipse_w(p, circle(7.0, 7.0, 6.0), edge, 0.5);
            stroke_ellipse_w(p, circle(7.0, 7.0, 4.0), Rgba::WHITE.with_alpha(0.7), 0.4);
            p.fill_ellipse(circle(7.0, 7.0, 2.2), Fill::Pair(t.icon(IconGrad::Steel)));
            stroke_ellipse_w(p, circle(7.0, 7.0, 2.2), edge, 0.4);
            p.fill_ellipse(
                circle(7.0, 7.0, 0.8),
                t.pick(Rgba::WHITE, Rgba::hex(0x1f2630)),
            );
        }
    }
    p.restore();
}

/// The blue note used in the playlist icon: a head ellipse and a flag.
fn blue_note(p: &mut Painter, head: Rect, flag: &'static str) {
    let blue = Fill::Pair(p.theme.icon(IconGrad::Blue));
    let bs = blue_stroke(p);
    p.fill_ellipse(head, blue);
    stroke_ellipse_w(p, head, bs, 0.6);
    p.fill_path(flag, blue);
    p.stroke_path(flag, bs, 0.6, Stroke::Plain);
}

/// A transport glyph (design box 14 × 15) fitted into `dest`: first in
/// `drop` 1 unit lower, then in `fg` (the engraved look).
pub fn transport(p: &mut Painter, kind: Transport, dest: Rect, fg: Rgba, drop: Rgba) {
    begin(p, dest, 14.0, 15.0);
    for (dy, col) in [(1.0, drop), (0.0, fg)] {
        p.translate(0.0, dy);
        match kind {
            Transport::Prev => {
                p.fill_rect(r(2.0, 2.5, 2.2, 9.0), col);
                p.fill_path(T_PREV, col);
            }
            Transport::Next => {
                p.fill_rect(r(9.8, 2.5, 2.2, 9.0), col);
                p.fill_path(T_NEXT, col);
            }
            Transport::Play => p.fill_path(T_PLAY, col),
            Transport::Pause => {
                p.fill_round(r(2.8, 2.0, 3.2, 10.0), 0.4, col);
                p.fill_round(r(8.0, 2.0, 3.2, 10.0), 0.4, col);
            }
        }
        p.restore();
    }
    p.restore();
}
