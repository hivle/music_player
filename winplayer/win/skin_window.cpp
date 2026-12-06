#include "skin_window.h"

#include <commctrl.h>
#include <dwmapi.h>
#include <windowsx.h>

#include <algorithm>
#include <cmath>
#include <cstring>

namespace wp {

namespace {

const wchar_t kClassName[] = L"WinPlayerSkinWindow";
constexpr UINT_PTR kTimerAnim = 1;
constexpr UINT_PTR kTimerTip = 2;
constexpr UINT_PTR kTimerProbe = 3;
constexpr DWORD kDwmUseDarkMode = 20;          // DWMWA_USE_IMMERSIVE_DARK_MODE
constexpr DWORD kDwmCornerPreference = 33;     // DWMWA_WINDOW_CORNER_PREFERENCE
constexpr DWORD kDwmBorderColor = 34;          // DWMWA_BORDER_COLOR
constexpr int kDwmDoNotRound = 1;              // DWMWCP_DONOTROUND

template <class F>
F get_proc(const wchar_t* module, const char* name) {
    HMODULE m = GetModuleHandleW(module);
    FARPROC p = m ? GetProcAddress(m, name) : nullptr;
    F f = nullptr;
    static_assert(sizeof(f) == sizeof(p), "function pointer size");
    std::memcpy(&f, &p, sizeof(f));
    return f;
}

UINT dpi_of(HWND h) {
    using Fn = UINT(WINAPI*)(HWND);
    static Fn fn = get_proc<Fn>(L"user32.dll", "GetDpiForWindow");
    if (fn && h) {
        const UINT d = fn(h);
        if (d) return d;
    }
    HDC dc = GetDC(h);
    const int d = dc ? GetDeviceCaps(dc, LOGPIXELSX) : 96;
    if (dc) ReleaseDC(h, dc);
    return d > 0 ? static_cast<UINT>(d) : 96;
}

// SetCoalescableTimer (Win8+) when available: lets the system batch our
// wakeups with others (DESIGN: UI timers are coalescable).
void set_coalescable_timer(HWND h, UINT_PTR id, UINT ms, ULONG tolerance_ms) {
    using Fn = UINT_PTR(WINAPI*)(HWND, UINT_PTR, UINT, TIMERPROC, ULONG);
    static Fn coalescable = get_proc<Fn>(L"user32.dll", "SetCoalescableTimer");
    if (!(coalescable && coalescable(h, id, ms, nullptr, tolerance_ms))) SetTimer(h, id, ms, nullptr);
}

bool is_win11() {
    static int cached = -1;
    if (cached < 0) {
        struct OsVer {
            ULONG size, major, minor, build, platform;
            WCHAR csd[128];
        } v{};
        v.size = sizeof(v);
        using Fn = LONG(WINAPI*)(OsVer*);
        Fn fn = get_proc<Fn>(L"ntdll.dll", "RtlGetVersion");
        cached = (fn && fn(&v) == 0 && v.major >= 10 && v.build >= 22000) ? 1 : 0;
    }
    return cached == 1;
}

bool register_class(HINSTANCE inst, WNDPROC proc) {
    static bool done = false;
    if (done) return true;
    WNDCLASSEXW wc{};
    wc.cbSize = sizeof(wc);
    wc.style = CS_DBLCLKS;
    wc.lpfnWndProc = proc;
    wc.hInstance = inst;
    wc.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    wc.hIcon = LoadIconW(inst, MAKEINTRESOURCEW(1));
    if (!wc.hIcon) wc.hIcon = LoadIconW(nullptr, IDI_APPLICATION);
    wc.hbrBackground = nullptr;
    wc.lpszClassName = kClassName;
    done = RegisterClassExW(&wc) != 0 || GetLastError() == ERROR_CLASS_ALREADY_EXISTS;
    if (done) {
        INITCOMMONCONTROLSEX icc{sizeof(icc), ICC_WIN95_CLASSES};
        InitCommonControlsEx(&icc);
    }
    return done;
}

}  // namespace

SkinWindow::SkinWindow() = default;

SkinWindow::~SkinWindow() { destroy(); }

void SkinWindow::destroy() {
    if (hwnd_) DestroyWindow(hwnd_);
    hwnd_ = nullptr;
}

int SkinWindow::to_px(float dips) const { return static_cast<int>(std::lround(dips * scale())); }

bool SkinWindow::create(const wchar_t* title, RECT r, HWND owner, bool resizable, bool topmost) {
    if (hwnd_) return false;
    HINSTANCE inst = GetModuleHandleW(nullptr);
    if (!register_class(inst, &SkinWindow::wndproc)) return false;
    resizable_ = resizable;
    const bool centre = r.left == static_cast<LONG>(CW_USEDEFAULT);
    const float wd = centre ? static_cast<float>(r.right) : static_cast<float>(r.right - r.left);
    const float hd = centre ? static_cast<float>(r.bottom) : static_cast<float>(r.bottom - r.top);
    min_w_ = std::min(min_w_, wd);
    min_h_ = std::min(min_h_, hd);
    DWORD style = WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_CLIPCHILDREN;
    if (!owner) style |= WS_MINIMIZEBOX;
    if (maximizable_ && resizable_) style |= WS_MAXIMIZEBOX;
    const DWORD ex = topmost ? WS_EX_TOPMOST : 0;
    POINT pos{centre ? 0 : r.left, centre ? 0 : r.top};
    if (centre) {
        MONITORINFO mi{};
        mi.cbSize = sizeof(mi);
        GetMonitorInfoW(MonitorFromPoint(POINT{0, 0}, MONITOR_DEFAULTTOPRIMARY), &mi);
        pos = POINT{mi.rcWork.left, mi.rcWork.top};
    }
    CreateWindowExW(ex, kClassName, title ? title : L"", style, pos.x, pos.y, static_cast<int>(wd),
                    static_cast<int>(hd), owner, nullptr, inst, this);
    if (!hwnd_) return false;
    dpi_ = dpi_of(hwnd_);
    const int wpx = to_px(wd), hpx = to_px(hd);
    if (centre) {
        MONITORINFO mi{};
        mi.cbSize = sizeof(mi);
        GetMonitorInfoW(MonitorFromWindow(hwnd_, MONITOR_DEFAULTTOPRIMARY), &mi);
        pos.x = mi.rcWork.left + ((mi.rcWork.right - mi.rcWork.left) - wpx) / 2;
        pos.y = mi.rcWork.top + ((mi.rcWork.bottom - mi.rcWork.top) - hpx) / 2;
    }
    apply_frame();
    if (HMENU sys = GetSystemMenu(hwnd_, FALSE)) {
        if (!(maximizable_ && resizable_)) DeleteMenu(sys, SC_MAXIMIZE, MF_BYCOMMAND);
        if (!resizable_) DeleteMenu(sys, SC_SIZE, MF_BYCOMMAND);
    }
    internal_size_ = true;
    SetWindowPos(hwnd_, nullptr, pos.x, pos.y, wpx, hpx, SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
    internal_size_ = false;
    create_tooltip();
    return true;
}

void SkinWindow::set_maximizable(bool on) {
    maximizable_ = on;
    if (!hwnd_) return;
    const LONG_PTR st = GetWindowLongPtrW(hwnd_, GWL_STYLE);
    const LONG_PTR ns = (on && resizable_) ? (st | WS_MAXIMIZEBOX) : (st & ~static_cast<LONG_PTR>(WS_MAXIMIZEBOX));
    if (ns != st) SetWindowLongPtrW(hwnd_, GWL_STYLE, ns);
}

bool SkinWindow::maximized() const { return hwnd_ && IsZoomed(hwnd_); }

void SkinWindow::toggle_maximize() {
    if (!hwnd_) return;
    if (IsZoomed(hwnd_))
        ShowWindow(hwnd_, SW_RESTORE);
    else if (maximizable_ && resizable_)
        ShowWindow(hwnd_, SW_MAXIMIZE);
}

float SkinWindow::corner_radius() const { return maximized() ? 0.0f : corner_radius_; }

bool SkinWindow::over_max_widget(float x, float y) const {
    return max_widget_ && maximizable_ && resizable_ && max_widget_->visible && max_widget_->enabled &&
           max_widget_->hit_test(x, y);
}

void SkinWindow::apply_frame() {
    // Keep the DWM frame (shadow, animations) but no visible non-client area.
    MARGINS m{0, 0, 0, 1};
    DwmExtendFrameIntoClientArea(hwnd_, &m);
    BOOL dark = TRUE;
    DwmSetWindowAttribute(hwnd_, kDwmUseDarkMode, &dark, sizeof(dark));
    // Square corners everywhere (matte, rectangular look): ask Windows 11 not
    // to round the frame; the DWM shadow stays. Older systems are square
    // anyway (no window region needed).
    rounded_by_dwm_ = false;
    if (is_win11()) {
        int pref = kDwmDoNotRound;
        DwmSetWindowAttribute(hwnd_, kDwmCornerPreference, &pref, sizeof(pref));
        COLORREF border = RGB(0x0C, 0x0E, 0x10);
        DwmSetWindowAttribute(hwnd_, kDwmBorderColor, &border, sizeof(border));
    }
    corner_radius_ = 0.0f;
}

void SkinWindow::update_region() {
    if (rounded_by_dwm_ || !hwnd_ || IsIconic(hwnd_)) return;
    if (corner_radius_ <= 0) {   // square window: no region at all
        if (rgn_w_ != -1) SetWindowRgn(hwnd_, nullptr, TRUE);
        rgn_w_ = rgn_h_ = -1;
        return;
    }
    if (IsZoomed(hwnd_)) {   // square corners while maximised
        if (rgn_w_ != -1) SetWindowRgn(hwnd_, nullptr, TRUE);
        rgn_w_ = rgn_h_ = -1;
        return;
    }
    RECT rc;
    GetWindowRect(hwnd_, &rc);
    const int w = rc.right - rc.left, h = rc.bottom - rc.top;
    if (w == rgn_w_ && h == rgn_h_) return;   // SetWindowRgn re-enters WM_SIZE
    rgn_w_ = w;
    rgn_h_ = h;
    const int d = std::max(2, to_px(corner_radius_ * 2));
    HRGN rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, d, d);
    if (!SetWindowRgn(hwnd_, rgn, TRUE)) DeleteObject(rgn);
}

void SkinWindow::show(bool activate) {
    if (hwnd_) ShowWindow(hwnd_, activate ? SW_SHOW : SW_SHOWNOACTIVATE);
}

void SkinWindow::hide() {
    if (hwnd_) ShowWindow(hwnd_, SW_HIDE);
}

bool SkinWindow::visible() const { return hwnd_ && IsWindowVisible(hwnd_); }

void SkinWindow::set_topmost(bool on) {
    if (hwnd_)
        SetWindowPos(hwnd_, on ? HWND_TOPMOST : HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
}

void SkinWindow::set_title(const wchar_t* title) {
    if (hwnd_) SetWindowTextW(hwnd_, title ? title : L"");
}

RECT SkinWindow::window_rect() const {
    RECT r{0, 0, 0, 0};
    if (hwnd_) GetWindowRect(hwnd_, &r);
    return r;
}

void SkinWindow::set_size(float w, float h) {
    if (!hwnd_) return;
    internal_size_ = true;
    SetWindowPos(hwnd_, nullptr, 0, 0, to_px(w), to_px(h), SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    internal_size_ = false;
}

void SkinWindow::move_to(int x, int y) {
    if (hwnd_) SetWindowPos(hwnd_, nullptr, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

// ---- invalidation / painting ---------------------------------------------------

void SkinWindow::invalidate() {
    if (hwnd_) InvalidateRect(hwnd_, nullptr, FALSE);
}

void SkinWindow::invalidate(const D2D1_RECT_F& r) {
    if (!hwnd_) return;
    const float s = scale();
    RECT pr{static_cast<LONG>(std::floor(r.left * s)) - 1, static_cast<LONG>(std::floor(r.top * s)) - 1,
            static_cast<LONG>(std::ceil(r.right * s)) + 1, static_cast<LONG>(std::ceil(r.bottom * s)) + 1};
    InvalidateRect(hwnd_, &pr, FALSE);
}

bool SkinWindow::ensure_target() {
    if (rt_) return true;
    ID2D1Factory* f = gfx::d2d();
    if (!f || !hwnd_) return false;
    RECT rc;
    GetClientRect(hwnd_, &rc);
    const D2D1_RENDER_TARGET_PROPERTIES props = D2D1::RenderTargetProperties(
        D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1::PixelFormat(DXGI_FORMAT_B8G8R8A8_UNORM, D2D1_ALPHA_MODE_IGNORE),
        static_cast<float>(dpi_), static_cast<float>(dpi_));
    const D2D1_HWND_RENDER_TARGET_PROPERTIES hp = D2D1::HwndRenderTargetProperties(
        hwnd_, D2D1::SizeU(static_cast<UINT32>(std::max<LONG>(1, rc.right)), static_cast<UINT32>(std::max<LONG>(1, rc.bottom))),
        static_cast<D2D1_PRESENT_OPTIONS>(D2D1_PRESENT_OPTIONS_RETAIN_CONTENTS | D2D1_PRESENT_OPTIONS_IMMEDIATELY));
    if (FAILED(f->CreateHwndRenderTarget(props, hp, &rt_)) || !rt_) return false;
    canvas_.attach(rt_.Get());
    full_paint_ = true;
    return true;
}

void SkinWindow::discard_target() {
    canvas_.reset();
    rt_.Reset();
    full_paint_ = true;
    on_device_lost();
}

void SkinWindow::on_paint() {
    PAINTSTRUCT ps;
    BeginPaint(hwnd_, &ps);
    if (!IsIconic(hwnd_) && ensure_target()) {
        RECT cr;
        GetClientRect(hwnd_, &cr);
        const RECT& u = ps.rcPaint;
        const bool full =
            full_paint_ || (u.left <= 0 && u.top <= 0 && u.right >= cr.right && u.bottom >= cr.bottom);
        const float s = scale();
        clip_ = full ? D2D1_RECT_F{0, 0, size_.width, size_.height}
                     : D2D1_RECT_F{u.left / s, u.top / s, u.right / s, u.bottom / s};
        canvas_.begin_frame();
        rt_->BeginDraw();
        rt_->SetTransform(D2D1::Matrix3x2F::Identity());
        // Partial repaints clear their clip too: anti-aliased edges (rounded
        // body corners, glows) would otherwise accumulate alpha over the
        // retained contents on every repaint.
        if (!full) rt_->PushAxisAlignedClip(clip_, D2D1_ANTIALIAS_MODE_ALIASED);
        rt_->Clear(skin::palette().border);
        paint(rt_.Get());
        if (!full) rt_->PopAxisAlignedClip();
        const HRESULT hr = rt_->EndDraw();
        if (hr == static_cast<HRESULT>(D2DERR_RECREATE_TARGET)) {
            discard_target();
            InvalidateRect(hwnd_, nullptr, FALSE);
        } else {
            full_paint_ = false;
        }
    }
    EndPaint(hwnd_, &ps);
}

void SkinWindow::paint(ID2D1RenderTarget* rt) {
    paint_body(rt);
    paint_widgets(rt);
}

void SkinWindow::paint_body(ID2D1RenderTarget* rt) {
    skin::draw_window_body(canvas_, D2D1_RECT_F{0, 0, size_.width, size_.height}, corner_radius(), true);
}

void SkinWindow::paint_widgets(ID2D1RenderTarget* rt) {
    const SkinState st = skin_state();
    for (auto& w : widgets_) {
        if (w->visible && skin::intersects(w->paint_bounds(), clip_)) w->paint(rt, st);
    }
}

// ---- widgets -------------------------------------------------------------------

Widget* SkinWindow::add_widget(std::unique_ptr<Widget> w) {
    if (!w) return nullptr;
    w->win_ = this;
    Widget* raw = w.get();
    widgets_.push_back(std::move(w));
    raw->invalidate();
    update_animation();
    return raw;
}

void SkinWindow::remove_widget(Widget* w) {
    if (!w) return;
    if (hover_ == w) hover_ = nullptr;
    if (pressed_ == w) {
        pressed_ = nullptr;
        if (GetCapture() == hwnd_) ReleaseCapture();
    }
    if (tip_widget_ == w) {
        tip_hide();
        tip_widget_ = nullptr;
    }
    for (auto it = widgets_.begin(); it != widgets_.end(); ++it) {
        if (it->get() == w) {
            w->invalidate();
            widgets_.erase(it);
            break;
        }
    }
    update_animation();
}

Widget* SkinWindow::widget_at(float x, float y) const {
    for (auto it = widgets_.rbegin(); it != widgets_.rend(); ++it) {
        Widget* w = it->get();
        if (w->visible && w->hit_test(x, y)) return w;
    }
    return nullptr;
}

void SkinWindow::widget_changed(Widget* w) {
    if ((!w->visible || !w->enabled)) {
        if (hover_ == w) set_hover(nullptr);
        if (pressed_ == w) cancel_press();
    }
    update_animation();
}

LRESULT SkinWindow::hit_test(float x, float y) const {
    const Widget* w = widget_at(x, y);
    return (w && w->enabled) ? HTCLIENT : HTCAPTION;
}

// ---- mouse -----------------------------------------------------------------------

void SkinWindow::set_hover(Widget* w) {
    if (w == hover_) return;
    Widget* old = hover_;
    hover_ = w;
    if (old) {
        old->hovered = false;
        old->on_mouse_leave();
        old->invalidate();
    }
    if (w) {
        w->hovered = true;
        w->invalidate();
    }
    tip_hover_changed();
}

void SkinWindow::mouse_move(float x, float y) {
    if (pressed_) {
        Widget* p = pressed_;
        const bool inside = p->hit_test(x, y);
        if (p->hovered != inside) {
            p->hovered = inside;
            p->invalidate();
        }
        p->on_mouse_move(x, y);
        if (tip_visible_ && tip_widget_ == p && p->dynamic_tooltip()) tip_show();
        return;
    }
    Widget* w = widget_at(x, y);
    if (w && !w->enabled) w = nullptr;
    set_hover(w);
    if (w) {
        w->on_mouse_move(x, y);
        if (tip_visible_ && tip_widget_ == w && w->dynamic_tooltip()) tip_show();
    }
}

void SkinWindow::mouse_down(float x, float y, bool dbl) {
    Widget* w = widget_at(x, y);
    if (!w || !w->enabled) return;
    if (pressed_) cancel_press();
    set_hover(w);
    if (!w->dynamic_tooltip()) tip_hide();
    pressed_ = w;
    w->pressed = true;
    SetCapture(hwnd_);
    if (dbl)
        w->on_double_click(x, y);
    else
        w->on_mouse_down(x, y);
    w->invalidate();
}

void SkinWindow::mouse_up(float x, float y) {
    if (!pressed_) return;
    Widget* w = pressed_;
    pressed_ = nullptr;
    w->pressed = false;
    const bool inside = w->hit_test(x, y);
    if (GetCapture() == hwnd_) ReleaseCapture();
    w->invalidate();
    w->on_mouse_up(x, y, inside);   // may run on_click (menus, dialogs...)
    if (!hwnd_) return;
    POINT pt;
    GetCursorPos(&pt);
    ScreenToClient(hwnd_, &pt);
    RECT rc;
    GetClientRect(hwnd_, &rc);
    if (PtInRect(&rc, pt))
        mouse_move(pt.x / scale(), pt.y / scale());
    else
        set_hover(nullptr);
}

void SkinWindow::cancel_press() {
    if (!pressed_) return;
    Widget* w = pressed_;
    pressed_ = nullptr;
    w->pressed = false;
    w->on_capture_lost();
    w->invalidate();
    if (GetCapture() == hwnd_) ReleaseCapture();
}

// ---- tooltips -----------------------------------------------------------------------

void SkinWindow::create_tooltip() {
    tip_ = CreateWindowExW(WS_EX_TOPMOST, TOOLTIPS_CLASSW, nullptr,
                           WS_POPUP | TTS_NOPREFIX | TTS_ALWAYSTIP | TTS_NOANIMATE | TTS_NOFADE, CW_USEDEFAULT, CW_USEDEFAULT, CW_USEDEFAULT,
                           CW_USEDEFAULT, hwnd_, nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!tip_) return;
    TOOLINFOW ti{};
    ti.cbSize = TTTOOLINFOW_V2_SIZE;
    ti.uFlags = TTF_IDISHWND | TTF_TRACK | TTF_ABSOLUTE;
    ti.hwnd = hwnd_;
    ti.uId = reinterpret_cast<UINT_PTR>(hwnd_);
    ti.lpszText = const_cast<wchar_t*>(L" ");
    SendMessageW(tip_, TTM_ADDTOOLW, 0, reinterpret_cast<LPARAM>(&ti));
    SendMessageW(tip_, TTM_SETMAXTIPWIDTH, 0, 480);
}

void SkinWindow::tip_hover_changed() {
    if (!hwnd_) return;
    KillTimer(hwnd_, kTimerTip);
    if (tip_widget_ == hover_) return;
    tip_hide();
    tip_widget_ = hover_;
    if (!hover_) return;
    // Dynamic tips (seek time) appear quickly, static ones after a pause.
    std::wstring t;
    if (hover_->dynamic_tooltip())
        SetTimer(hwnd_, kTimerTip, 120, nullptr);
    else if (hover_->tooltip_text(t))
        SetTimer(hwnd_, kTimerTip, 450, nullptr);
}

void SkinWindow::tip_show() {
    if (!tip_ || !tip_widget_) return;
    std::wstring t;
    if (!tip_widget_->tooltip_text(t)) {
        tip_hide();
        return;
    }
    TOOLINFOW ti{};
    ti.cbSize = TTTOOLINFOW_V2_SIZE;
    ti.hwnd = hwnd_;
    ti.uId = reinterpret_cast<UINT_PTR>(hwnd_);
    bool changed = false;
    if (t != tip_text_) {
        tip_text_ = t;
        ti.lpszText = const_cast<wchar_t*>(tip_text_.c_str());
        SendMessageW(tip_, TTM_UPDATETIPTEXTW, 0, reinterpret_cast<LPARAM>(&ti));
        changed = true;
    }
    POINT pt;
    GetCursorPos(&pt);
    int x = pt.x + to_px(12), y = pt.y + to_px(20);
    if (!tip_visible_) {
        tip_pos_ = POINT{x, y};
        SendMessageW(tip_, TTM_TRACKPOSITION, 0, MAKELPARAM(x, y));
        SendMessageW(tip_, TTM_TRACKACTIVATE, TRUE, reinterpret_cast<LPARAM>(&ti));
        tip_visible_ = true;
        changed = true;
    }
    if (tip_widget_->dynamic_tooltip()) {
        // Centred horizontally on the cursor, just above the widget (seek
        // time). The tip is already shown, so its window has the right size.
        RECT tr{0, 0, 0, 0};
        GetWindowRect(tip_, &tr);
        POINT top{0, static_cast<LONG>(std::floor(tip_widget_->rect.top * scale()))};
        ClientToScreen(hwnd_, &top);
        x = pt.x - (tr.right - tr.left) / 2;
        y = top.y - (tr.bottom - tr.top) - to_px(3);
    }
    if (x != tip_pos_.x || y != tip_pos_.y) {
        tip_pos_ = POINT{x, y};
        SendMessageW(tip_, TTM_TRACKPOSITION, 0, MAKELPARAM(x, y));
        changed = true;
    }
    // Some comctl32 versions (Wine) do not repaint a tracking tooltip that
    // moved or changed text; force it (cheap: tiny window).
    if (changed) {
        InvalidateRect(tip_, nullptr, TRUE);
        UpdateWindow(tip_);
    }
}

void SkinWindow::tip_hide() {
    if (hwnd_) KillTimer(hwnd_, kTimerTip);
    if (!tip_ || !tip_visible_) return;
    TOOLINFOW ti{};
    ti.cbSize = TTTOOLINFOW_V2_SIZE;
    ti.hwnd = hwnd_;
    ti.uId = reinterpret_cast<UINT_PTR>(hwnd_);
    SendMessageW(tip_, TTM_TRACKACTIVATE, FALSE, reinterpret_cast<LPARAM>(&ti));
    tip_visible_ = false;
}

void SkinWindow::refresh_tooltip() {
    if (tip_visible_) tip_show();
}

// ---- animation -----------------------------------------------------------------------

void SkinWindow::start_animation() {
    anim_requested_ = true;
    update_animation();
}

void SkinWindow::stop_animation() {
    anim_requested_ = false;
    update_animation();
}

bool SkinWindow::is_really_visible() const {
    if (!hwnd_ || !IsWindowVisible(hwnd_) || IsIconic(hwnd_)) return false;
    int cloaked = 0;
    if (SUCCEEDED(DwmGetWindowAttribute(hwnd_, DWMWA_CLOAKED, &cloaked, sizeof(cloaked))) && cloaked) return false;
    return true;
}

void SkinWindow::set_timer(bool on) {
    if (on == timer_on_ || !hwnd_) return;
    if (on) {
        set_coalescable_timer(hwnd_, kTimerAnim, 33, 10);
        QueryPerformanceCounter(&last_tick_);
    } else {
        KillTimer(hwnd_, kTimerAnim);
    }
    timer_on_ = on;
}

void SkinWindow::update_animation() {
    if (!hwnd_) return;
    bool want = anim_requested_;
    if (!want) {
        for (auto& w : widgets_) {
            if (w->visible && w->wants_tick()) {
                want = true;
                break;
            }
        }
    }
    const bool vis = want && is_really_visible();
    set_timer(want && vis);
    // Cloaked windows get no message when uncloaked: probe slowly instead.
    const bool probe = want && !vis && IsWindowVisible(hwnd_) && !IsIconic(hwnd_);
    if (probe != probe_on_) {
        if (probe)
            set_coalescable_timer(hwnd_, kTimerProbe, 1000, 500);
        else
            KillTimer(hwnd_, kTimerProbe);
        probe_on_ = probe;
    }
}

// ---- message handling ---------------------------------------------------------------------

LRESULT CALLBACK SkinWindow::wndproc(HWND h, UINT msg, WPARAM wp, LPARAM lp) {
    SkinWindow* self = nullptr;
    if (msg == WM_NCCREATE) {
        auto* cs = reinterpret_cast<CREATESTRUCTW*>(lp);
        self = static_cast<SkinWindow*>(cs->lpCreateParams);
        SetWindowLongPtrW(h, GWLP_USERDATA, reinterpret_cast<LONG_PTR>(self));
        self->hwnd_ = h;
        self->dpi_ = dpi_of(h);
    } else {
        self = reinterpret_cast<SkinWindow*>(GetWindowLongPtrW(h, GWLP_USERDATA));
    }
    if (!self) return DefWindowProcW(h, msg, wp, lp);
    if (msg == WM_NCDESTROY) {
        bool handled = false;
        self->handle(msg, wp, lp, handled);
        self->discard_target();
        self->hwnd_ = nullptr;
        self->tip_ = nullptr;
        self->hover_ = self->pressed_ = self->tip_widget_ = self->max_widget_ = nullptr;
        self->timer_on_ = self->probe_on_ = self->tip_visible_ = false;
        SetWindowLongPtrW(h, GWLP_USERDATA, 0);
        return DefWindowProcW(h, msg, wp, lp);
    }
    return self->on_message(msg, wp, lp);
}

LRESULT SkinWindow::on_message(UINT msg, WPARAM wp, LPARAM lp) {
    HWND h = hwnd_;
    {
        bool handled = false;
        const LRESULT r = handle(msg, wp, lp, handled);
        if (handled) return r;
    }
    switch (msg) {
        case WM_NCCALCSIZE:
            // Client area = whole window. Maximised, the window rect extends
            // past the monitor by the (invisible) resize frame: clip the
            // client to the work area so nothing is off-screen.
            if (wp && IsZoomed(h)) {
                auto* p = reinterpret_cast<NCCALCSIZE_PARAMS*>(lp);
                MONITORINFO mi{};
                mi.cbSize = sizeof(mi);
                if (GetMonitorInfoW(MonitorFromRect(&p->rgrc[0], MONITOR_DEFAULTTONEAREST), &mi)) {
                    RECT c;
                    if (IntersectRect(&c, &p->rgrc[0], &mi.rcWork)) p->rgrc[0] = c;
                }
            }
            return 0;
        case WM_NCACTIVATE:
            active_ = wp != FALSE;
            return DefWindowProcW(h, msg, wp, -1);   // -1: don't repaint a (non-existent) frame
        case WM_NCHITTEST: {
            POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            RECT wr;
            GetWindowRect(h, &wr);
            if (resizable_ && !IsZoomed(h)) {
                const int b = std::max(4, to_px(5)), c = std::max(8, to_px(12));
                const bool l = pt.x < wr.left + b, r = pt.x >= wr.right - b;
                const bool t = pt.y < wr.top + b, bo = pt.y >= wr.bottom - b;
                const bool lc = pt.x < wr.left + c, rc = pt.x >= wr.right - c;
                const bool tc = pt.y < wr.top + c, bc = pt.y >= wr.bottom - c;
                if ((t && lc) || (l && tc)) return HTTOPLEFT;
                if ((t && rc) || (r && tc)) return HTTOPRIGHT;
                if ((bo && lc) || (l && bc)) return HTBOTTOMLEFT;
                if ((bo && rc) || (r && bc)) return HTBOTTOMRIGHT;
                if (l) return HTLEFT;
                if (r) return HTRIGHT;
                if (t) return HTTOP;
                if (bo) return HTBOTTOM;
            }
            POINT cp = pt;
            ScreenToClient(h, &cp);
            const float s = scale();
            if (over_max_widget(cp.x / s, cp.y / s)) return HTMAXBUTTON;   // Win11 Snap layouts
            return hit_test(cp.x / s, cp.y / s);
        }
        // Maximise button area (HTMAXBUTTON): drive the widget ourselves;
        // DefWindowProc would draw a classic caption button.
        case WM_NCMOUSEMOVE:
            if (wp == HTMAXBUTTON && max_widget_) {
                if (!nc_tracking_) {
                    TRACKMOUSEEVENT tme{sizeof(tme), TME_LEAVE | TME_NONCLIENT, h, 0};
                    nc_tracking_ = TrackMouseEvent(&tme) != FALSE;
                }
                if (!pressed_) set_hover(max_widget_);
                return 0;
            }
            if (hover_ && hover_ == max_widget_ && !pressed_) set_hover(nullptr);
            break;
        case WM_NCMOUSELEAVE:
            nc_tracking_ = false;
            if (hover_ && hover_ == max_widget_ && !pressed_) {
                POINT pt;
                GetCursorPos(&pt);
                if (SendMessageW(h, WM_NCHITTEST, 0, MAKELPARAM(pt.x, pt.y)) != HTMAXBUTTON) {
                    set_hover(nullptr);
                    tip_hide();
                }
            }
            break;
        case WM_NCLBUTTONDOWN:
        case WM_NCLBUTTONDBLCLK:
            if (wp == HTMAXBUTTON && max_widget_) {
                POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
                ScreenToClient(h, &pt);
                if (GetFocus() != h) SetFocus(h);
                // Captures the mouse: the release arrives as WM_LBUTTONUP.
                mouse_down(pt.x / scale(), pt.y / scale(), false);
                return 0;
            }
            break;
        case WM_NCLBUTTONUP:
            if (wp == HTMAXBUTTON && max_widget_) {
                POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
                ScreenToClient(h, &pt);
                mouse_up(pt.x / scale(), pt.y / scale());
                return 0;
            }
            break;
        case WM_GETMINMAXINFO: {
            auto* mm = reinterpret_cast<MINMAXINFO*>(lp);
            mm->ptMinTrackSize.x = to_px(min_w_);
            mm->ptMinTrackSize.y = to_px(min_h_);
            if (maximizable_ && resizable_) {
                // Maximised = the work area of the window's monitor plus the
                // resize frame on every side (clipped again in WM_NCCALCSIZE).
                MONITORINFO mi{};
                mi.cbSize = sizeof(mi);
                if (GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mi)) {
                    RECT fr{0, 0, 0, 0};
                    AdjustWindowRectEx(&fr, WS_THICKFRAME | WS_CAPTION, FALSE, 0);
                    const int fx = -fr.left, fy = fr.bottom;   // frame (not caption) thickness
                    mm->ptMaxPosition.x = mi.rcWork.left - mi.rcMonitor.left - fx;
                    mm->ptMaxPosition.y = mi.rcWork.top - mi.rcMonitor.top - fy;
                    mm->ptMaxSize.x = (mi.rcWork.right - mi.rcWork.left) + 2 * fx;
                    mm->ptMaxSize.y = (mi.rcWork.bottom - mi.rcWork.top) + 2 * fy;
                    mm->ptMaxTrackSize.x = std::max(mm->ptMaxTrackSize.x, mm->ptMaxSize.x);
                    mm->ptMaxTrackSize.y = std::max(mm->ptMaxTrackSize.y, mm->ptMaxSize.y);
                }
            }
            return 0;
        }
        case WM_SYSCOMMAND:
            // Alt pressed alone would enter invisible menu mode; Alt+Space still works.
            if ((wp & 0xFFF0) == SC_KEYMENU && lp == 0) return 0;
            if ((wp & 0xFFF0) == SC_MAXIMIZE && !(maximizable_ && resizable_)) return 0;
            if ((wp & 0xFFF0) == SC_SIZE && !resizable_) return 0;
            break;
        case WM_DPICHANGED: {
            const D2D1_SIZE_F old_size = size_;   // DIPs
            dpi_ = HIWORD(wp) ? HIWORD(wp) : 96;
            tip_hide();
            if (rt_) {
                rt_->SetDpi(static_cast<float>(dpi_), static_cast<float>(dpi_));
                canvas_.reset();
                canvas_.attach(rt_.Get());
                full_paint_ = true;
            }
            RECT r = *reinterpret_cast<const RECT*>(lp);
            // Keep the DIP size exact: the suggested rect is rounded by the
            // system and drifts by a pixel per monitor crossing.
            if (old_size.width > 0 && old_size.height > 0 && !IsZoomed(h)) {
                r.right = r.left + to_px(old_size.width);
                r.bottom = r.top + to_px(old_size.height);
            }
            internal_size_ = true;
            SetWindowPos(h, nullptr, r.left, r.top, r.right - r.left, r.bottom - r.top,
                         SWP_NOZORDER | SWP_NOACTIVATE);
            internal_size_ = false;
            RECT cr;
            GetClientRect(h, &cr);
            size_ = D2D1::SizeF(cr.right / scale(), cr.bottom / scale());
            rgn_w_ = rgn_h_ = 0;
            update_region();   // SetWindowRgn sends WM_WINDOWPOSCHANGED too
            layout(size_.width, size_.height);
            invalidate();
            return 0;
        }
        case WM_SIZE: {
            if (wp == SIZE_MINIMIZED) {
                tip_hide();
                update_animation();
                return 0;
            }
            const UINT w = LOWORD(lp), hh = HIWORD(lp);
            size_ = D2D1::SizeF(w / scale(), hh / scale());
            if (rt_ && FAILED(rt_->Resize(D2D1::SizeU(std::max(1u, w), std::max(1u, hh))))) discard_target();
            full_paint_ = true;
            update_region();
            layout(size_.width, size_.height);
            invalidate();
            update_animation();
            return 0;
        }
        case WM_ERASEBKGND:
            return 1;
        case WM_PAINT:
            on_paint();
            return 0;
        case WM_DISPLAYCHANGE:
            invalidate();
            break;
        case WM_MOUSEMOVE: {
            if (!tracking_leave_) {
                TRACKMOUSEEVENT tme{sizeof(tme), TME_LEAVE, h, 0};
                tracking_leave_ = TrackMouseEvent(&tme) != FALSE;
            }
            mouse_move(GET_X_LPARAM(lp) / scale(), GET_Y_LPARAM(lp) / scale());
            return 0;
        }
        case WM_MOUSELEAVE:
            tracking_leave_ = false;
            if (!pressed_ && !(hover_ && hover_ == max_widget_ && nc_tracking_)) {
                set_hover(nullptr);
                tip_hide();
            }
            return 0;
        case WM_LBUTTONDOWN:
        case WM_LBUTTONDBLCLK:
            if (GetFocus() != h) SetFocus(h);   // take focus from child controls (search box)
            mouse_down(GET_X_LPARAM(lp) / scale(), GET_Y_LPARAM(lp) / scale(), msg == WM_LBUTTONDBLCLK);
            return 0;
        case WM_LBUTTONUP:
            mouse_up(GET_X_LPARAM(lp) / scale(), GET_Y_LPARAM(lp) / scale());
            return 0;
        case WM_CAPTURECHANGED:
            if (pressed_ && reinterpret_cast<HWND>(lp) != h) cancel_press();
            return 0;
        case WM_MOUSEWHEEL: {
            POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            ScreenToClient(h, &pt);
            Widget* w = widget_at(pt.x / scale(), pt.y / scale());
            if (w && w->enabled && w->on_wheel(GET_WHEEL_DELTA_WPARAM(wp) / static_cast<float>(WHEEL_DELTA))) return 0;
            break;
        }
        case WM_TIMER:
            if (wp == kTimerAnim) {
                LARGE_INTEGER now, freq;
                QueryPerformanceCounter(&now);
                QueryPerformanceFrequency(&freq);
                float dt = static_cast<float>(static_cast<double>(now.QuadPart - last_tick_.QuadPart) /
                                              static_cast<double>(freq.QuadPart));
                last_tick_ = now;
                dt = std::clamp(dt, 0.0f, 0.1f);
                if (!is_really_visible()) {
                    update_animation();
                    return 0;
                }
                on_tick(dt);
                for (size_t i = 0; i < widgets_.size(); ++i) {
                    Widget* w = widgets_[i].get();
                    if (w->visible && w->wants_tick()) w->tick(dt);
                }
                update_animation();
                return 0;
            }
            if (wp == kTimerTip) {
                KillTimer(h, kTimerTip);
                if (hover_ && tip_widget_ == hover_ && (!pressed_ || hover_->dynamic_tooltip())) tip_show();
                return 0;
            }
            if (wp == kTimerProbe) {
                update_animation();
                return 0;
            }
            break;
        case WM_ACTIVATE:
            active_ = LOWORD(wp) != WA_INACTIVE;
            update_animation();
            break;
        case WM_ACTIVATEAPP:
            if (!wp) tip_hide();
            break;
        case WM_SHOWWINDOW:
            if (!wp) tip_hide();
            break;
        case WM_ENTERSIZEMOVE:
            tip_hide();
            break;
        case WM_WINDOWPOSCHANGING: {
            auto* p = reinterpret_cast<WINDOWPOS*>(lp);
            // Fixed-size windows keep their size against Snap / external
            // SetWindowPos; only set_size(), creation and DPI changes resize.
            if (!resizable_ && !internal_size_ && !(p->flags & SWP_NOSIZE) && !IsIconic(h) && p->x > -32000) {
                RECT wr;
                GetWindowRect(h, &wr);
                if (wr.right > wr.left && wr.bottom > wr.top) {
                    p->cx = wr.right - wr.left;
                    p->cy = wr.bottom - wr.top;
                }
            }
            break;
        }
        case WM_INITMENUPOPUP:
            if (HIWORD(lp)) {   // system menu: maximise only if allowed; no size for fixed windows
                const LRESULT r = DefWindowProcW(h, msg, wp, lp);
                HMENU m = reinterpret_cast<HMENU>(wp);
                if (!(maximizable_ && resizable_) || IsZoomed(h)) EnableMenuItem(m, SC_MAXIMIZE, MF_BYCOMMAND | MF_GRAYED);
                if (!resizable_) EnableMenuItem(m, SC_SIZE, MF_BYCOMMAND | MF_GRAYED);
                return r;
            }
            break;
        case WM_CONTEXTMENU: {
            POINT pt{GET_X_LPARAM(lp), GET_Y_LPARAM(lp)};
            float x = -1, y = -1;
            Widget* w = nullptr;
            if (lp == -1) {   // keyboard: below the top-left corner
                RECT wr;
                GetWindowRect(h, &wr);
                pt = POINT{wr.left + to_px(8), wr.top + to_px(24)};
            } else {
                POINT c = pt;
                ScreenToClient(h, &c);
                x = c.x / scale();
                y = c.y / scale();
                w = widget_at(x, y);
            }
            tip_hide();
            if (on_context_menu(pt, x, y, w)) return 0;
            break;
        }
        case WM_SETFOCUS:
        case WM_KILLFOCUS:
            focused_ = msg == WM_SETFOCUS;
            on_focus_changed(focused_);
            break;
        case WM_KEYDOWN:
        case WM_KEYUP:
            if (on_key(static_cast<UINT>(wp), msg == WM_KEYDOWN, (lp & (1 << 30)) != 0)) return 0;
            break;
        case WM_WINDOWPOSCHANGED: {
            const auto* p = reinterpret_cast<const WINDOWPOS*>(lp);
            const LRESULT r = DefWindowProcW(h, msg, wp, lp);   // WM_SIZE / WM_MOVE
            if (!hwnd_) return r;
            if (p->flags & (SWP_SHOWWINDOW | SWP_HIDEWINDOW)) update_animation();
            return r;
        }
        case WM_DESTROY:
            tip_hide();
            set_timer(false);
            KillTimer(h, kTimerProbe);
            probe_on_ = false;
            break;
        default:
            break;
    }
    return DefWindowProcW(h, msg, wp, lp);
}

}  // namespace wp
