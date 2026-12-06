#include "dock.h"

#include "skin_window.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstdlib>

namespace wp {

namespace {

bool touching(const RECT& a, const RECT& b) {
    constexpr int tol = 2;   // absorbs px rounding of DIP sizes across DPI changes
    const bool vov = std::min(a.bottom, b.bottom) - std::max(a.top, b.top) > 0;
    const bool hov = std::min(a.right, b.right) - std::max(a.left, b.left) > 0;
    if (vov && (std::abs(a.right - b.left) <= tol || std::abs(b.right - a.left) <= tol)) return true;
    if (hov && (std::abs(a.bottom - b.top) <= tol || std::abs(b.bottom - a.top) <= tol)) return true;
    return false;
}

RECT work_area(const RECT& r) {
    MONITORINFO mi{};
    mi.cbSize = sizeof(mi);
    GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mi);
    return mi.rcWork;
}

// Keeps the smallest |delta| that is within the snap distance.
struct Best {
    int limit;
    int value = 0;
    bool found = false;
    explicit Best(int d) : limit(d) {}
    void consider(int delta) {
        if (std::abs(delta) > limit) return;
        if (!found || std::abs(delta) < std::abs(value)) {
            value = delta;
            found = true;
        }
    }
};

bool visible(SkinWindow* w) { return w && w->hwnd() && IsWindowVisible(w->hwnd()) && !IsIconic(w->hwnd()); }

}  // namespace

DockManager::~DockManager() {
    for (Entry& e : list_)
        if (e.w && e.w->dock_ == this) e.w->dock_ = nullptr;
}

DockManager::Entry* DockManager::find(const SkinWindow* w) {
    for (Entry& e : list_)
        if (e.w == w) return &e;
    return nullptr;
}

const DockManager::Entry* DockManager::find(const SkinWindow* w) const {
    for (const Entry& e : list_)
        if (e.w == w) return &e;
    return nullptr;
}

void DockManager::set_main(SkinWindow* w) {
    add(w);
    main_ = w;
    last_main_valid_ = false;
    update_docking();
}

void DockManager::add(SkinWindow* w) {
    if (!w || find(w)) return;
    Entry e;
    e.w = w;
    list_.push_back(e);
    w->dock_ = this;
    update_docking();
}

void DockManager::remove(SkinWindow* w) {
    for (auto it = list_.begin(); it != list_.end(); ++it) {
        if (it->w == w) {
            list_.erase(it);
            break;
        }
    }
    if (w && w->dock_ == this) w->dock_ = nullptr;
    if (main_ == w) {
        main_ = nullptr;
        for (Entry& e : list_) e.docked = false;
    }
    if (sizing_ == w) sizing_ = nullptr;
    if (dpi_moving_ == w) dpi_moving_ = nullptr;
}

bool DockManager::is_docked(const SkinWindow* w) const {
    const Entry* e = find(w);
    return e && e->docked;
}

int DockManager::snap_px(const SkinWindow* w) const {
    return std::max(1, static_cast<int>(std::lround(snap_dips_ * (w ? w->scale() : 1.0f))));
}

void DockManager::update_docking() {
    if (!main_ || !main_->hwnd() || IsIconic(main_->hwnd())) {
        if (!main_)
            for (Entry& e : list_) e.docked = false;
        return;
    }
    const size_t n = list_.size();
    std::vector<RECT> rc(n);
    std::vector<char> eligible(n, 0), reached(n, 0);
    size_t root = n;
    for (size_t i = 0; i < n; ++i) {
        Entry& e = list_[i];
        if (!e.w->hwnd()) continue;
        GetWindowRect(e.w->hwnd(), &rc[i]);
        if (e.w == main_) {
            root = i;
            eligible[i] = 1;
        } else {
            eligible[i] = (IsWindowVisible(e.w->hwnd()) || e.docked) ? 1 : 0;
        }
    }
    if (root == n) return;
    std::vector<size_t> queue{root};
    reached[root] = 1;
    for (size_t q = 0; q < queue.size(); ++q) {
        const size_t a = queue[q];
        for (size_t b = 0; b < n; ++b) {
            if (reached[b] || !eligible[b]) continue;
            if (touching(rc[a], rc[b])) {
                reached[b] = 1;
                queue.push_back(b);
            }
        }
    }
    const RECT& mr = rc[root];
    for (size_t i = 0; i < n; ++i) {
        Entry& e = list_[i];
        e.docked = (i != root) && reached[i];
        e.offset = POINT{rc[i].left - mr.left, rc[i].top - mr.top};
    }
    last_main_ = mr;
    last_main_valid_ = true;
}

void DockManager::follow_main(const RECT& mr) {
    int count = 0;
    for (const Entry& e : list_)
        if (e.docked && e.w->hwnd()) ++count;
    if (count == 0) return;
    applying_ = true;
    HDWP dwp = BeginDeferWindowPos(count);
    for (const Entry& e : list_) {
        if (!dwp) break;
        if (!e.docked || !e.w->hwnd()) continue;
        const int x = mr.left + e.offset.x, y = mr.top + e.offset.y;
        RECT er;
        GetWindowRect(e.w->hwnd(), &er);
        if (er.left == x && er.top == y) continue;
        dwp = DeferWindowPos(dwp, e.w->hwnd(), nullptr, x, y, 0, 0,
                             SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
    if (dwp) EndDeferWindowPos(dwp);
    applying_ = false;
}

void DockManager::on_enter_size_move(SkinWindow* w) {
    sizing_ = w;
    if (w == main_) update_docking();
}

void DockManager::on_exit_size_move(SkinWindow* w) {
    if (sizing_ == w) sizing_ = nullptr;
    update_docking();
}

void DockManager::on_moving(SkinWindow* w, RECT* r) {
    if (applying_ || !r) return;
    const int d = snap_px(w);
    const bool group = (w == main_);
    // Rects of everything that moves together, at the proposed position.
    RECT moving[16];
    int nm = 0;
    moving[nm++] = *r;
    if (group) {
        for (const Entry& e : list_) {
            if (!e.docked || !visible(e.w) || nm >= 16) continue;
            RECT er;
            GetWindowRect(e.w->hwnd(), &er);
            const int ww = er.right - er.left, hh = er.bottom - er.top;
            moving[nm++] = RECT{r->left + e.offset.x, r->top + e.offset.y, r->left + e.offset.x + ww,
                                r->top + e.offset.y + hh};
        }
    }
    Best bx(d), by(d);
    for (int i = 0; i < nm; ++i) {
        const RECT& m = moving[i];
        for (const Entry& e : list_) {
            if (e.w == w || (group && e.docked) || !visible(e.w)) continue;
            RECT t;
            GetWindowRect(e.w->hwnd(), &t);
            const bool vnear = m.top < t.bottom + d && m.bottom > t.top - d;
            const bool hnear = m.left < t.right + d && m.right > t.left - d;
            if (vnear) {
                bx.consider(t.right - m.left);   // our left edge to their right edge
                bx.consider(t.left - m.right);
            }
            if (hnear) {
                by.consider(t.bottom - m.top);
                by.consider(t.top - m.bottom);
            }
            // Edge alignment when stacked / side by side.
            if (hnear && (std::abs(m.top - t.bottom) <= d || std::abs(m.bottom - t.top) <= d)) {
                bx.consider(t.left - m.left);
                bx.consider(t.right - m.right);
            }
            if (vnear && (std::abs(m.left - t.right) <= d || std::abs(m.right - t.left) <= d)) {
                by.consider(t.top - m.top);
                by.consider(t.bottom - m.bottom);
            }
        }
        const RECT wa = work_area(m);
        bx.consider(wa.left - m.left);
        bx.consider(wa.right - m.right);
        by.consider(wa.top - m.top);
        by.consider(wa.bottom - m.bottom);
    }
    if (bx.found) OffsetRect(r, bx.value, 0);
    if (by.found) OffsetRect(r, 0, by.value);
    if (group) follow_main(*r);
}

void DockManager::on_sizing(SkinWindow* w, WPARAM edge, RECT* r) {
    if (applying_ || !r) return;
    const int d = snap_px(w);
    const bool L = edge == WMSZ_LEFT || edge == WMSZ_TOPLEFT || edge == WMSZ_BOTTOMLEFT;
    const bool R = edge == WMSZ_RIGHT || edge == WMSZ_TOPRIGHT || edge == WMSZ_BOTTOMRIGHT;
    const bool T = edge == WMSZ_TOP || edge == WMSZ_TOPLEFT || edge == WMSZ_TOPRIGHT;
    const bool B = edge == WMSZ_BOTTOM || edge == WMSZ_BOTTOMLEFT || edge == WMSZ_BOTTOMRIGHT;
    Best bl(d), br(d), bt(d), bb(d);
    auto edges_x = [&](Best& b, int v, int a, int c) {
        b.consider(a - v);
        b.consider(c - v);
    };
    for (const Entry& e : list_) {
        if (e.w == w || !visible(e.w)) continue;
        RECT t;
        GetWindowRect(e.w->hwnd(), &t);
        const bool vnear = r->top < t.bottom + d && r->bottom > t.top - d;
        const bool hnear = r->left < t.right + d && r->right > t.left - d;
        if (vnear && L) edges_x(bl, r->left, t.left, t.right);
        if (vnear && R) edges_x(br, r->right, t.left, t.right);
        if (hnear && T) edges_x(bt, r->top, t.top, t.bottom);
        if (hnear && B) edges_x(bb, r->bottom, t.top, t.bottom);
    }
    const RECT wa = work_area(*r);
    if (L) bl.consider(wa.left - r->left);
    if (R) br.consider(wa.right - r->right);
    if (T) bt.consider(wa.top - r->top);
    if (B) bb.consider(wa.bottom - r->bottom);
    const int minw = w->to_px(w->min_w_), minh = w->to_px(w->min_h_);
    if (bl.found && r->right - (r->left + bl.value) >= minw) r->left += bl.value;
    if (br.found && (r->right + br.value) - r->left >= minw) r->right += br.value;
    if (bt.found && r->bottom - (r->top + bt.value) >= minh) r->top += bt.value;
    if (bb.found && (r->bottom + bb.value) - r->top >= minh) r->bottom += bb.value;
}

void DockManager::on_pos_changing(SkinWindow* w, WINDOWPOS* p) {
    if (applying_ || !p || w != main_ || (p->flags & SWP_NOMOVE)) return;
    if (!w->hwnd() || IsIconic(w->hwnd()) || p->x <= -32000 || p->y <= -32000) return;
    if (!last_main_valid_) return;
    // Move the group together with (just before) the main window.
    RECT mr{p->x, p->y, p->x + (last_main_.right - last_main_.left), p->y + (last_main_.bottom - last_main_.top)};
    follow_main(mr);
}

void DockManager::on_pos_changed(SkinWindow* w) {
    if (applying_ || !w || !w->hwnd()) return;
    if (w == main_) {
        if (IsIconic(w->hwnd())) return;
        RECT mr;
        GetWindowRect(w->hwnd(), &mr);
        if (mr.left <= -32000) return;
        follow_main(mr);
        last_main_ = mr;
        last_main_valid_ = true;
        return;
    }
    // A tool window moved or resized programmatically: re-evaluate contact.
    if (sizing_ == nullptr && dpi_moving_ != w) update_docking();
}

void DockManager::on_dpi_changed(SkinWindow* w, UINT old_dpi, UINT new_dpi, RECT& r) {
    if (!w || !old_dpi || !new_dpi || old_dpi == new_dpi) return;
    if (w == main_) {
        // Every window of the group is laid out in DIPs, so the px offsets
        // scale with the main window (the others follow as they cross).
        const double k = static_cast<double>(new_dpi) / old_dpi;
        for (Entry& e : list_) {
            if (e.w == main_) continue;
            e.offset.x = static_cast<LONG>(std::lround(e.offset.x * k));
            e.offset.y = static_cast<LONG>(std::lround(e.offset.y * k));
        }
        return;
    }
    const Entry* e = find(w);
    if (!e || !e->docked || !main_ || !main_->hwnd() || IsIconic(main_->hwnd())) return;
    RECT mr;
    GetWindowRect(main_->hwnd(), &mr);
    if (mr.left <= -32000) return;
    OffsetRect(&r, mr.left + e->offset.x - r.left, mr.top + e->offset.y - r.top);
    // While the group changes DPI window by window, sizes are transiently
    // inconsistent: don't let this resize re-evaluate (and break) the chain.
    dpi_moving_ = w;
}

void DockManager::on_dpi_changed_done(SkinWindow* w) {
    if (dpi_moving_ == w) dpi_moving_ = nullptr;
}

void DockManager::on_visibility_changed(SkinWindow* w) {
    if (applying_) return;
    if (w == main_) return;
    update_docking();
}

// ---- persistence ------------------------------------------------------------------

std::string DockManager::save(const SkinWindow* w) const {
    if (!w || !w->hwnd()) return {};
    WINDOWPLACEMENT wpl{};
    wpl.length = sizeof(wpl);
    RECT r = w->window_rect();
    if (IsIconic(w->hwnd()) && GetWindowPlacement(w->hwnd(), &wpl)) r = wpl.rcNormalPosition;
    const int wd = static_cast<int>(std::lround((r.right - r.left) / w->scale()));
    const int hd = static_cast<int>(std::lround((r.bottom - r.top) / w->scale()));
    char buf[96];
    std::snprintf(buf, sizeof(buf), "%ld,%ld,%d,%d,%d", static_cast<long>(r.left), static_cast<long>(r.top), wd, hd,
                  is_docked(w) ? 1 : 0);
    return buf;
}

bool DockManager::parse(const std::string& s, RECT& out, bool& docked) {
    long x = 0, y = 0;
    int w = 0, h = 0, d = 0;
    if (std::sscanf(s.c_str(), "%ld,%ld,%d,%d,%d", &x, &y, &w, &h, &d) < 4) return false;
    if (w <= 0 || h <= 0 || w > 20000 || h > 20000) return false;
    out = RECT{static_cast<LONG>(x), static_cast<LONG>(y), static_cast<LONG>(x + w), static_cast<LONG>(y + h)};
    docked = d != 0;
    return true;
}

void DockManager::ensure_on_screen(SkinWindow* w) {
    RECT r = w->window_rect();
    const RECT wa = work_area(r);
    RECT inter;
    const int need = w->to_px(40);
    if (IntersectRect(&inter, &r, &wa) && (inter.right - inter.left) >= std::min<LONG>(need, r.right - r.left) &&
        (inter.bottom - inter.top) >= std::min<LONG>(need, r.bottom - r.top))
        return;
    const int ww = r.right - r.left, hh = r.bottom - r.top;
    int x = std::clamp<int>(r.left, wa.left, std::max<int>(wa.left, wa.right - ww));
    int y = std::clamp<int>(r.top, wa.top, std::max<int>(wa.top, wa.bottom - hh));
    w->move_to(x, y);
}

bool DockManager::restore(SkinWindow* w, const std::string& s) {
    RECT r;
    bool docked = false;
    if (!w || !w->hwnd() || !parse(s, r, docked)) return false;
    w->move_to(r.left, r.top);   // may change DPI first
    w->set_size(static_cast<float>(r.right - r.left), static_cast<float>(r.bottom - r.top));
    ensure_on_screen(w);
    update_docking();
    if (Entry* e = find(w)) {
        if (w != main_) e->docked = docked || e->docked;
        if (main_ && main_->hwnd()) {
            RECT mr = main_->window_rect(), wr = w->window_rect();
            e->offset = POINT{wr.left - mr.left, wr.top - mr.top};
        }
    }
    return true;
}

}  // namespace wp
