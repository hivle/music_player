#pragma once
// NowPlayingView (ViewKind::NowPlaying): big cover + synced lyrics.
//
//   wide (content ≥ 760 DIPs)                 narrow (< 760)
//   ┌──────────────────────────────────┐      ┌──────────────────────┐
//   │ ‹                                │      │ ‹ [cov] Title        │
//   │   ┌────────┐     lyric line      │      │         Artist · Alb │
//   │   │ cover  │   ▶ CURRENT LINE ◀  │      │      lyric line      │
//   │   └────────┘     translation     │      │    CURRENT LINE      │
//   │   reflection     lyric line      │      │      lyric line      │
//   │    Title                         │      └──────────────────────┘
//   │  Artist · Album                  │
//   └──────────────────────────────────┘
//
// Background: vertical gradient tinted from CoverCache::average_color (dark,
// saturation limited), cross-faded over 400 ms on track change. Cover up to
// 360 DIPs (min 160 in the wide layout) with glossy highlight, soft shadow and
// a faded reflection (wide layout only; the narrow layout is a compact header).
//
// Lyrics (App::lyrics() at App::lyrics_time()): the current line is centred,
// 17 pt semibold with a karaoke sweep (Lyrics::progress), other lines 14 pt
// and fade with distance, translations under each line. Scrolling eases to the
// current line (frame-rate independent). Wheel / drag browses freely (guide
// line + time of the line under it); click a line → App::seek(line.time);
// 3 s after the last browse input it eases back. Unsynced lyrics: static
// scrollable text. No lyrics: "No lyrics". Nothing playing: placeholder disc.
//
// Mouse: back arrow (top-left) → App::go_back() (Albums if there is no
// history); album name → App::navigate({Album, Library::album_key(track)}).
// Keys: Esc → ends browsing, else goes back like the arrow.
//
// Created with make_nowplaying_view() (view.h). The host forwards
// AppEvent::TrackChanged, LyricsChanged, CoverReady, PlayStateChanged (and
// SettingsChanged for the language) via app_event(). Animation ticks are only
// requested while visible and (playing synced lyrics, easing or fading).
// Text layouts are cached per lyric line and rebuilt only when the lyrics,
// the column width or the UI font change.

#include <wrl/client.h>

#include <string>
#include <vector>

#include "view.h"

namespace wp {

class NowPlayingView : public View {
public:
    NowPlayingView();
    ~NowPlayingView() override;

    ViewKind kind() const override { return ViewKind::NowPlaying; }
    void activate(const ViewRef& ref) override;
    void deactivate() override;
    void app_event(AppEvent e) override;
    bool key(UINT vk, bool down, bool repeat) override;

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    void on_mouse_down(float x, float y) override;
    void on_mouse_up(float x, float y, bool inside) override;
    void on_mouse_move(float x, float y) override;
    void on_double_click(float x, float y) override;
    bool on_wheel(float notches) override;
    void on_mouse_leave() override;
    void on_capture_lost() override;
    bool wants_tick() const override;
    void tick(float dt) override;

private:
    enum class Part : uint8_t { None, Back, Album, Line, Lyrics };
    struct Hit {
        Part part = Part::None;
        int line = -1;
        bool operator==(const Hit& o) const { return part == o.part && line == o.line; }
        bool operator!=(const Hit& o) const { return !(*this == o); }
    };
    struct Line {
        Microsoft::WRL::ComPtr<IDWriteTextLayout> small, big, trans;
        float small_h = 0, big_h = 0, trans_h = 0;
        float text_h = 0;      // small_h (resting height)
        float y = 0, h = 0;    // slot in lyric coordinates (text + translation)
        int nsub = 0;          // wrapped sub-lines of `big` (karaoke sweep)
        D2D1_RECT_F sub[6]{};
        float sub_total = 0;   // sum of sub-line widths
    };

    // model
    bool load_track();   // true if the track changed
    void retint(bool animate);
    D2D1_COLOR_F tint_now() const;
    void build_lyrics();
    int current_line() const;
    void set_current(int line, bool snap);
    float line_center(int i) const;
    float emphasis(int i) const;
    float shift(int i) const;    // growth of current/previous lines above i
    float text_h(int i) const;   // animated text height of line i
    float follow_target() const;
    float min_scroll() const;
    float max_scroll() const;
    void snap_scroll();
    void end_browse();
    void go_back();
    void navigate_album();

    // geometry
    void ensure_layout();
    float line_screen_top(int i) const;
    int line_at_y(float y) const;   // lyric line under a client y, -1 if none
    D2D1_RECT_F line_rect(int i) const;
    D2D1_RECT_F lyrics_clip() const;
    Hit hit(float x, float y) const;
    void set_hover(const Hit& h);
    void invalidate_hit(const Hit& h);
    void invalidate_lyrics();

    // painting
    void paint_background(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& clip);
    void paint_cover(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_texts(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_lyrics(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& clip);
    void paint_line(ID2D1RenderTarget* rt, skin::Canvas& c, int i, double t);
    void paint_back(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_nothing(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_disc(ID2D1RenderTarget* rt, skin::Canvas& c, D2D1_POINT_2F center, float r,
                    const D2D1_COLOR_F& hole);
    D2D1_RECT_F cover_bounds() const;
    D2D1_COLOR_F bg_at(float y) const;

    // track
    bool has_track_ = false;
    std::string path_;
    double start_ = 0;             // CUE start (track identity)
    std::string album_key_;
    bool album_known_ = false;     // the album exists in the library (clickable)
    std::wstring title_, artist_, album_, sub_;   // sub_ = "artist · album"
    Microsoft::WRL::ComPtr<IDWriteTextLayout> sub_layout_;
    D2D1_RECT_F album_rect_{0, 0, 0, 0};          // album part of sub_, client coords
    bool cover_missing_ = false;                  // last paint had no bitmap for path_

    // tint
    D2D1_COLOR_F tint_from_{}, tint_to_{};
    float tint_t_ = 1.0f;
    bool tint_pending_ = true;

    // lyrics
    std::vector<Line> lines_;
    bool lyrics_dirty_ = true;
    bool synced_ = false;
    float content_h_ = 0;
    float built_w_ = -1;
    float text_w_ = 0;               // wrap width of the lyric layouts
    std::wstring built_font_;
    int cur_ = -1, prev_ = -1;
    float e_cur_ = 1, e_prev_ = 0;   // emphasis (0 = normal line, 1 = current line)
    float last_progress_ = -1;
    float scroll_ = 0, target_ = 0;  // synced: lyric y at the column centre; unsynced: top offset
    bool browsing_ = false;
    float idle_ = 0;
    int guide_line_ = -1;            // line under the browse guide (cached label)
    std::wstring guide_text_;

    // layout
    D2D1_RECT_F laid_rect_{0, 0, 0, 0};
    bool narrow_ = false;
    D2D1_RECT_F back_{}, cover_{}, refl_{}, title_rect_{}, sub_rect_{}, col_{};
    bool sub_dirty_ = true;
    D2D1_RECT_F clip_{0, 0, 0, 0};   // repaint area of the current paint()

    // interaction
    Hit hover_, press_;
    bool mouse_in_ = false;
    float mouse_x_ = 0, mouse_y_ = 0;
    bool drag_armed_ = false, dragging_ = false;
    float press_y_ = 0, press_scroll_ = 0;

    // device resources
    Microsoft::WRL::ComPtr<ID2D1RenderTarget> brush_rt_;
    Microsoft::WRL::ComPtr<ID2D1BitmapBrush> cover_brush_;
};

}  // namespace wp
