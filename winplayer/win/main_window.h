#pragma once
// MainWindow: the compact main player (380×136 DIPs) and its mini mode
// (320×34). Top-level skinned window, main window of the dock group, and the
// window that receives every posted App message (it forwards all messages to
// App::handle_app_message first).
//
// Layout (normal mode, DIPs):
//   title row   0–22   logo (click = main menu), marquee "Artist – Title",
//                      menu ▾, mini mode, minimise, close
//   LCD        26–82   state icon, 7-segment time (click: elapsed/remaining),
//                      total time, 20-bar spectrum, format line / volume OSD,
//                      play-mode icon
//   right block 26–82  mute + volume slider, PL / LRC / EQ / desktop-lyrics LEDs
//   seek bar   85–97
//   transport 101–131  open, prev, play/pause, next, stop, play mode
// Mini mode: logo, marquee, small LCD (time + progress), prev/play/next, restore.
//
// Mouse: wheel anywhere not over a wheel-handling widget = volume ±5 %;
// double-click on the background toggles mini mode; right click = main menu.
// Keyboard: Space play/pause; Left/Right seek ±5 s; Ctrl+Left/Right prev/next;
// Up/Down volume ±5 %; Ctrl+O open; Ctrl+P/L/E/D toggle playlist / lyrics /
// EQ / desktop lyrics; Ctrl+M mini mode; Ctrl+T always on top; M mute.
//
// Settings keys used:
//   main.show_remaining   bool    LCD shows remaining time "-m:ss" (click on the time)
//   main.window           string  position, DockManager::save() format "x,y,w,h,docked"
//                                 (only x/y are used; size is fixed). Written by
//                                 save_state() and at the end of every move.
//   general.minimize_to_tray  bool  read only: minimise button hides to the tray
//
// App methods relied on: settings, dock, engine().visual_samples, subscribe/
// unsubscribe, state, position, duration, stream_info, now_playing, play_pause,
// stop, next, prev, seek, open_files_dialog, play_mode/set_play_mode,
// volume/set_volume, muted/set_muted, *_visible/show_*, mini_mode/
// set_mini_mode, topmost/set_topmost, minimize_to_tray, on_main_close,
// show_main_menu, accent, animating, handle_app_message.
// Events handled: TrackChanged, PlayStateChanged, VolumeChanged,
// PlayModeChanged, WindowsChanged, SettingsChanged.

#include "skin_window.h"

#include "../core/dsp.h"

#include <array>
#include <string>
#include <string_view>

namespace wp {

class MainWindow : public SkinWindow {
public:
    MainWindow();
    ~MainWindow() override;

    // Creates the (hidden) top-level window at the saved position (or centred
    // on the primary work area), in mini mode if App::mini_mode(); registers
    // it as the dock main window, subscribes to App events, accepts Explorer
    // file drops (WM_DROPFILES goes to App::handle_app_message). Call show().
    bool create();

    // Writes main.window and main.show_remaining into App settings (does not
    // save the file). Also done automatically after moves / toggles.
    void save_state();

    // Re-read everything from App (title, state, time, volume, toggles, play
    // mode, mini mode, accent) and repaint. Called internally on App events.
    void refresh();

    // Show a transient message in the LCD format line for `ms` milliseconds
    // (e.g. "Cannot play file"). Volume changes show one automatically.
    void show_message(std::wstring_view text, unsigned ms = 1500);

    bool mini() const { return mini_; }

protected:
    void paint(ID2D1RenderTarget* rt) override;
    void layout(float w, float h) override;
    void on_tick(float dt) override;
    LRESULT handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) override;
    bool on_key(UINT vk, bool down, bool repeat) override;
    bool on_context_menu(POINT screen, float x, float y, Widget* w) override;

private:
    void build();
    void on_app_event(int e);
    void apply_mode();                 // mini / normal layout after App::mini_mode() changed
    void update_texts();               // tooltips + strings that depend on the UI language
    void update_title();
    void update_format();
    void update_state();
    void update_volume(bool osd);
    void update_toggles();
    void update_play_mode();
    void update_time(bool force);
    void update_animation_state();
    void volume_step(float delta);
    void seek_by(double delta);
    void toggle_remaining();
    void show_menu_below(Widget* w);

    // Geometry (DIPs).
    D2D1_RECT_F lcd_rect() const;
    D2D1_RECT_F time_rect() const;     // big digits (+ remaining minus sign)
    D2D1_RECT_F total_rect() const;    // small total duration
    D2D1_RECT_F spec_rect() const;
    D2D1_RECT_F format_rect() const;
    D2D1_RECT_F mode_icon_rect() const;
    D2D1_RECT_F state_icon_rect() const;
    D2D1_RECT_F mini_progress_rect() const;
    void paint_lcd(ID2D1RenderTarget* rt);
    void paint_mini_lcd(ID2D1RenderTarget* rt);

    int token_ = 0;
    bool mini_ = false;
    bool show_remaining_ = false;
    bool topmost_applied_ = false;

    // Widgets (owned by SkinWindow).
    Widget* logo_ = nullptr;
    Marquee* marquee_ = nullptr;
    Button *menu_ = nullptr, *mini_btn_ = nullptr, *min_btn_ = nullptr, *close_ = nullptr, *restore_ = nullptr;
    Widget* time_hit_ = nullptr;
    Button* mute_ = nullptr;
    Slider* volume_ = nullptr;
    Button* toggles_[4] = {};
    SeekBar* seek_ = nullptr;
    Button *open_ = nullptr, *prev_ = nullptr, *play_ = nullptr, *next_ = nullptr, *stop_ = nullptr,
           *mode_ = nullptr;

    // Cached display state (no per-frame allocation).
    int state_ = 0;                    // PlayState as int
    bool has_track_ = false;
    uint64_t track_id_ = 0;            // now-playing id the title/format were built for
    double duration_ = 0;
    double preview_ = -1;              // seek preview position (seconds) or -1
    wchar_t time_buf_[16] = {};        // currently shown big time ("03:34")
    wchar_t total_buf_[16] = {};       // total duration ("04:41")
    bool time_minus_ = false;
    float progress_ = 0;               // mini mode progress 0..1
    std::wstring format_text_;
    std::wstring message_;             // OSD (volume, App messages); empty = format line
    float last_volume_ = -1;
    bool last_muted_ = false;
    float wheel_acc_ = 0;

    dsp::SpectrumAnalyzer spectrum_{20};
    std::array<float, 2048> samples_{};
};

}  // namespace wp
