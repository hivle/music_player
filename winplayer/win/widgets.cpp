#include "widgets.h"

#include "skin_window.h"

#include <algorithm>
#include <cmath>

namespace wp {

using skin::BtnState;

// =============================================================================
// Widget
// =============================================================================

void Widget::invalidate() {
    if (win_ && visible) win_->invalidate(paint_bounds());
}

void Widget::set_rect(const D2D1_RECT_F& r) {
    if (r.left == rect.left && r.top == rect.top && r.right == rect.right && r.bottom == rect.bottom) return;
    if (win_ && visible) win_->invalidate(paint_bounds());
    rect = r;
    invalidate();
    request_tick();
}

void Widget::set_visible(bool v) {
    if (v == visible) return;
    if (win_ && visible) win_->invalidate(paint_bounds());
    visible = v;
    invalidate();
    if (win_) win_->widget_changed(this);
}

void Widget::set_enabled(bool e) {
    if (e == enabled) return;
    enabled = e;
    invalidate();
    if (win_) win_->widget_changed(this);
}

void Widget::set_tooltip(std::wstring_view t) {
    tooltip.assign(t.data(), t.size());
    if (win_) win_->refresh_tooltip();
}

void Widget::request_tick() {
    if (win_) win_->update_animation();
}

BtnState Widget::state() const {
    if (!enabled) return BtnState::Disabled;
    if (pressed && hovered) return BtnState::Pressed;
    if (hovered || pressed) return BtnState::Hover;
    return BtnState::Normal;
}

// =============================================================================
// Button
// =============================================================================

Button::Button(ButtonStyle s, skin::Icon i, std::wstring_view t) : style(s), icon(i), text(t) {
    text_style = gfx::TextStyle(gfx::pt(9));
    text_style.align = DWRITE_TEXT_ALIGNMENT_CENTER;
    if (s == ButtonStyle::Flat) text_style.weight = DWRITE_FONT_WEIGHT_BOLD;
}

void Button::set_icon(skin::Icon i) {
    if (i == icon) return;
    icon = i;
    invalidate();
}

void Button::set_text(std::wstring_view t) {
    if (t == text) return;
    text.assign(t.data(), t.size());
    invalidate();
}

void Button::set_checked(bool c) {
    if (c == checked) return;
    checked = c;
    invalidate();
}

D2D1_RECT_F Button::paint_bounds() const {
    if (style == ButtonStyle::RoundLarge) {
        const float g = std::max(skin::width(rect), skin::height(rect)) * 0.4f + 2;
        return skin::inflate(rect, g, g);
    }
    return skin::inflate(rect, led ? 8.0f : 2.0f, led ? 8.0f : 2.0f);
}

void Button::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    skin::Canvas& c = s.canvas;
    const BtnState st = state();
    D2D1_COLOR_F fg;
    D2D1_RECT_F content = rect;
    switch (style) {
        case ButtonStyle::Round: fg = skin::draw_round_button(c, rect, st, false, checked && !led); break;
        case ButtonStyle::RoundLarge: fg = skin::draw_round_button(c, rect, st, true, false); break;
        case ButtonStyle::Text: fg = skin::draw_text_button(c, rect, st, checked && !led); break;
        case ButtonStyle::Tab: fg = skin::draw_tab(c, rect, checked, st == BtnState::Hover || st == BtnState::Pressed); break;
        case ButtonStyle::Flat:
        default: fg = skin::draw_flat_button(c, rect, st, checked); break;
    }
    if (st == BtnState::Pressed && style != ButtonStyle::Tab) {
        content.top += 0.5f;
        content.bottom += 0.5f;
    }
    if (dropdown) {
        skin::draw_icon(c, skin::Icon::Menu, skin::rect(content.right - 13, content.top, content.right - 3, content.bottom),
                        skin::alpha(fg, fg.a * 0.85f), 9);
        content.right -= 10;
    }
    const float w = skin::width(content), h = skin::height(content);
    float isz = icon_size;
    if (isz <= 0) {
        const float m = std::min(w, h);
        switch (style) {
            case ButtonStyle::RoundLarge: isz = m * 0.46f; break;
            case ButtonStyle::Round: isz = m * 0.5f; break;
            default: isz = std::min(16.0f, m - 4); break;
        }
    }
    if (icon != skin::Icon::None && !text.empty()) {
        // Icon left, text right.
        const float gap = 4;
        const float tw = gfx::measure_text(text, text_style).width;
        const float total = isz + gap + tw;
        float x = content.left + std::max(2.0f, (w - total) * 0.5f);
        skin::draw_icon(c, icon, skin::rect_xywh(x, content.top, isz, h), fg, isz);
        x += isz + gap;
        gfx::TextStyle ts = text_style;
        ts.align = DWRITE_TEXT_ALIGNMENT_LEADING;
        gfx::draw_text(rt, text, skin::rect(x, content.top, content.right - 2, content.bottom), ts, c.solid(fg));
    } else if (icon != skin::Icon::None) {
        D2D1_RECT_F ir = content;
        if (icon == skin::Icon::Play && (style == ButtonStyle::RoundLarge || style == ButtonStyle::Round)) {
            ir.left += isz * 0.08f;   // optical centring of the triangle
            ir.right += isz * 0.08f;
        }
        skin::draw_icon(c, icon, ir, fg, isz);
    } else if (!text.empty()) {
        gfx::draw_text(rt, text, skin::inflate(content, -2, 0), text_style, c.solid(fg));
    }
    if (led) skin::draw_led(c, D2D1_POINT_2F{rect.right - 3.5f, rect.top + 3.5f}, 1.7f, checked && enabled);
}

void Button::on_mouse_up(float x, float y, bool inside) {
    if (!inside || !enabled) return;
    if (toggle) {
        checked = !checked;
        invalidate();
    }
    if (on_click) on_click();
}

// =============================================================================
// Slider
// =============================================================================

void Slider::set_value(float v) {
    v = std::clamp(v, 0.0f, 1.0f);
    if (dragging_ || v == value_) return;
    value_ = v;
    invalidate();
}

void Slider::change(float v, bool dragging) {
    v = std::clamp(v, 0.0f, 1.0f);
    if (step > 0 && !dragging) {
        // Keep wheel/reset results on the step grid (avoids 0.30000001 drift).
        v = std::round(v / step) * step;
        v = std::clamp(v, 0.0f, 1.0f);
    }
    const bool changed = v != value_;
    value_ = v;
    if (changed) invalidate();
    if (on_change && (changed || !dragging)) on_change(value_, dragging);
}

void Slider::on_mouse_down(float x, float y) {
    const D2D1_POINT_2F t = skin::slider_thumb_pos(rect, vertical, value_);
    const float d = vertical ? (y - t.y) : (x - t.x);
    const float cross = vertical ? (x - t.x) : (y - t.y);
    dragging_ = true;
    if (std::fabs(d) <= 7 && std::fabs(cross) <= 9) {
        grab_ = d;   // grabbed the thumb: keep the offset
    } else {
        grab_ = 0;
        change(skin::slider_value_at(rect, vertical, x, y), true);
    }
    invalidate();
}

void Slider::on_mouse_move(float x, float y) {
    if (!dragging_) return;
    const float px = vertical ? x : x - grab_;
    const float py = vertical ? y - grab_ : y;
    change(skin::slider_value_at(rect, vertical, px, py), true);
}

void Slider::on_mouse_up(float x, float y, bool inside) {
    if (!dragging_) return;
    dragging_ = false;
    invalidate();
    if (on_change) on_change(value_, false);
}

void Slider::on_capture_lost() {
    if (dragging_) on_mouse_up(0, 0, false);
}

void Slider::on_double_click(float x, float y) {
    dragging_ = false;
    change(default_value, false);
}

bool Slider::on_wheel(float notches) {
    if (!enabled) return false;
    // Precision touchpads send fractions of a notch; change() snaps to the
    // step grid, so accumulate until a whole step is reached.
    if ((wheel_acc_ > 0) != (notches > 0)) wheel_acc_ = 0;
    wheel_acc_ += notches;
    const float whole = std::trunc(wheel_acc_);
    if (whole == 0) return true;
    wheel_acc_ -= whole;
    change(value_ + whole * step, false);
    return true;
}

void Slider::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    BtnState st = state();
    if (dragging_ && enabled) st = BtnState::Pressed;
    skin::draw_slider(s.canvas, rect, vertical, value_, st, bipolar);
}

// =============================================================================
// SeekBar
// =============================================================================

float SeekBar::pos_at(float x) const {
    const float w = skin::width(rect) - 2;
    return w > 0 ? std::clamp((x - rect.left - 1) / w, 0.0f, 1.0f) : 0.0f;
}

void SeekBar::set_value(float v) {
    v = std::clamp(v, 0.0f, 1.0f);
    if (dragging_) {
        value_ = v;
        return;
    }
    // Repaint only when the fill moves by at least ~1/4 DIP.
    const float w = skin::width(rect);
    const bool visible_change = std::fabs(v - value_) * w >= 0.25f;
    value_ = v;
    if (visible_change) invalidate();
}

void SeekBar::on_mouse_down(float x, float y) {
    dragging_ = true;
    drag_value_ = pos_at(x);
    hover_ = drag_value_;
    invalidate();
    if (on_preview) on_preview(drag_value_);
}

void SeekBar::on_mouse_move(float x, float y) {
    const float p = pos_at(x);
    if (dragging_) {
        if (p != drag_value_) {
            drag_value_ = p;
            hover_ = p;
            invalidate();
            if (on_preview) on_preview(p);
        }
        return;
    }
    if (p != hover_) {
        hover_ = p;
        invalidate();
    }
}

void SeekBar::on_mouse_up(float x, float y, bool inside) {
    if (!dragging_) return;
    dragging_ = false;
    value_ = drag_value_;
    hover_ = inside ? pos_at(x) : -1.0f;
    invalidate();
    if (on_seek) on_seek(value_);
}

void SeekBar::on_mouse_leave() {
    if (dragging_) return;
    hover_ = -1;
    invalidate();
}

void SeekBar::on_capture_lost() {
    if (!dragging_) return;
    dragging_ = false;
    hover_ = -1;
    invalidate();
}

bool SeekBar::tooltip_text(std::wstring& out) {
    if (!format_tooltip) return Widget::tooltip_text(out);
    const float p = dragging_ ? drag_value_ : hover_;
    if (p < 0) return false;
    out = format_tooltip(p);
    return !out.empty();
}

void SeekBar::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    const bool hot = enabled && (hovered || dragging_);
    skin::draw_seekbar(s.canvas, rect, value(), hot ? hover_ : -1.0f, hot, enabled);
}

// =============================================================================
// Label
// =============================================================================

void Label::set_text(std::wstring_view t) {
    if (t == text_) return;
    text_.assign(t.data(), t.size());
    invalidate();
}

void Label::set_role(skin::Role r) {
    if (r == role && !use_color) return;
    role = r;
    use_color = false;
    invalidate();
}

void Label::set_color(const D2D1_COLOR_F& c) {
    if (use_color && c.r == color.r && c.g == color.g && c.b == color.b && c.a == color.a) return;
    color = c;
    use_color = true;
    invalidate();
}

void Label::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    if (text_.empty()) return;
    D2D1_COLOR_F col = use_color ? color : skin::color(enabled ? role : skin::Role::TextDisabled);
    if (on_click && hovered && enabled) col = skin::mix(col, skin::white(1), 0.35f);
    gfx::draw_text(rt, text_, rect, style, s.canvas.solid(col));
}

// =============================================================================
// Marquee
// =============================================================================

void Marquee::measure() { text_w_ = text_.empty() ? 0.0f : gfx::measure_text(text_, style_).width; }

void Marquee::set_text(std::wstring_view t) {
    if (t == text_) return;
    text_.assign(t.data(), t.size());
    measure();
    offset_ = 0;
    dir_ = 1;
    wait_ = pause;
    invalidate();
    request_tick();
}

void Marquee::set_style(const gfx::TextStyle& s) {
    style_ = s;
    style_.ellipsis = false;
    measure();
    offset_ = 0;
    invalidate();
    request_tick();
}

void Marquee::set_active(bool on) {
    if (on == active_) return;
    active_ = on;
    request_tick();
}

bool Marquee::overflowing() const { return text_w_ > skin::width(rect) + 0.5f; }

bool Marquee::wants_tick() const { return active_ && visible && overflowing(); }

void Marquee::tick(float dt) {
    if (!overflowing()) {
        if (offset_ != 0) {
            offset_ = 0;
            invalidate();
        }
        return;
    }
    if (wait_ > 0) {
        wait_ -= dt;
        return;
    }
    const float max_off = text_w_ - skin::width(rect);
    const float before = offset_;
    offset_ += dir_ * speed * dt;
    if (offset_ >= max_off) {
        offset_ = max_off;
        dir_ = -1;
        wait_ = pause;
    } else if (offset_ <= 0) {
        offset_ = 0;
        dir_ = 1;
        wait_ = pause;
    }
    if (offset_ != before) invalidate();
}

void Marquee::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    if (text_.empty()) return;
    D2D1_COLOR_F col = skin::color(enabled ? role : skin::Role::TextDisabled);
    if (on_click && hovered) col = skin::mix(col, skin::white(1), 0.35f);
    // Fits: draw (with alignment) through the normal path; else scroll.
    if (!overflowing()) {
        gfx::draw_text(rt, text_, rect, style_, s.canvas.solid(col));
        return;
    }
    gfx::TextStyle st = style_;
    st.align = DWRITE_TEXT_ALIGNMENT_LEADING;
    skin::draw_marquee(s.canvas, text_, rect, st, col, std::round(offset_ * 4) / 4);
}

// =============================================================================
// ScrollBar
// =============================================================================

void ScrollBar::set(double total, double page, double pos) {
    total = std::max(0.0, total);
    page = std::max(0.0, page);
    const double mx = total > page ? total - page : 0;
    pos = std::clamp(pos, 0.0, mx);
    if (total == total_ && page == page_ && pos == pos_) return;
    total_ = total;
    page_ = page;
    pos_ = pos;
    invalidate();
}

D2D1_RECT_F ScrollBar::thumb_rect() const {
    const float len = vertical ? skin::height(rect) : skin::width(rect);
    if (total_ <= page_ || total_ <= 0) return rect;
    float tl = static_cast<float>(len * page_ / total_);
    tl = std::max(tl, std::min(18.0f, len));
    const float travel = len - tl;
    const float off = static_cast<float>(travel * (pos_ / (total_ - page_)));
    const float inset = 1.5f;
    if (vertical) return skin::rect(rect.left + inset, rect.top + off, rect.right - inset, rect.top + off + tl);
    return skin::rect(rect.left + off, rect.top + inset, rect.left + off + tl, rect.bottom - inset);
}

void ScrollBar::scroll_to(double p) {
    p = std::clamp(p, 0.0, max_pos());
    if (p == pos_) return;
    pos_ = p;
    invalidate();
    if (on_scroll) on_scroll(pos_);
}

void ScrollBar::on_mouse_down(float x, float y) {
    if (!scrollable()) return;
    const D2D1_RECT_F t = thumb_rect();
    if (skin::contains(t, x, y)) {
        dragging_ = true;
        grab_ = vertical ? y - t.top : x - t.left;
        invalidate();
        return;
    }
    const bool before = vertical ? y < t.top : x < t.left;
    scroll_to(pos_ + (before ? -page_ : page_));
}

void ScrollBar::on_mouse_move(float x, float y) {
    if (!dragging_) return;
    const D2D1_RECT_F t = thumb_rect();
    const float len = vertical ? skin::height(rect) : skin::width(rect);
    const float tl = vertical ? skin::height(t) : skin::width(t);
    const float travel = len - tl;
    if (travel <= 0) return;
    const float off = (vertical ? y - rect.top : x - rect.left) - grab_;
    scroll_to(std::clamp(off / travel, 0.0f, 1.0f) * max_pos());
}

void ScrollBar::on_mouse_up(float x, float y, bool inside) {
    dragging_ = false;
    invalidate();
}

void ScrollBar::on_capture_lost() {
    if (!dragging_) return;
    dragging_ = false;
    invalidate();
}

bool ScrollBar::on_wheel(float notches) {
    if (!scrollable()) return false;
    scroll_to(pos_ - notches * line_step);
    return true;
}

void ScrollBar::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    if (!scrollable()) return;
    BtnState st = state();
    if (dragging_) st = BtnState::Pressed;
    skin::draw_scrollbar(s.canvas, rect, thumb_rect(), st);
}

}  // namespace wp
