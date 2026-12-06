#pragma once
// SkinWindow: base class of every player window. Borderless (no native
// caption) but keeps the DWM shadow, square corners (Win11 rounding off), taskbar
// minimise/restore animations and the Alt+Space system menu. Renders with an
// ID2D1HwndRenderTarget in DIPs (Per-Monitor-V2 aware), repaints only on
// WM_PAINT / invalidate(), owns its widgets, a native tooltip, and a ~30 Hz
// coalescable animation timer that only runs while something animates and
// the window is really visible.

#include "widgets.h"

#include <memory>
#include <vector>

namespace wp {

class SkinWindow {
public:
    SkinWindow();
    SkinWindow(const SkinWindow&) = delete;
    SkinWindow& operator=(const SkinWindow&) = delete;
    virtual ~SkinWindow();

    // rect: left/top = screen position in physical pixels (CW_USEDEFAULT in
    // left = centre on the primary work area); width/height (right-left,
    // bottom-top) in DIPs, scaled by the DPI of the monitor the window lands on.
    // The window is created hidden; call show(). owner = main window for
    // tool windows (minimise together, stay above it, no taskbar button).
    bool create(const wchar_t* title, RECT rect, HWND owner, bool resizable, bool topmost);
    void destroy();
    HWND hwnd() const { return hwnd_; }

    void show(bool activate = true);
    void hide();
    bool visible() const;
    void set_topmost(bool on);
    void set_title(const wchar_t* title);

    // ---- DPI / geometry ----
    UINT dpi() const { return dpi_; }
    float scale() const { return dpi_ / 96.0f; }
    float to_dips(int px) const { return px / scale(); }
    int to_px(float dips) const;
    D2D1_SIZE_F client_size() const { return size_; }   // DIPs
    D2D1_RECT_F client_rect() const { return D2D1_RECT_F{0, 0, size_.width, size_.height}; }
    RECT window_rect() const;                            // screen px
    void set_size(float w_dips, float h_dips);   // the only way to resize a fixed-size window
    void move_to(int x_px, int y_px);
    void set_min_size(float w_dips, float h_dips) { min_w_ = w_dips; min_h_ = h_dips; }
    bool resizable() const { return resizable_; }
    // Toggle the resize border at runtime (e.g. a compact mode).
    void set_resizable(bool on) { resizable_ = on; }

    // ---- maximise (resizable windows only) ----
    // Call before create() to allow maximising (WS_MAXIMIZEBOX, SC_MAXIMIZE,
    // title-bar double-click, Aero Snap). May be switched off/on later (e.g.
    // a compact mode). The window then maximises to the monitor work area
    // with no off-screen border. Default off (fixed-size tool windows).
    void set_maximizable(bool on);
    bool maximizable() const { return maximizable_; }
    bool maximized() const;
    void toggle_maximize();   // maximise <-> restore
    // The widget acting as maximise button: WM_NCHITTEST returns HTMAXBUTTON
    // over it so Windows 11 shows the Snap layouts flyout; hover/press/click
    // are still delivered to the widget as usual.
    void set_maximize_widget(Widget* w) { max_widget_ = w; }
    bool has_focus() const { return focused_; }
    bool active() const { return active_; }
    // Corner radius used for the body: 0 (the look is rectangular; DWM
    // rounding is switched off). Kept for callers that pass it on.
    float corner_radius() const;

    // ---- painting ----
    void invalidate();                         // whole window
    void invalidate(const D2D1_RECT_F& dips);  // part of it
    skin::Canvas& canvas() { return canvas_; }
    // Area being repainted (DIPs) during paint(); skip work outside it.
    const D2D1_RECT_F& paint_clip() const { return clip_; }

    // ---- widgets (owned) ----
    template <class T, class... A>
    T* add(A&&... args) {
        auto w = std::make_unique<T>(std::forward<A>(args)...);
        T* raw = w.get();
        add_widget(std::move(w));
        return raw;
    }
    Widget* add_widget(std::unique_ptr<Widget> w);
    void remove_widget(Widget* w);
    Widget* widget_at(float x, float y) const;   // top-most visible widget accepting the point
    const std::vector<std::unique_ptr<Widget>>& widgets() const { return widgets_; }
    void refresh_tooltip();   // re-query the hovered widget's tooltip text now

    // ---- animation ----
    void start_animation();   // request ticks (e.g. while playing)
    void stop_animation();
    bool animation_requested() const { return anim_requested_; }
    bool animating() const { return timer_on_; }
    void update_animation();  // re-evaluate timer state (widgets/visibility)
    // Visible, not minimised and not DWM-cloaked (other virtual desktop...).
    bool is_really_visible() const;

protected:
    // Overridables ------------------------------------------------------------
    // Default: window body + widgets.
    virtual void paint(ID2D1RenderTarget* rt);
    // Called on create and every resize/DPI change (client size in DIPs).
    virtual void layout(float w, float h) {}
    // Animation tick (seconds since last tick, clamped to 0.1).
    virtual void on_tick(float dt) {}
    // Raw message hook, called first for every message. Set handled = true
    // to return the result without default processing.
    virtual LRESULT handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) { return 0; }
    // Hit test for a client point in DIPs: HTCLIENT or HTCAPTION (drag).
    // Default: HTCLIENT on an enabled widget, else HTCAPTION.
    virtual LRESULT hit_test(float x, float y) const;
    // Device resources depending on the render target were dropped.
    virtual void on_device_lost() {}
    // WM_KEYDOWN / WM_KEYUP while the window has keyboard focus (child
    // controls such as a search EDIT get their own keys). repeat = auto-repeat.
    // Return true if handled.
    virtual bool on_key(UINT vk, bool down, bool repeat) { return false; }
    virtual void on_focus_changed(bool focused) {}
    // Right click / menu key (WM_CONTEXTMENU) anywhere in the window,
    // including draggable background. screen = where to show the menu;
    // x/y = client DIPs (-1 when invoked from the keyboard); w = widget under
    // the point or null. Return false for the default (system menu).
    virtual bool on_context_menu(POINT screen, float x, float y, Widget* w) { return false; }

    void paint_body(ID2D1RenderTarget* rt);      // window background
    void paint_widgets(ID2D1RenderTarget* rt);   // all visible widgets inside the clip
    SkinState skin_state() { return SkinState{canvas_, active_}; }

private:
    friend class Widget;
    static LRESULT CALLBACK wndproc(HWND h, UINT msg, WPARAM wp, LPARAM lp);
    LRESULT on_message(UINT msg, WPARAM wp, LPARAM lp);
    void on_paint();
    bool ensure_target();
    void discard_target();
    void apply_frame();
    void update_region();
    void set_hover(Widget* w);
    void mouse_move(float x, float y);
    void mouse_down(float x, float y, bool dbl);
    void mouse_up(float x, float y);
    void cancel_press();
    void create_tooltip();
    void tip_hover_changed();
    void tip_show();
    void tip_hide();
    void set_timer(bool on);
    void widget_changed(Widget* w);
    bool over_max_widget(float x, float y) const;

    HWND hwnd_ = nullptr;
    UINT dpi_ = 96;
    D2D1_SIZE_F size_{0, 0};
    float min_w_ = 80, min_h_ = 24;
    bool resizable_ = false;
    bool maximizable_ = false;
    bool active_ = false;
    bool focused_ = false;
    bool internal_size_ = false;   // set_size()/DPI change in progress (fixed-size windows)
    bool rounded_by_dwm_ = false;
    float corner_radius_ = 0.0f;
    int rgn_w_ = 0, rgn_h_ = 0;   // size the window region was built for (pre-Win11)
    Microsoft::WRL::ComPtr<ID2D1HwndRenderTarget> rt_;
    skin::Canvas canvas_;
    D2D1_RECT_F clip_{0, 0, 0, 0};
    bool full_paint_ = true;

    std::vector<std::unique_ptr<Widget>> widgets_;
    Widget* hover_ = nullptr;
    Widget* pressed_ = nullptr;
    bool tracking_leave_ = false;

    HWND tip_ = nullptr;
    Widget* tip_widget_ = nullptr;
    bool tip_visible_ = false;
    std::wstring tip_text_;
    POINT tip_pos_{-100000, -100000};

    bool anim_requested_ = false;
    bool timer_on_ = false;
    bool probe_on_ = false;
    LARGE_INTEGER last_tick_{};

    Widget* max_widget_ = nullptr;
    bool nc_tracking_ = false;   // TrackMouseEvent(TME_NONCLIENT) over the maximise button
};

}  // namespace wp
