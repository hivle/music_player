#include "main_window.h"

#include "app.h"
#include "dock.h"
#include "i18n.h"

#include "../core/text.h"

#include <shellapi.h>
#include <windowsx.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cwchar>
#include <cwctype>

namespace wp {

using skin::Icon;

namespace {

constexpr float kMainW = 380, kMainH = 136;
constexpr float kMiniW = 320, kMiniH = 34;
constexpr UINT_PTR kTimerOsd = 0x4D41;   // one-shot: clears the LCD message
constexpr float kVolumeStep = 0.05f;

// ---- small custom widgets ------------------------------------------------------

// App glyph: a glossy accent orb with two beamed notes. Click = main menu.
class LogoWidget : public Widget {
public:
    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        skin::Canvas& c = s.canvas;
        const skin::Palette& p = skin::palette();
        const float cx = (rect.left + rect.right) * 0.5f, cy = (rect.top + rect.bottom) * 0.5f;
        const float R = std::min(skin::width(rect), skin::height(rect)) * 0.5f;
        if (hovered || pressed) {
            const D2D1_GRADIENT_STOP gs[2] = {{0.0f, skin::alpha(p.accent, 0.45f)}, {1.0f, skin::alpha(p.accent, 0)}};
            const float g = R * 1.6f;
            rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(cx, cy), g, g), c.radial(D2D1::Point2F(cx, cy), {0, 0}, g, g, gs, 2));
        }
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(cx, cy + 0.5f), R, R), c.solid(skin::rgb(0x05080B)));
        const D2D1_GRADIENT_STOP body[3] = {{0.0f, skin::mix(p.accent, skin::white(1), 0.45f)},
                                            {0.55f, p.accent},
                                            {1.0f, skin::mix(p.accent_deep, skin::black(1), 0.25f)}};
        const float r1 = R - 0.8f;
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(cx, cy), r1, r1),
                        c.radial(D2D1::Point2F(cx, cy - r1 * 0.45f), {0, 0}, r1 * 1.5f, r1 * 1.6f, body, 3));
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(cx, cy - r1 * 0.45f), r1 * 0.72f, r1 * 0.45f),
                        c.vgrad(cy - r1, cy, skin::white(pressed ? 0.3f : 0.6f), skin::white(0.04f)));
        // Notes (dark ink so they read on the bright orb).
        ID2D1Brush* ink = c.solid(skin::rgb(0x06223A, 0.92f));
        const float u = R / 8.0f;
        const float hx1 = cx - 3.0f * u, hy1 = cy + 3.2f * u, hx2 = cx + 2.6f * u, hy2 = cy + 2.2f * u;
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(hx1, hy1), 1.9f * u, 1.45f * u), ink);
        rt->FillEllipse(D2D1::Ellipse(D2D1::Point2F(hx2, hy2), 1.9f * u, 1.45f * u), ink);
        const float sw = std::max(0.9f, 0.85f * u);
        const float s1 = hx1 + 1.9f * u - sw * 0.5f, s2 = hx2 + 1.9f * u - sw * 0.5f;
        const float t1 = cy - 3.6f * u, t2 = cy - 4.6f * u;
        rt->DrawLine(D2D1::Point2F(s1, hy1), D2D1::Point2F(s1, t1), ink, sw);
        rt->DrawLine(D2D1::Point2F(s2, hy2), D2D1::Point2F(s2, t2), ink, sw);
        rt->DrawLine(D2D1::Point2F(s1 - sw * 0.5f, t1 + 0.6f * u), D2D1::Point2F(s2 + sw * 0.5f, t2 + 0.6f * u), ink,
                     1.6f * u);
        rt->DrawEllipse(D2D1::Ellipse(D2D1::Point2F(cx, cy), r1, r1), c.solid(skin::white(0.25f)), 0.6f);
    }
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 7, 7); }
    void on_mouse_up(float x, float y, bool inside) override {
        if (inside && on_click) on_click();
    }
};

// Title-bar button; `danger` = red background on hover (close).
class CaptionButton : public Button {
public:
    CaptionButton(Icon i, bool danger) : Button(ButtonStyle::Flat, i), danger_(danger) { icon_size = 12; }
    void paint(ID2D1RenderTarget* rt, const SkinState& s) override {
        const skin::BtnState st = state();
        if (!danger_ || (st != skin::BtnState::Hover && st != skin::BtnState::Pressed)) {
            Button::paint(rt, s);
            return;
        }
        skin::Canvas& c = s.canvas;
        const D2D1_ROUNDED_RECT b{skin::inflate(rect, -0.5f, -0.5f), 3.0f, 3.0f};
        const bool down = st == skin::BtnState::Pressed;
        rt->FillRoundedRectangle(b, c.vgrad(rect.top, rect.bottom, skin::rgb(down ? 0xA82828 : 0xE5524A),
                                            skin::rgb(down ? 0x7E1C1C : 0xB52D2A)));
        rt->FillRoundedRectangle(D2D1_ROUNDED_RECT{skin::rect(rect.left + 1, rect.top + 1, rect.right - 1,
                                                              rect.top + skin::height(rect) * 0.5f),
                                                   2.5f, 2.5f},
                                 c.solid(skin::white(down ? 0.05f : 0.16f)));
        rt->DrawRoundedRectangle(b, c.solid(skin::black(0.45f)), 1.0f);
        skin::draw_icon(c, icon, rect, skin::white(1), icon_size);
    }

private:
    bool danger_;
};

// Invisible click target (the LCD time). Painting is done by the window.
class HotArea : public Widget {
public:
    void paint(ID2D1RenderTarget*, const SkinState&) override {}
    bool hit_test(float x, float y) const override { return enabled && on_click && skin::contains(rect, x, y); }
    D2D1_RECT_F paint_bounds() const override { return rect; }
    void on_mouse_up(float x, float y, bool inside) override {
        if (inside && on_click) on_click();
    }
};

// Seek bar that reports a cancelled drag (capture lost) so the LCD preview ends.
class MainSeekBar : public SeekBar {
public:
    std::function<void()> on_cancel;
    void on_capture_lost() override {
        const bool was = dragging();
        SeekBar::on_capture_lost();
        if (was && on_cancel) on_cancel();
    }
};

// ---- helpers ------------------------------------------------------------------

// "03:34" / "1:02:05" into out (cap ≥ 16).
void clock_text(wchar_t* out, size_t cap, double seconds) {
    if (!(seconds >= 0)) seconds = 0;
    const long s = static_cast<long>(seconds);
    if (s >= 3600)
        std::swprintf(out, cap, L"%ld:%02ld:%02ld", s / 3600, (s / 60) % 60, s % 60);
    else
        std::swprintf(out, cap, L"%02ld:%02ld", s / 60, s % 60);
}

Icon play_mode_icon(PlayMode m) {
    switch (m) {
        case PlayMode::Sequential: return Icon::Sequential;
        case PlayMode::RepeatOne: return Icon::RepeatOne;
        case PlayMode::Shuffle: return Icon::Shuffle;
        case PlayMode::RepeatAll:
        default: return Icon::RepeatAll;
    }
}

const wchar_t* play_mode_label(PlayMode m) {
    switch (m) {
        case PlayMode::Sequential: return T(L"Sequential", L"顺序播放");
        case PlayMode::RepeatOne: return T(L"Repeat one", L"单曲循环");
        case PlayMode::Shuffle: return T(L"Shuffle", L"随机播放");
        case PlayMode::RepeatAll:
        default: return T(L"Repeat all", L"列表循环");
    }
}

PlayMode next_play_mode(PlayMode m) {
    switch (m) {
        case PlayMode::Sequential: return PlayMode::RepeatAll;
        case PlayMode::RepeatAll: return PlayMode::RepeatOne;
        case PlayMode::RepeatOne: return PlayMode::Shuffle;
        case PlayMode::Shuffle:
        default: return PlayMode::Sequential;
    }
}

Icon volume_icon(float v, bool muted) {
    if (muted) return Icon::Mute;
    if (v < 0.005f) return Icon::Volume0;
    if (v < 0.34f) return Icon::Volume1;
    if (v < 0.67f) return Icon::Volume2;
    return Icon::Volume3;
}

std::wstring file_extension_upper(const std::string& path) {
    const size_t dot = path.find_last_of('.');
    const size_t slash = path.find_last_of("/\\");
    if (dot == std::string::npos || (slash != std::string::npos && dot < slash)) return {};
    std::wstring e = text::widen(path.substr(dot + 1));
    for (wchar_t& ch : e) ch = static_cast<wchar_t>(std::towupper(ch));
    return e;
}

const gfx::TextStyle& lcd_text_style() {
    static const gfx::TextStyle s(gfx::pt(7.5f));
    return s;
}

}  // namespace

// =============================================================================
// construction
// =============================================================================

MainWindow::MainWindow() = default;

MainWindow::~MainWindow() {
    if (token_) App::get().unsubscribe(token_);
    token_ = 0;
    if (hwnd()) KillTimer(hwnd(), kTimerOsd);
    destroy();
}

void MainWindow::build() {
    App& app = App::get();

    auto logo = std::make_unique<LogoWidget>();
    logo_ = add_widget(std::move(logo));
    logo_->on_click = [this] { show_menu_below(logo_); };

    marquee_ = add<Marquee>(gfx::TextStyle(gfx::pt(9)).bold(DWRITE_FONT_WEIGHT_SEMI_BOLD));
    marquee_->speed = 26.0f;

    menu_ = add<CaptionButton>(Icon::Menu, false);
    menu_->on_click = [this] { show_menu_below(menu_); };
    mini_btn_ = add<CaptionButton>(Icon::MiniMode, false);
    mini_btn_->on_click = [] { App::get().set_mini_mode(true); };
    min_btn_ = add<CaptionButton>(Icon::Minimize, false);
    min_btn_->on_click = [this] {
        if (App::get().settings().get_bool("general.minimize_to_tray"))
            App::get().minimize_to_tray();
        else
            ShowWindow(hwnd(), SW_MINIMIZE);
    };
    close_ = add<CaptionButton>(Icon::Close, true);
    close_->on_click = [] { App::get().on_main_close(); };
    restore_ = add<CaptionButton>(Icon::Restore, false);
    restore_->on_click = [] { App::get().set_mini_mode(false); };

    time_hit_ = add_widget(std::make_unique<HotArea>());
    time_hit_->on_click = [this] { toggle_remaining(); };

    mute_ = add<Button>(ButtonStyle::Flat, Icon::Volume2);
    mute_->icon_size = 15;
    mute_->on_click = [] { App::get().set_muted(!App::get().muted()); };
    volume_ = add<Slider>(false);
    volume_->default_value = 0.8f;
    volume_->step = kVolumeStep;
    volume_->on_change = [this](float v, bool dragging) {
        App& a = App::get();
        if (a.muted() && v > 0.0f) a.set_muted(false);
        a.set_volume(v);
        update_volume(true);
    };

    const wchar_t* labels[4] = {L"PL", L"LRC", L"EQ", L""};
    for (int i = 0; i < 4; ++i) {
        auto* t = add<ToggleButton>(i == 3 ? Icon::DesktopLyrics : Icon::None, labels[i]);
        t->toggle = false;   // state always mirrors App (set on WindowsChanged)
        t->text_style = gfx::TextStyle(gfx::pt(7.5f)).bold().center();
        t->icon_size = 14;
        toggles_[i] = t;
    }
    toggles_[0]->on_click = [this] { App::get().show_playlist(!App::get().playlist_visible()); update_toggles(); };
    toggles_[1]->on_click = [this] { App::get().show_lyrics(!App::get().lyrics_visible()); update_toggles(); };
    toggles_[2]->on_click = [this] { App::get().show_eq(!App::get().eq_visible()); update_toggles(); };
    toggles_[3]->on_click = [this] {
        App::get().show_desktop_lyrics(!App::get().desktop_lyrics_visible());
        update_toggles();
    };

    auto seek = std::make_unique<MainSeekBar>();
    MainSeekBar* sb = seek.get();
    seek_ = sb;
    add_widget(std::move(seek));
    seek_->format_tooltip = [this](float p) {
        if (duration_ <= 0) return std::wstring();
        std::wstring s = text::widen(text::format_time(p * duration_));
        s += L" / ";
        s += text::widen(text::format_time(duration_));
        return s;
    };
    seek_->on_preview = [this](float p) {
        preview_ = std::clamp(static_cast<double>(p) * duration_, 0.0, duration_);
        update_time(true);
    };
    seek_->on_seek = [this](float p) {
        preview_ = -1;
        if (duration_ > 0) App::get().seek(std::clamp(static_cast<double>(p) * duration_, 0.0, duration_));
        update_time(true);
    };
    sb->on_cancel = [this] {
        preview_ = -1;
        update_time(true);
    };

    open_ = add<Button>(ButtonStyle::Flat, Icon::Open);
    open_->icon_size = 15;
    open_->on_click = [this] { App::get().open_files_dialog(hwnd(), true); };
    prev_ = add<Button>(ButtonStyle::Round, Icon::Prev);
    prev_->on_click = [] { App::get().prev(); };
    play_ = add<Button>(ButtonStyle::RoundLarge, Icon::Play);
    play_->on_click = [] { App::get().play_pause(); };
    next_ = add<Button>(ButtonStyle::Round, Icon::Next);
    next_->on_click = [] { App::get().next(); };
    stop_ = add<Button>(ButtonStyle::Round, Icon::Stop);
    stop_->on_click = [] { App::get().stop(); };
    mode_ = add<Button>(ButtonStyle::Flat, Icon::RepeatAll);
    mode_->icon_size = 15;
    mode_->on_click = [this] {
        App& a = App::get();
        a.set_play_mode(next_play_mode(a.play_mode()));
        update_play_mode();
        show_message(play_mode_label(a.play_mode()));
    };
    (void)app;
}

bool MainWindow::create() {
    if (hwnd()) return false;
    App& app = App::get();
    mini_ = app.mini_mode();
    show_remaining_ = app.settings().get_bool("main.show_remaining", false);
    if (!logo_) build();

    const float w = mini_ ? kMiniW : kMainW, h = mini_ ? kMiniH : kMainH;
    RECT r{static_cast<LONG>(CW_USEDEFAULT), 0, static_cast<LONG>(w), static_cast<LONG>(h)};
    RECT saved;
    bool docked = false;
    if (DockManager::parse(app.settings().get("main.window"), saved, docked)) {
        const RECT probe{saved.left, saved.top, saved.left + static_cast<LONG>(w), saved.top + static_cast<LONG>(h)};
        HMONITOR mon = MonitorFromRect(&probe, MONITOR_DEFAULTTONULL);
        MONITORINFO mi{};
        mi.cbSize = sizeof(mi);
        if (mon && GetMonitorInfoW(mon, &mi)) {
            RECT inter;
            // Keep at least a grabbable strip of the window on the work area.
            if (IntersectRect(&inter, &probe, &mi.rcWork) && inter.right - inter.left >= 40 &&
                inter.bottom - inter.top >= 20)
                r = RECT{saved.left, saved.top, saved.left + static_cast<LONG>(w), saved.top + static_cast<LONG>(h)};
        }
    }
    skin::set_accent(app.accent());
    if (!SkinWindow::create(L"WinPlayer", r, nullptr, false, app.topmost())) return false;
    topmost_applied_ = app.topmost();
    app.dock().set_main(this);
    DragAcceptFiles(hwnd(), TRUE);
    token_ = app.subscribe([this](AppEvent e) { on_app_event(static_cast<int>(e)); });
    last_volume_ = -1;
    refresh();
    return true;
}

void MainWindow::save_state() {
    if (!hwnd()) return;
    Settings& s = App::get().settings();
    if (dock()) s.set("main.window", dock()->save(this));
    s.set_bool("main.show_remaining", show_remaining_);
}

// =============================================================================
// App state → widgets
// =============================================================================

void MainWindow::refresh() {
    if (!hwnd()) return;
    apply_mode();
    update_texts();
    update_title();
    update_format();
    update_volume(false);
    update_toggles();
    update_play_mode();
    update_state();
    invalidate();
}

void MainWindow::on_app_event(int ev) {
    if (!hwnd()) return;
    switch (static_cast<AppEvent>(ev)) {
        case AppEvent::TrackChanged:
            update_title();
            update_format();
            update_state();
            break;
        case AppEvent::PlayStateChanged:
            update_format();
            update_state();
            break;
        case AppEvent::VolumeChanged: update_volume(true); break;
        case AppEvent::PlayModeChanged: update_play_mode(); break;
        case AppEvent::WindowsChanged: {
            update_toggles();
            apply_mode();
            const bool top = App::get().topmost();
            if (top != topmost_applied_) {
                topmost_applied_ = top;
                set_topmost(top);
            }
            update_animation_state();
            break;
        }
        case AppEvent::SettingsChanged:
            skin::set_accent(App::get().accent());
            update_texts();
            update_title();
            update_format();
            invalidate();
            break;
        default: break;
    }
}

void MainWindow::apply_mode() {
    const bool m = App::get().mini_mode();
    const bool changed = m != mini_;
    mini_ = m;
    // Normal-only widgets.
    Widget* normal[] = {menu_, mini_btn_, min_btn_, close_, mute_, volume_, toggles_[0], toggles_[1],
                        toggles_[2], toggles_[3], seek_, open_, stop_, mode_};
    for (Widget* w : normal) w->set_visible(!mini_);
    restore_->set_visible(mini_);
    const D2D1_SIZE_F want{mini_ ? kMiniW : kMainW, mini_ ? kMiniH : kMainH};
    const D2D1_SIZE_F cur = client_size();
    if (std::fabs(cur.width - want.width) > 0.5f || std::fabs(cur.height - want.height) > 0.5f)
        set_size(want.width, want.height);   // → layout() via WM_SIZE
    else if (changed)
        layout(cur.width, cur.height);
    if (changed) {
        // Stop decaying a spectrum that is no longer shown.
        update_time(true);
        update_animation_state();
        invalidate();
        save_state();
    }
}

void MainWindow::update_texts() {
    menu_->set_tooltip(T(L"Main menu", L"主菜单"));
    mini_btn_->set_tooltip(T(L"Mini mode (Ctrl+M)", L"迷你模式 (Ctrl+M)"));
    min_btn_->set_tooltip(T(L"Minimise", L"最小化"));
    close_->set_tooltip(T(L"Close", L"关闭"));
    restore_->set_tooltip(T(L"Restore full player (Ctrl+M)", L"恢复完整模式 (Ctrl+M)"));
    logo_->set_tooltip(L"WinPlayer");
    time_hit_->set_tooltip(T(L"Click: elapsed / remaining time", L"单击切换已播放 / 剩余时间"));
    volume_->set_tooltip(T(L"Volume (wheel; double-click = 80%)", L"音量（滚轮调节，双击 = 80%）"));
    toggles_[0]->set_tooltip(T(L"Playlist (Ctrl+P)", L"播放列表 (Ctrl+P)"));
    toggles_[1]->set_tooltip(T(L"Lyrics (Ctrl+L)", L"歌词 (Ctrl+L)"));
    toggles_[2]->set_tooltip(T(L"Equalizer (Ctrl+E)", L"均衡器 (Ctrl+E)"));
    toggles_[3]->set_tooltip(T(L"Desktop lyrics (Ctrl+D)", L"桌面歌词 (Ctrl+D)"));
    open_->set_tooltip(T(L"Open files (Ctrl+O)", L"打开文件 (Ctrl+O)"));
    prev_->set_tooltip(T(L"Previous (Ctrl+←)", L"上一首 (Ctrl+←)"));
    next_->set_tooltip(T(L"Next (Ctrl+→)", L"下一首 (Ctrl+→)"));
    stop_->set_tooltip(T(L"Stop", L"停止"));
    update_play_mode();
    update_volume(false);
    play_->set_tooltip(state_ == static_cast<int>(PlayState::Playing) ? T(L"Pause (Space)", L"暂停 (空格)")
                                                                      : T(L"Play (Space)", L"播放 (空格)"));
}

void MainWindow::update_title() {
    const TrackInfo* t = App::get().now_playing();
    has_track_ = t != nullptr;
    track_id_ = t ? t->id : 0;
    std::wstring s;
    if (t) {
        if (!t->artist.empty() && !t->title.empty()) {
            s = text::widen(t->artist);
            s += L" – ";
            s += text::widen(t->title);
        } else {
            s = text::widen(t->display_name());
        }
    }
    const bool none = s.empty();
    marquee_->role = none ? skin::Role::Text2 : skin::Role::Text;
    marquee_->set_text(none ? std::wstring_view(L"WinPlayer") : std::wstring_view(s));
    marquee_->invalidate();
    set_title(none ? L"WinPlayer" : (s + L" - WinPlayer").c_str());
}

void MainWindow::update_format() {
    App& a = App::get();
    const TrackInfo* t = a.now_playing();
    std::wstring f;
    if (!t) {
        f = T(L"Drop music here or press Ctrl+O", L"拖放音乐到这里，或按 Ctrl+O 打开");
    } else {
        const StreamInfo si = a.stream_info();
        std::wstring codec = si.codec.empty() ? file_extension_upper(t->path) : text::widen(si.codec);
        for (wchar_t& ch : codec) ch = static_cast<wchar_t>(std::towupper(ch));
        const int kbps = si.bitrate_kbps > 0 ? si.bitrate_kbps : t->bitrate;
        const unsigned rate = si.sample_rate ? si.sample_rate : static_cast<unsigned>(std::max(0, t->sample_rate));
        const unsigned ch = si.channels ? si.channels : static_cast<unsigned>(std::max(0, t->channels));
        wchar_t buf[48];
        auto sep = [&f] {
            if (!f.empty()) f += L" · ";
        };
        f = codec;
        if (kbps > 0) {
            sep();
            std::swprintf(buf, 48, L"%d kbps", kbps);
            f += buf;
        }
        if (rate > 0) {
            sep();
            std::swprintf(buf, 48, L"%g kHz", rate / 1000.0);
            f += buf;
        }
        if (ch > 0) {
            sep();
            if (ch == 1)
                f += T(L"Mono", L"单声道");
            else if (ch == 2)
                f += T(L"Stereo", L"立体声");
            else if (ch == 6)
                f += L"5.1";
            else if (ch == 8)
                f += L"7.1";
            else {
                std::swprintf(buf, 48, T(L"%u ch", L"%u 声道"), ch);
                f += buf;
            }
        }
        if (f.empty()) f = T(L"Unknown format", L"未知格式");
    }
    if (f != format_text_) {
        format_text_ = std::move(f);
        if (!mini_) invalidate(format_rect());
    }
}

void MainWindow::update_state() {
    App& a = App::get();
    const PlayState st = a.state();
    const int s = static_cast<int>(st);
    const TrackInfo* np = a.now_playing();
    has_track_ = np != nullptr;
    if ((np ? np->id : 0) != track_id_) {   // track changed without TrackChanged (robustness)
        update_title();
        update_format();
    }
    if (s != state_) {
        state_ = s;
        if (!mini_) invalidate(state_icon_rect());
    }
    const bool playing = st == PlayState::Playing;
    play_->set_icon(playing ? Icon::Pause : Icon::Play);
    play_->set_tooltip(playing ? T(L"Pause (Space)", L"暂停 (空格)") : T(L"Play (Space)", L"播放 (空格)"));
    stop_->set_enabled(st != PlayState::Stopped);
    marquee_->set_active(playing);
    const double d = has_track_ ? a.duration() : 0.0;
    if (d != duration_) {
        duration_ = d;
        if (!mini_) invalidate(total_rect());
    }
    if (duration_ > 0)
        clock_text(total_buf_, 16, duration_);
    else
        total_buf_[0] = 0;
    seek_->set_enabled(st != PlayState::Stopped && duration_ > 0);
    if (st == PlayState::Stopped) seek_->set_value(0);
    update_time(true);
    update_animation_state();
}

void MainWindow::update_volume(bool osd) {
    App& a = App::get();
    const float v = a.volume();
    const bool m = a.muted();
    volume_->set_value(v);
    mute_->set_icon(volume_icon(v, m));
    mute_->checked = false;
    wchar_t tip[64];
    std::swprintf(tip, 64, m ? T(L"Unmute (M) — volume %d%%", L"取消静音 (M) — 音量 %d%%")
                             : T(L"Mute (M) — volume %d%%", L"静音 (M) — 音量 %d%%"),
                  static_cast<int>(std::lround(v * 100)));
    if (mute_->tooltip != tip) mute_->set_tooltip(tip);
    if (osd && last_volume_ >= 0 && IsWindowVisible(hwnd()) && (std::fabs(v - last_volume_) > 0.001f || m != last_muted_)) {
        wchar_t buf[48];
        if (m)
            std::swprintf(buf, 48, L"%ls", T(L"Muted", L"静音"));
        else
            std::swprintf(buf, 48, T(L"Volume %d%%", L"音量 %d%%"), static_cast<int>(std::lround(v * 100)));
        show_message(buf, 1200);
    }
    last_volume_ = v;
    last_muted_ = m;
}

void MainWindow::update_toggles() {
    App& a = App::get();
    toggles_[0]->set_checked(a.playlist_visible());
    toggles_[1]->set_checked(a.lyrics_visible());
    toggles_[2]->set_checked(a.eq_visible());
    toggles_[3]->set_checked(a.desktop_lyrics_visible());
}

void MainWindow::update_play_mode() {
    const PlayMode m = App::get().play_mode();
    if (mode_->icon != play_mode_icon(m) && !mini_) invalidate(mode_icon_rect());
    mode_->set_icon(play_mode_icon(m));
    std::wstring tip = T(L"Play mode: ", L"播放模式：");
    tip += play_mode_label(m);
    if (tip != mode_->tooltip) mode_->set_tooltip(tip);
}

// Shown time: preview while dragging the seek bar, else the engine position.
void MainWindow::update_time(bool force) {
    App& a = App::get();
    const PlayState st = static_cast<PlayState>(state_);
    wchar_t buf[16];
    bool minus = false;
    double pos = 0;
    if (!has_track_) {
        std::wcscpy(buf, L"--:--");
    } else {
        pos = preview_ >= 0 ? preview_ : (st == PlayState::Stopped ? 0.0 : a.position());
        if (show_remaining_ && duration_ > 0) {
            minus = true;
            clock_text(buf, 16, std::ceil(std::max(0.0, duration_ - pos) - 1e-6));
        } else {
            clock_text(buf, 16, std::floor(pos + 1e-6));
        }
        if (st != PlayState::Stopped && preview_ < 0 && duration_ > 0) seek_->set_value(static_cast<float>(pos / duration_));
    }
    if (force || minus != time_minus_ || std::wcscmp(buf, time_buf_) != 0) {
        std::wcscpy(time_buf_, buf);
        time_minus_ = minus;
        invalidate(time_rect());
    }
    // Mini-mode progress line.
    const float prog = duration_ > 0 && has_track_ ? static_cast<float>(std::clamp(pos / duration_, 0.0, 1.0)) : 0.0f;
    if (force || std::fabs(prog - progress_) * skin::width(mini_progress_rect()) >= 0.25f) {
        progress_ = prog;
        if (mini_) invalidate(skin::inflate(mini_progress_rect(), 1, 1));
    }
}

void MainWindow::update_animation_state() {
    const bool want = App::get().animating() || (!mini_ && !spectrum_.idle());
    if (want != animation_requested()) {
        if (want)
            start_animation();
        else
            stop_animation();
    }
}

void MainWindow::show_message(std::wstring_view text, unsigned ms) {
    message_.assign(text.data(), text.size());
    if (hwnd()) {
        SetTimer(hwnd(), kTimerOsd, ms, nullptr);
        if (!mini_) invalidate(format_rect());
    }
}

// =============================================================================
// actions
// =============================================================================

void MainWindow::volume_step(float delta) {
    App& a = App::get();
    float v = std::clamp(a.volume() + delta, 0.0f, 1.0f);
    v = std::round(v * 100.0f) / 100.0f;
    if (delta > 0 && a.muted()) a.set_muted(false);
    a.set_volume(v);
    update_volume(true);
}

void MainWindow::seek_by(double delta) {
    App& a = App::get();
    if (a.state() == PlayState::Stopped) return;
    const double d = a.duration();
    if (d <= 0) return;
    a.seek(std::clamp(a.position() + delta, 0.0, std::max(0.0, d - 0.25)));
    update_time(true);
}

void MainWindow::toggle_remaining() {
    show_remaining_ = !show_remaining_;
    App::get().settings().set_bool("main.show_remaining", show_remaining_);
    update_time(true);
}

void MainWindow::show_menu_below(Widget* w) {
    POINT pt{to_px(w->rect.left), to_px(w->rect.bottom + 1)};
    ClientToScreen(hwnd(), &pt);
    App::get().show_main_menu(hwnd(), pt);
}

// =============================================================================
// layout / painting
// =============================================================================

D2D1_RECT_F MainWindow::lcd_rect() const {
    return mini_ ? skin::rect(166, 6, 212, 28) : skin::rect(8, 26, 252, 82);
}
D2D1_RECT_F MainWindow::state_icon_rect() const { return skin::rect(12, 31, 25, 44); }
D2D1_RECT_F MainWindow::time_rect() const {
    return mini_ ? skin::rect(168, 8, 210, 22) : skin::rect(26, 30, 110, 55);
}
D2D1_RECT_F MainWindow::total_rect() const { return skin::rect(110, 30, 142, 56); }
D2D1_RECT_F MainWindow::spec_rect() const { return skin::rect(146, 32, 245, 56); }
D2D1_RECT_F MainWindow::format_rect() const { return skin::rect(13, 62, 225, 78); }
D2D1_RECT_F MainWindow::mode_icon_rect() const { return skin::rect(228, 62, 245, 78); }
D2D1_RECT_F MainWindow::mini_progress_rect() const { return skin::rect(172, 23.5f, 206, 25.5f); }

void MainWindow::layout(float w, float h) {
    if (mini_) {
        logo_->set_rect(8, 9, 16, 16);
        marquee_->set_rect(skin::rect(30, 7, 160, 27));
        prev_->set_rect(218, 6, 22, 22);
        play_->set_rect(243, 3, 28, 28);
        next_->set_rect(274, 6, 22, 22);
        restore_->set_rect(w - 22, 8, 18, 18);
        time_hit_->set_rect(lcd_rect());
        return;
    }
    logo_->set_rect(7, 3, 16, 16);
    marquee_->set_rect(skin::rect(29, 2, w - 98, 21));
    menu_->set_rect(w - 94, 2, 21, 18);
    mini_btn_->set_rect(w - 71, 2, 21, 18);
    min_btn_->set_rect(w - 48, 2, 21, 18);
    close_->set_rect(w - 25, 2, 21, 18);
    restore_->set_rect(w - 22, 8, 18, 18);
    time_hit_->set_rect(skin::rect(26, 29, 142, 57));
    mute_->set_rect(256, 28, 22, 22);
    volume_->set_rect(skin::rect(280, 30, w - 9, 48));
    for (int i = 0; i < 4; ++i) toggles_[i]->set_rect(258 + i * 29.0f, 58, 27, 23);
    seek_->set_rect(skin::rect(8, 85, w - 8, 97));
    open_->set_rect(12, 105, 22, 22);
    // prev / play / next / stop centred as a group, 40 DIPs apart.
    const float gc = std::round(w * 0.5f) - 59;
    prev_->set_rect(gc - 12, 104, 24, 24);
    play_->set_rect(gc + 40 - 15, 101, 30, 30);
    next_->set_rect(gc + 80 - 12, 104, 24, 24);
    stop_->set_rect(gc + 118 - 11, 105, 22, 22);
    mode_->set_rect(w - 34, 105, 22, 22);
}

void MainWindow::paint(ID2D1RenderTarget* rt) {
    paint_body(rt);
    skin::Canvas& c = canvas();
    if (mini_) {
        if (skin::intersects(paint_clip(), skin::inflate(lcd_rect(), 2, 2))) paint_mini_lcd(rt);
    } else {
        const float w = client_size().width;
        if (paint_clip().top < 26) skin::draw_separator(c, D2D1::Point2F(6, 23), D2D1::Point2F(w - 6, 23));
        if (skin::intersects(paint_clip(), skin::inflate(lcd_rect(), 2, 2))) paint_lcd(rt);
    }
    paint_widgets(rt);
}

void MainWindow::paint_lcd(ID2D1RenderTarget* rt) {
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    const D2D1_RECT_F& clip = paint_clip();
    skin::draw_lcd(c, lcd_rect());
    const PlayState st = static_cast<PlayState>(state_);
    const D2D1_COLOR_F lit = p.lcd_lit;
    const D2D1_COLOR_F dim = skin::alpha(p.lcd_lit, 0.55f);

    // State icon column.
    if (skin::intersects(clip, state_icon_rect())) {
        const Icon si = st == PlayState::Playing ? Icon::Play : st == PlayState::Paused ? Icon::Pause : Icon::Stop;
        skin::draw_icon(c, si, state_icon_rect(), has_track_ ? lit : dim, 10);
    }

    // Big time (+ minus sign for remaining time).
    const D2D1_RECT_F tr = time_rect();
    if (skin::intersects(clip, tr)) {
        const bool preview = preview_ >= 0;
        const D2D1_COLOR_F on = preview ? skin::mix(lit, skin::white(1), 0.5f) : (has_track_ ? lit : dim);
        const float digits_left = tr.left + 8;
        if (time_minus_) {
            const float my = (tr.top + tr.bottom) * 0.5f;
            const D2D1_RECT_F bar = skin::rect(tr.left + 1.5f, my - 1.2f, tr.left + 6.5f, my + 1.2f);
            rt->FillRectangle(skin::inflate(bar, 0.8f, 0.8f), c.solid(skin::alpha(on, 0.16f)));
            rt->FillRectangle(bar, c.solid(on));
        }
        skin::draw_7seg(c, skin::rect(digits_left, tr.top, tr.right, tr.bottom), time_buf_, on, p.lcd_unlit, 0);
    }

    // Total duration, small, bottom-aligned with the big digits.
    const D2D1_RECT_F tot = total_rect();
    if (skin::intersects(clip, tot)) {
        if (total_buf_[0]) {
            const float hh = 9.0f;
            const D2D1_RECT_F tb = skin::rect(tot.left + 2, tr.bottom - hh - 0.5f, tot.right, tr.bottom - 0.5f);
            skin::draw_7seg(c, tb, total_buf_, skin::alpha(lit, 0.72f), skin::alpha(p.lcd_unlit, 0.7f), 0);
            // Divider tick between elapsed and total.
            rt->FillRectangle(skin::rect(tot.left + 2, tb.top - 4, tot.right - 4, tb.top - 3),
                              c.solid(skin::alpha(lit, 0.18f)));
        }
    }

    // Spectrum.
    const D2D1_RECT_F sr = spec_rect();
    if (skin::intersects(clip, sr)) {
        skin::draw_spectrum(c, sr, spectrum_.bars().data(), spectrum_.peaks().data(), spectrum_.bar_count(), 1.0f);
    }

    // Format line or transient message.
    const D2D1_RECT_F fr = format_rect();
    if (skin::intersects(clip, fr)) {
        const bool msg = !message_.empty();
        gfx::draw_text(rt, msg ? message_ : format_text_, fr, lcd_text_style(),
                       c.solid(msg ? skin::mix(lit, skin::white(1), 0.3f) : skin::alpha(lit, has_track_ ? 0.85f : 0.6f)));
    }
    if (skin::intersects(clip, mode_icon_rect()))
        skin::draw_icon(c, play_mode_icon(App::get().play_mode()), mode_icon_rect(), skin::alpha(lit, 0.8f), 12);
}

void MainWindow::paint_mini_lcd(ID2D1RenderTarget* rt) {
    skin::Canvas& c = canvas();
    const skin::Palette& p = skin::palette();
    const D2D1_RECT_F lr = lcd_rect();
    skin::draw_lcd(c, lr, 3);
    const D2D1_COLOR_F lit = has_track_ ? p.lcd_lit : skin::alpha(p.lcd_lit, 0.55f);
    D2D1_RECT_F tr = skin::rect(lr.left + 6, lr.top + 3, lr.right - 4, lr.top + 15);
    if (time_minus_) {
        const float my = (tr.top + tr.bottom) * 0.5f;
        rt->FillRectangle(skin::rect(tr.left - 2.5f, my - 0.8f, tr.left + 0.5f, my + 0.8f), c.solid(lit));
        tr.left += 2;
    }
    skin::draw_7seg(c, tr, time_buf_, lit, p.lcd_unlit, 1);
    const D2D1_RECT_F pr = mini_progress_rect();
    rt->FillRectangle(pr, c.solid(p.lcd_unlit));
    if (progress_ > 0)
        rt->FillRectangle(skin::rect(pr.left, pr.top, pr.left + skin::width(pr) * progress_, pr.bottom),
                          c.linear(D2D1::Point2F(pr.left, 0), D2D1::Point2F(pr.right, 0), p.accent_deep, p.lcd_lit));
}

// =============================================================================
// animation
// =============================================================================

void MainWindow::on_tick(float dt) {
    App& a = App::get();
    const PlayState st = a.state();
    // Duration may become known after TrackChanged (VBR scan, stream start).
    if (has_track_) {
        const double d = a.duration();
        if (d != duration_) update_state();
    }
    if (!mini_) {
        const bool was_idle = spectrum_.idle();
        uint32_t rate = 0;
        if (st == PlayState::Playing) rate = a.engine().visual_samples(samples_.data(), samples_.size());
        if (rate)
            spectrum_.update(samples_.data(), samples_.size(), rate, dt);
        else
            spectrum_.decay(dt);
        if (!(was_idle && spectrum_.idle())) invalidate(spec_rect());
    }
    if (st == PlayState::Playing) update_time(false);
    update_animation_state();
}

// =============================================================================
// input / messages
// =============================================================================

LRESULT MainWindow::handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) {
    App& app = App::get();
    if (app.handle_app_message(msg, wp, lp)) {
        handled = true;
        return 0;
    }
    switch (msg) {
        case WM_CLOSE:
            handled = true;
            app.on_main_close();
            return 0;
        case WM_TIMER:
            if (wp == kTimerOsd) {
                KillTimer(hwnd(), kTimerOsd);
                if (!message_.empty()) {
                    message_.clear();
                    if (!mini_) invalidate(format_rect());
                }
                handled = true;
            }
            return 0;
        case WM_MOUSEWHEEL: {
            POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            ScreenToClient(hwnd(), &pt);
            const float notches = GET_WHEEL_DELTA_WPARAM(wp) / static_cast<float>(WHEEL_DELTA);
            handled = true;
            Widget* w = widget_at(pt.x / scale(), pt.y / scale());
            if (w && w->enabled && w->on_wheel(notches)) return 0;
            if ((wheel_acc_ > 0) != (notches > 0)) wheel_acc_ = 0;
            wheel_acc_ += notches;
            const float whole = std::trunc(wheel_acc_);
            if (whole != 0) {
                wheel_acc_ -= whole;
                volume_step(whole * kVolumeStep);
            }
            return 0;
        }
        case WM_NCLBUTTONDBLCLK:
            if (wp == HTCAPTION) {
                handled = true;
                app.set_mini_mode(!app.mini_mode());
            }
            return 0;
        case WM_EXITSIZEMOVE:
            save_state();   // base class (dock) continues
            return 0;
        default: return 0;
    }
}

bool MainWindow::on_key(UINT vk, bool down, bool repeat) {
    if (!down) return false;
    App& a = App::get();
    const bool ctrl = GetKeyState(VK_CONTROL) < 0;
    const bool shift = GetKeyState(VK_SHIFT) < 0;
    if (shift) return false;
    switch (vk) {
        case VK_SPACE:
            if (!repeat && !ctrl) a.play_pause();
            return true;
        case VK_LEFT:
            if (ctrl) {
                if (!repeat) a.prev();
            } else {
                seek_by(-5);
            }
            return true;
        case VK_RIGHT:
            if (ctrl) {
                if (!repeat) a.next();
            } else {
                seek_by(5);
            }
            return true;
        case VK_UP: volume_step(kVolumeStep); return true;
        case VK_DOWN: volume_step(-kVolumeStep); return true;
        default: break;
    }
    if (repeat) return false;
    if (ctrl) {
        switch (vk) {
            case 'O': a.open_files_dialog(hwnd(), true); return true;
            case 'P': a.show_playlist(!a.playlist_visible()); update_toggles(); return true;
            case 'L': a.show_lyrics(!a.lyrics_visible()); update_toggles(); return true;
            case 'E': a.show_eq(!a.eq_visible()); update_toggles(); return true;
            case 'D': a.show_desktop_lyrics(!a.desktop_lyrics_visible()); update_toggles(); return true;
            case 'M': a.set_mini_mode(!a.mini_mode()); return true;
            case 'T': {
                a.set_topmost(!a.topmost());
                show_message(a.topmost() ? T(L"Always on top: on", L"总在最前：开") : T(L"Always on top: off", L"总在最前：关"));
                return true;
            }
            default: return false;
        }
    }
    if (vk == 'M') {
        a.set_muted(!a.muted());
        return true;
    }
    return false;
}

bool MainWindow::on_context_menu(POINT screen, float x, float y, Widget* w) {
    App::get().show_main_menu(hwnd(), screen);
    return true;
}

}  // namespace wp
