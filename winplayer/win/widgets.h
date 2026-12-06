#pragma once
// widgets: lightweight retained widgets drawn inside a SkinWindow. All
// coordinates are client DIPs. Widgets are owned by their SkinWindow
// (SkinWindow::add / add_widget) and receive mouse input from it; they never
// create HWNDs. Paint only touches cached brushes/layouts/geometries.

#include "skin.h"

#include <functional>
#include <string>
#include <string_view>

namespace wp {

class SkinWindow;

struct SkinState {
    skin::Canvas& canvas;
    bool active;          // the window is the active (foreground) window
};

class Widget {
public:
    Widget() = default;
    Widget(const Widget&) = delete;
    Widget& operator=(const Widget&) = delete;
    virtual ~Widget() = default;

    D2D1_RECT_F rect{0, 0, 0, 0};
    bool visible = true;
    bool enabled = true;
    bool hovered = false;    // maintained by SkinWindow
    bool pressed = false;    // maintained by SkinWindow (left button held, captured)
    std::wstring tooltip;
    int id = 0;
    std::function<void()> on_click;

    // Setters that also invalidate (and re-evaluate animation).
    void set_rect(const D2D1_RECT_F& r);
    void set_rect(float x, float y, float w, float h) { set_rect(D2D1_RECT_F{x, y, x + w, y + h}); }
    void set_visible(bool v);
    void set_enabled(bool e);
    void set_tooltip(std::wstring_view t);
    void invalidate();                     // repaint paint_bounds()
    SkinWindow* window() const { return win_; }
    skin::BtnState state() const;          // Normal/Hover/Pressed/Disabled from flags

    virtual void paint(ID2D1RenderTarget* rt, const SkinState& s) = 0;
    // Points for which the widget takes the mouse (else the window treats
    // the point as caption = draggable).
    virtual bool hit_test(float x, float y) const { return skin::contains(rect, x, y); }
    // Area to repaint when the widget changes (includes anything drawn outside rect).
    virtual D2D1_RECT_F paint_bounds() const { return skin::inflate(rect, 2, 2); }

    virtual void on_mouse_down(float x, float y) {}
    virtual void on_mouse_up(float x, float y, bool inside) {}
    virtual void on_mouse_move(float x, float y) {}
    virtual void on_double_click(float x, float y) { on_mouse_down(x, y); }
    virtual bool on_wheel(float notches) { return false; }   // +1 = one notch away from the user
    virtual void on_mouse_leave() {}
    virtual void on_capture_lost() {}

    // Tooltip text; dynamic tooltips follow the mouse and are refreshed on
    // every move (seek bar time).
    virtual bool tooltip_text(std::wstring& out) {
        out = tooltip;
        return !out.empty();
    }
    virtual bool dynamic_tooltip() const { return false; }

    // Animation: while wants_tick() is true (and the window is really
    // visible) the window's ~30 Hz timer runs and calls tick(dt seconds).
    virtual bool wants_tick() const { return false; }
    virtual void tick(float dt) {}

protected:
    void request_tick();   // call when wants_tick() may have changed

private:
    friend class SkinWindow;
    SkinWindow* win_ = nullptr;
};

// ---- Button -----------------------------------------------------------------
enum class ButtonStyle : uint8_t {
    Round,        // rectangular bevelled push button (prev / next / stop); size from rect
    RoundLarge,   // the same, accent-coloured glyph (play / pause)
    Flat,         // icon/text, raised bevel on hover, sunken when pressed
    Text,         // bevelled push button with text
    Tab,          // tab header (checked = active)
};

class Button : public Widget {
public:
    explicit Button(ButtonStyle style = ButtonStyle::Flat, skin::Icon icon = skin::Icon::None,
                    std::wstring_view text = {});

    ButtonStyle style;
    skin::Icon icon;
    std::wstring text;
    gfx::TextStyle text_style;
    float icon_size = 0;     // DIPs, 0 = automatic
    bool led = false;        // LED dot in the top-right corner, lit when checked
    bool checked = false;
    bool toggle = false;     // a click flips `checked` before on_click
    bool dropdown = false;   // small chevron at the right ("Add ▾" menus)

    void set_icon(skin::Icon i);
    void set_text(std::wstring_view t);
    void set_checked(bool c);

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    D2D1_RECT_F paint_bounds() const override;
    void on_mouse_up(float x, float y, bool inside) override;
};

// Flat toggle with a small square LED (PL / LRC / EQ / desktop lyrics).
class ToggleButton : public Button {
public:
    explicit ToggleButton(skin::Icon icon = skin::Icon::None, std::wstring_view text = {},
                          ButtonStyle style = ButtonStyle::Flat)
        : Button(style, icon, text) {
        toggle = true;
        led = true;
    }
};

// ---- Slider -----------------------------------------------------------------
class Slider : public Widget {
public:
    explicit Slider(bool vertical = false) : vertical(vertical) {}

    bool vertical;
    bool bipolar = false;          // fill from the centre (EQ gain, balance)
    float default_value = 0.5f;    // double-click resets to it
    float step = 0.05f;            // per wheel notch
    // value in 0..1; dragging = still being dragged (false on release / wheel / reset)
    std::function<void(float value, bool dragging)> on_change;

    float value() const { return value_; }
    void set_value(float v);       // no callback; ignored while dragging

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 12, 12); }
    void on_mouse_down(float x, float y) override;
    void on_mouse_move(float x, float y) override;
    void on_mouse_up(float x, float y, bool inside) override;
    void on_double_click(float x, float y) override;
    bool on_wheel(float notches) override;
    void on_capture_lost() override;

private:
    void change(float v, bool dragging);
    float value_ = 0;
    bool dragging_ = false;
    float grab_ = 0;               // offset between cursor and thumb when grabbed
    float wheel_acc_ = 0;          // fractional notches (precision touchpads)
};

// ---- SeekBar ----------------------------------------------------------------
class SeekBar : public Widget {
public:
    SeekBar() = default;
    std::function<void(float)> on_seek;       // on release (0..1)
    std::function<void(float)> on_preview;    // while dragging
    // Tooltip text for a position (e.g. "01:23"); empty function = no tooltip.
    std::function<std::wstring(float)> format_tooltip;

    float value() const { return dragging_ ? drag_value_ : value_; }
    void set_value(float v);                  // ignored while dragging
    float hover_pos() const { return hover_; } // 0..1 or -1
    bool dragging() const { return dragging_; }

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    D2D1_RECT_F paint_bounds() const override { return skin::inflate(rect, 12, 10); }
    void on_mouse_down(float x, float y) override;
    void on_mouse_move(float x, float y) override;
    void on_mouse_up(float x, float y, bool inside) override;
    void on_mouse_leave() override;
    void on_capture_lost() override;
    bool tooltip_text(std::wstring& out) override;
    bool dynamic_tooltip() const override { return static_cast<bool>(format_tooltip); }

private:
    float pos_at(float x) const;
    float value_ = 0, drag_value_ = 0, hover_ = -1;
    bool dragging_ = false;
};

// ---- Label --------------------------------------------------------------------
class Label : public Widget {
public:
    explicit Label(std::wstring_view text = {}, const gfx::TextStyle& style = gfx::TextStyle())
        : style(style), text_(text) {}
    gfx::TextStyle style;
    skin::Role role = skin::Role::Text;
    bool use_color = false;               // use `color` instead of role
    D2D1_COLOR_F color{1, 1, 1, 1};

    const std::wstring& text() const { return text_; }
    void set_text(std::wstring_view t);   // invalidates only if changed
    void set_role(skin::Role r);
    void set_color(const D2D1_COLOR_F& c);

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    bool hit_test(float x, float y) const override {
        return on_click && enabled && skin::contains(rect, x, y);
    }
    void on_mouse_up(float x, float y, bool inside) override {
        if (inside && on_click) on_click();
    }

private:
    std::wstring text_;
};

// ---- Marquee ------------------------------------------------------------------
// Scrolls (ping-pong) only when the text is wider than the rect, pausing
// 1.5 s at each end; asks for animation ticks only then and only while active.
class Marquee : public Widget {
public:
    explicit Marquee(const gfx::TextStyle& style = gfx::TextStyle()) : style_(style) { style_.ellipsis = false; }

    skin::Role role = skin::Role::Text;
    float speed = 28.0f;      // DIPs per second
    float pause = 1.5f;       // seconds at each end

    void set_text(std::wstring_view t);
    const std::wstring& text() const { return text_; }
    void set_style(const gfx::TextStyle& s);
    void set_active(bool on);  // e.g. only while playing (saves wakeups)
    bool active() const { return active_; }
    bool overflowing() const;

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    bool hit_test(float x, float y) const override {
        return on_click && enabled && skin::contains(rect, x, y);
    }
    void on_mouse_up(float x, float y, bool inside) override {
        if (inside && on_click) on_click();
    }
    bool wants_tick() const override;
    void tick(float dt) override;

private:
    void measure();
    std::wstring text_;
    gfx::TextStyle style_;
    float text_w_ = 0;
    float offset_ = 0;
    float wait_ = 0;
    int dir_ = 1;
    bool active_ = true;
};

// ---- ScrollBar ------------------------------------------------------------------
// For virtual lists: positions are in items (or any unit).
class ScrollBar : public Widget {
public:
    explicit ScrollBar(bool vertical = true) : vertical(vertical) {}
    bool vertical;
    double line_step = 3;                       // per wheel notch
    std::function<void(double pos)> on_scroll;  // after user interaction

    void set(double total, double page, double pos);   // no callback
    double total() const { return total_; }
    double page() const { return page_; }
    double pos() const { return pos_; }
    double max_pos() const { return total_ > page_ ? total_ - page_ : 0; }
    bool scrollable() const { return total_ > page_; }
    D2D1_RECT_F thumb_rect() const;

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    bool hit_test(float x, float y) const override { return scrollable() && Widget::hit_test(x, y); }
    void on_mouse_down(float x, float y) override;
    void on_mouse_move(float x, float y) override;
    void on_mouse_up(float x, float y, bool inside) override;
    void on_capture_lost() override;
    bool on_wheel(float notches) override;

    void scroll_to(double p);                    // clamps, invalidates, calls on_scroll

private:
    double total_ = 0, page_ = 0, pos_ = 0;
    bool dragging_ = false;
    float grab_ = 0;
};

}  // namespace wp
