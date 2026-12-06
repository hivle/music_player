#include "nowplaying_view.h"

#include "cover_cache.h"
#include "i18n.h"
#include "skin_window.h"

#include "../core/text.h"

#include <algorithm>
#include <cmath>
#include <cwchar>
#include <vector>

namespace wp {

using Microsoft::WRL::ComPtr;
using skin::BtnState;

namespace {

// ---- metrics (DIPs) ----------------------------------------------------------------
constexpr float kBack = 32;              // back arrow button
constexpr float kPad = 28;               // outer side padding (wide layout)
constexpr float kCoverMax = 360, kCoverMin = 160;
constexpr float kRadius = 8;
constexpr float kNarrow = 760;           // below: compact header layout
constexpr float kColGap = 56;            // cover column ↔ lyrics column
constexpr float kLyricMaxW = 560;
constexpr float kReflect = 0.22f;        // reflection height / cover size
constexpr float kTitleH = 32, kSubH = 22;
constexpr float kSlotGap = 18;           // between synced lyric lines
constexpr float kPlainGap = 8;           // between unsynced lines
constexpr float kTransGap = 2;
constexpr float kSmallPt = 14, kBigPt = 17, kTransPt = 10.5f;
constexpr float kTintSecs = 0.4f;        // background tint cross-fade
constexpr float kEmphSecs = 0.28f;       // line grow / shrink
constexpr float kIdleBack = 3.0f;        // browse → follow again
constexpr float kWheelStep = 64;
constexpr float kEdgeFade = 48;          // lines fade out near the column edges
constexpr float kDragSlop = 4;
constexpr float kGutter = 40;           // synced lyrics: side gutters for the browse guide
constexpr uint32_t kDefaultTint = 0x262E38;

D2D1_ROUNDED_RECT rr(const D2D1_RECT_F& r, float rad) { return D2D1_ROUNDED_RECT{r, rad, rad}; }
float clamp01(float v) { return v < 0 ? 0 : v > 1 ? 1 : v; }
float smooth(float t) {
    t = clamp01(t);
    return t * t * (3 - 2 * t);
}
float quant(float a) { return std::round(clamp01(a) * 48.0f) / 48.0f; }   // bounded brush-cache keys
bool same_rect(const D2D1_RECT_F& a, const D2D1_RECT_F& b) {
    return a.left == b.left && a.top == b.top && a.right == b.right && a.bottom == b.bottom;
}
bool same_color(const D2D1_COLOR_F& a, const D2D1_COLOR_F& b) {
    return std::fabs(a.r - b.r) < 0.002f && std::fabs(a.g - b.g) < 0.002f && std::fabs(a.b - b.b) < 0.002f;
}
D2D1_RECT_F intersect(const D2D1_RECT_F& a, const D2D1_RECT_F& b) {
    return D2D1_RECT_F{std::max(a.left, b.left), std::max(a.top, b.top), std::min(a.right, b.right),
                       std::min(a.bottom, b.bottom)};
}
D2D1_RECT_F unite(const D2D1_RECT_F& a, const D2D1_RECT_F& b) {
    return D2D1_RECT_F{std::min(a.left, b.left), std::min(a.top, b.top), std::max(a.right, b.right),
                       std::max(a.bottom, b.bottom)};
}

// Dark, saturation-limited background tint from a cover's average colour.
D2D1_COLOR_F tint_of(int64_t avg) {
    float r = ((avg >> 16) & 0xFF) / 255.0f, g = ((avg >> 8) & 0xFF) / 255.0f, b = (avg & 0xFF) / 255.0f;
    const float mx = std::max({r, g, b}), mn = std::min({r, g, b});
    float h = 0;
    const float d = mx - mn;
    if (d > 1e-4f) {
        if (mx == r) h = std::fmod((g - b) / d, 6.0f);
        else if (mx == g) h = (b - r) / d + 2;
        else h = (r - g) / d + 4;
        if (h < 0) h += 6;
    }
    float s = mx > 0 ? d / mx : 0;
    s = std::min(s, 0.55f) * 0.85f;
    const float v = 0.27f + 0.10f * mx;
    const float cc = v * s, x = cc * (1 - std::fabs(std::fmod(h, 2.0f) - 1)), m = v - cc;
    float rr2 = 0, gg = 0, bb = 0;
    switch (static_cast<int>(h) % 6) {
        case 0: rr2 = cc, gg = x; break;
        case 1: rr2 = x, gg = cc; break;
        case 2: gg = cc, bb = x; break;
        case 3: gg = x, bb = cc; break;
        case 4: rr2 = x, bb = cc; break;
        default: rr2 = cc, bb = x; break;
    }
    const D2D1_COLOR_F c{rr2 + m, gg + m, bb + m, 1};
    return skin::mix(skin::rgb(0x1C222A), c, 0.85f);
}

gfx::TextStyle small_style() { return gfx::TextStyle(gfx::pt(kSmallPt)).wrapping().center().top().no_ellipsis(); }
gfx::TextStyle big_style() {
    return gfx::TextStyle(gfx::pt(kBigPt), DWRITE_FONT_WEIGHT_SEMI_BOLD).wrapping().center().top().no_ellipsis();
}
gfx::TextStyle trans_style() { return gfx::TextStyle(gfx::pt(kTransPt)).wrapping().center().top().no_ellipsis(); }

ComPtr<IDWriteTextLayout> make_layout(const std::wstring& s, const gfx::TextStyle& st, float w, float h, float* out_h) {
    ComPtr<IDWriteTextLayout> l;
    IDWriteTextFormat* f = gfx::format(st);
    if (!f || !gfx::dwrite() ||
        FAILED(gfx::dwrite()->CreateTextLayout(s.c_str(), static_cast<UINT32>(s.size()), f, w, h, &l)))
        return nullptr;
    DWRITE_TEXT_METRICS m{};
    if (out_h) *out_h = SUCCEEDED(l->GetMetrics(&m)) ? m.height : st.size * 1.3f;
    return l;
}

// Boxes of the wrapped lines of a layout (layout coordinates, trailing spaces
// excluded) from line + cluster metrics (HitTestTextRange is not implemented
// everywhere). Returns the number written (≤ max); *total = sum of widths.
int line_boxes(IDWriteTextLayout* l, D2D1_RECT_F* out, int max, float* total) {
    UINT32 nl = 0, nc = 0;
    l->GetLineMetrics(nullptr, 0, &nl);
    l->GetClusterMetrics(nullptr, 0, &nc);
    if (!nl || !nc) return 0;
    std::vector<DWRITE_LINE_METRICS> lm(nl);
    std::vector<DWRITE_CLUSTER_METRICS> cm(nc);
    if (FAILED(l->GetLineMetrics(lm.data(), nl, &nl)) || FAILED(l->GetClusterMetrics(cm.data(), nc, &nc))) return 0;
    const float maxw = l->GetMaxWidth();
    const DWRITE_TEXT_ALIGNMENT align = l->GetTextAlignment();
    UINT32 ci = 0;
    float y = 0;
    int n = 0;
    *total = 0;
    for (UINT32 k = 0; k < nl; ++k) {
        const UINT32 visible = lm[k].length - lm[k].trailingWhitespaceLength;
        UINT32 used = 0;
        float w = 0;
        while (ci < nc && used < lm[k].length) {
            if (used < visible) w += cm[ci].width;
            used += cm[ci].length;
            ++ci;
        }
        const float left = align == DWRITE_TEXT_ALIGNMENT_CENTER ? (maxw - w) * 0.5f
                           : align == DWRITE_TEXT_ALIGNMENT_TRAILING ? maxw - w : 0.0f;
        if (n < max) {
            out[n++] = D2D1_RECT_F{left, y, left + w, y + lm[k].height};
            *total += w;
        }
        y += lm[k].height;
    }
    return n;
}

// Horizontal extent of chars [start, start+len) in a single-line layout,
// in layout coordinates (vertical: the line box, paragraph-aligned).
bool range_box(IDWriteTextLayout* l, UINT32 start, UINT32 len, D2D1_RECT_F& out) {
    UINT32 nc = 0;
    l->GetClusterMetrics(nullptr, 0, &nc);
    DWRITE_TEXT_METRICS tm{};
    if (!nc || FAILED(l->GetMetrics(&tm))) return false;
    std::vector<DWRITE_CLUSTER_METRICS> cm(nc);
    if (FAILED(l->GetClusterMetrics(cm.data(), nc, &nc))) return false;
    float x = 0, x0 = -1, x1 = 0, full = 0;
    UINT32 pos = 0;
    for (UINT32 i = 0; i < nc; ++i) {
        if (pos >= start && pos < start + len) {
            if (x0 < 0) x0 = x;
            x1 = x + cm[i].width;
        }
        x += cm[i].width;
        pos += cm[i].length;
    }
    full = x;
    if (x0 < 0) return false;
    const float maxw = l->GetMaxWidth();
    const DWRITE_TEXT_ALIGNMENT align = l->GetTextAlignment();
    const float left = full >= maxw ? 0.0f
                       : align == DWRITE_TEXT_ALIGNMENT_CENTER ? (maxw - full) * 0.5f
                       : align == DWRITE_TEXT_ALIGNMENT_TRAILING ? maxw - full : 0.0f;
    out = D2D1_RECT_F{left + x0, tm.top, std::min(maxw, left + x1), tm.top + tm.height};
    return out.right > out.left;
}

}  // namespace

std::unique_ptr<View> make_nowplaying_view() { return std::make_unique<NowPlayingView>(); }

NowPlayingView::NowPlayingView() {
    tint_from_ = tint_to_ = skin::rgb(kDefaultTint);
}

NowPlayingView::~NowPlayingView() = default;

// ---- model ---------------------------------------------------------------------------

bool NowPlayingView::load_track() {
    App& app = App::get();
    const TrackInfo* t = app.now_playing();
    if (!t) {
        const bool changed = has_track_;
        has_track_ = false;
        path_.clear();
        title_.clear();
        artist_.clear();
        album_.clear();
        sub_.clear();
        album_key_.clear();
        sub_dirty_ = true;
        return changed;
    }
    const bool changed = !has_track_ || t->path != path_ || t->start != start_;
    has_track_ = true;
    path_ = t->path;
    start_ = t->start;
    title_ = text::widen(t->title.empty() ? t->display_name() : t->title);
    artist_ = text::widen(t->artist);
    album_ = text::widen(t->album);
    sub_ = artist_;
    if (!album_.empty()) {
        if (!sub_.empty()) sub_ += L"  ·  ";
        sub_ += album_;
    }
    album_key_ = Library::album_key(*t);
    sub_dirty_ = true;
    if (changed) {
        cover_missing_ = true;
        tint_pending_ = true;
    }
    return changed;
}

D2D1_COLOR_F NowPlayingView::tint_now() const { return skin::mix(tint_from_, tint_to_, smooth(tint_t_)); }

void NowPlayingView::retint(bool animate) {
    D2D1_COLOR_F target = skin::rgb(kDefaultTint);
    if (has_track_) {
        CoverCache& cc = App::get().covers();
        const int64_t avg = cc.average_color(path_);
        if (avg >= 0) {
            target = tint_of(avg);
        } else if (cc.state(path_, 256) != CoverCache::State::None) {
            tint_pending_ = true;   // wait for the decode (CoverReady)
            return;
        }
    }
    tint_pending_ = false;
    if (same_color(target, tint_to_)) return;
    tint_from_ = tint_now();
    tint_to_ = target;
    tint_t_ = animate ? 0.0f : 1.0f;
    if (!animate) invalidate();
    request_tick();
}

float NowPlayingView::emphasis(int i) const {
    if (i == cur_) return e_cur_;
    if (i == prev_) return e_prev_;
    return 0;
}

void NowPlayingView::build_lyrics() {
    const Lyrics& ly = App::get().lyrics();
    lines_.clear();
    synced_ = ly.synced && !ly.empty();
    // Synced lyrics keep side gutters free for the browse guide's time / play marks.
    const float w = std::max(40.0f, skin::width(col_) - (synced_ ? 2 * kGutter : 0.0f));
    text_w_ = w;
    const gfx::TextStyle ss = small_style(), bs = big_style(), ts = trans_style();
    lines_.resize(ly.lines.size());
    float y = 0;
    const float gap = synced_ ? kSlotGap : kPlainGap;
    for (size_t i = 0; i < ly.lines.size(); ++i) {
        const LyricLine& src = ly.lines[i];
        Line& L = lines_[i];
        std::wstring txt = text::widen(src.text);
        if (txt.empty() && synced_) txt = L"♪";   // instrumental gap
        L.small = make_layout(txt, ss, w, 10000, &L.small_h);
        if (synced_) {
            L.big = make_layout(txt, bs, w, 10000, &L.big_h);
            if (L.big) L.nsub = line_boxes(L.big.Get(), L.sub, 6, &L.sub_total);
        }
        if (!src.translation.empty()) L.trans = make_layout(text::widen(src.translation), ts, w, 10000, &L.trans_h);
        L.text_h = L.small_h;   // grows towards big_h while the line is current
        L.y = y;
        L.h = L.text_h + (L.trans ? kTransGap + L.trans_h : 0.0f);
        y += L.h + gap;
    }
    content_h_ = lines_.empty() ? 0 : y - gap;
    built_w_ = skin::width(col_);
    built_font_ = gfx::ui_font();
    lyrics_dirty_ = false;
    guide_line_ = -1;
}

int NowPlayingView::current_line() const {
    if (!synced_ || lines_.empty()) return -1;
    App& app = App::get();
    const int n = app.lyrics().line_at(app.lyrics_time());
    return n < static_cast<int>(lines_.size()) ? n : static_cast<int>(lines_.size()) - 1;
}

void NowPlayingView::set_current(int line, bool snap) {
    if (line == cur_) return;
    prev_ = snap ? -1 : cur_;
    e_prev_ = snap ? 0.0f : e_cur_;
    cur_ = line;
    e_cur_ = snap ? 1.0f : 0.0f;
    last_progress_ = -1;
}

float NowPlayingView::line_center(int i) const {
    if (lines_.empty()) return 0;
    i = std::clamp(i, 0, static_cast<int>(lines_.size()) - 1);
    return lines_[i].y + lines_[i].text_h * 0.5f;
}

// The current line grows from small_h to big_h (and the previous one shrinks
// back): lines after them move down by the growth. O(1).
float NowPlayingView::shift(int i) const {
    float d = 0;
    if (cur_ >= 0 && i > cur_ && lines_[cur_].big) d += (lines_[cur_].big_h - lines_[cur_].small_h) * e_cur_;
    if (prev_ >= 0 && i > prev_ && lines_[prev_].big) d += (lines_[prev_].big_h - lines_[prev_].small_h) * e_prev_;
    return d;
}

float NowPlayingView::text_h(int i) const {
    const Line& L = lines_[i];
    return L.big ? L.small_h + (L.big_h - L.small_h) * emphasis(i) : L.small_h;
}

float NowPlayingView::follow_target() const {
    if (cur_ < 0 || cur_ >= static_cast<int>(lines_.size())) return line_center(0);
    const Line& L = lines_[cur_];   // final state: current line at full size
    return L.y + (L.big ? L.big_h : L.small_h) * 0.5f;
}

float NowPlayingView::min_scroll() const { return synced_ ? line_center(0) : 0.0f; }

float NowPlayingView::max_scroll() const {
    if (synced_) return line_center(static_cast<int>(lines_.size()) - 1);
    return std::max(0.0f, content_h_ - (skin::height(col_) - 32));
}

void NowPlayingView::snap_scroll() {
    browsing_ = false;
    dragging_ = false;
    idle_ = 0;
    cur_ = -2;
    set_current(current_line(), true);
    target_ = scroll_ = synced_ ? follow_target() : 0.0f;
}

void NowPlayingView::end_browse() {
    if (!browsing_) return;
    browsing_ = false;
    idle_ = 0;
    guide_line_ = -1;
    target_ = follow_target();
    invalidate_lyrics();
    request_tick();
}

void NowPlayingView::go_back() {
    App& app = App::get();
    if (app.can_go_back()) {
        app.go_back();
    } else {
        ViewRef v;
        v.kind = ViewKind::Albums;
        app.navigate(v);
    }
}

void NowPlayingView::navigate_album() {
    App& app = App::get();
    if (album_.empty() || app.library().find_album(album_key_) < 0) return;
    ViewRef v;
    v.kind = ViewKind::Album;
    v.album_key = album_key_;
    app.navigate(v);
}

// ---- view interface --------------------------------------------------------------------

void NowPlayingView::activate(const ViewRef&) {
    if (load_track()) lyrics_dirty_ = true;
    if (tint_pending_) retint(false);
    if (!lyrics_dirty_) snap_scroll();
    hover_ = press_ = Hit();
    invalidate();
    request_tick();
}

void NowPlayingView::deactivate() {
    browsing_ = dragging_ = drag_armed_ = false;
    hover_ = press_ = Hit();
    mouse_in_ = false;
}

void NowPlayingView::app_event(AppEvent e) {
    switch (e) {
        case AppEvent::TrackChanged:
            load_track();
            retint(visible);
            lyrics_dirty_ = true;
            invalidate();
            request_tick();
            break;
        case AppEvent::LyricsChanged:
            lyrics_dirty_ = true;
            invalidate();
            request_tick();
            break;
        case AppEvent::CoverReady:
            if (tint_pending_) retint(visible);
            if (visible && has_track_ && cover_missing_ && window()) window()->invalidate(cover_bounds());
            break;
        case AppEvent::PlayStateChanged:
            if (load_track()) {   // e.g. stopped → nothing playing
                retint(visible);
                lyrics_dirty_ = true;
                invalidate();
            } else if (visible && !lyrics_dirty_ && synced_ && !browsing_) {
                // Picks up seeks made while paused.
                const int n = current_line();
                if (n != cur_) {
                    set_current(n, false);
                    target_ = follow_target();
                }
                invalidate_lyrics();
            }
            request_tick();
            break;
        case AppEvent::SettingsChanged:
            sub_dirty_ = true;
            invalidate();
            break;
        default: break;
    }
}

bool NowPlayingView::key(UINT vk, bool down, bool repeat) {
    if (vk != VK_ESCAPE) return false;
    if (down && !repeat) {
        if (browsing_ || dragging_) {
            dragging_ = drag_armed_ = false;
            end_browse();
        } else {
            go_back();
        }
    }
    return true;
}

// ---- geometry ----------------------------------------------------------------------------

void NowPlayingView::ensure_layout() {
    if (!same_rect(rect, laid_rect_)) {
        laid_rect_ = rect;
        const float W = skin::width(rect), H = skin::height(rect);
        back_ = skin::rect_xywh(rect.left + 12, rect.top + 10, kBack, kBack);
        narrow_ = W < kNarrow;
        if (!narrow_) {
            const float top = rect.top + 48, bottom = rect.bottom - 22;
            const float text_h = kTitleH + kSubH;
            const float drop = 4;   // cover → title, on top of half the reflection
            float s = std::min({kCoverMax, (bottom - top - text_h - drop) / (1 + kReflect * 0.5f),
                                (W - 2 * kPad - kColGap) * 0.45f});
            s = std::floor(std::max(kCoverMin, s));
            const float lc = std::max(s, 250.0f);
            const float lw = std::min(kLyricMaxW, W - 2 * kPad - lc - kColGap);
            const float total = lc + kColGap + lw;
            const float x0 = rect.left + std::floor((W - total) * 0.5f);
            const float block = s + drop + s * kReflect * 0.5f + text_h;
            const float y0 = top + std::max(0.0f, std::floor((bottom - top - block) * 0.45f));
            cover_ = skin::rect_xywh(x0 + std::floor((lc - s) * 0.5f), y0, s, s);
            refl_ = skin::rect(cover_.left, cover_.bottom + 2, cover_.right, cover_.bottom + 2 + std::floor(s * kReflect));
            const float ty = cover_.bottom + drop + std::floor(s * kReflect * 0.5f);
            title_rect_ = skin::rect(x0 - 12, ty, x0 + lc + 12, ty + kTitleH);
            sub_rect_ = skin::rect(x0 - 12, ty + kTitleH, x0 + lc + 12, ty + kTitleH + kSubH);
            col_ = skin::rect(x0 + lc + kColGap, rect.top + 20, x0 + total, rect.bottom - 20);
        } else {
            const float s = std::floor(std::clamp(std::min(H * 0.3f, W * 0.3f), 96.0f, 160.0f));
            cover_ = skin::rect_xywh(rect.left + 56, rect.top + 16, s, s);
            refl_ = skin::rect(cover_.left, cover_.bottom, cover_.right, cover_.bottom);
            const float tx = cover_.right + 20;
            const float ty = std::floor((cover_.top + cover_.bottom - kTitleH - kSubH) * 0.5f);
            title_rect_ = skin::rect(tx, ty, rect.right - 24, ty + kTitleH);
            sub_rect_ = skin::rect(tx, ty + kTitleH, rect.right - 24, ty + kTitleH + kSubH);
            col_ = skin::rect(rect.left + 24, cover_.bottom + 14, rect.right - 24, rect.bottom - 10);
        }
        sub_dirty_ = true;
    }
    if (sub_dirty_) {
        sub_dirty_ = false;
        sub_layout_.Reset();
        album_rect_ = D2D1_RECT_F{0, 0, 0, 0};
        if (!sub_.empty()) {
            gfx::TextStyle st(gfx::pt(10.5f));
            if (!narrow_) st.center();
            sub_layout_ = make_layout(sub_, st, skin::width(sub_rect_), skin::height(sub_rect_), nullptr);
            D2D1_RECT_F b;
            if (sub_layout_ && !album_.empty() &&
                range_box(sub_layout_.Get(), static_cast<UINT32>(sub_.size() - album_.size()),
                          static_cast<UINT32>(album_.size()), b))
                album_rect_ = intersect(skin::rect(sub_rect_.left + b.left, sub_rect_.top + b.top, sub_rect_.left + b.right,
                                                   sub_rect_.top + b.bottom),
                                        sub_rect_);
        }
    }
    const bool font_changed = built_font_ != gfx::ui_font();
    if (lyrics_dirty_ || font_changed) {
        build_lyrics();
        snap_scroll();
    } else if (built_w_ != skin::width(col_)) {
        build_lyrics();
        cur_ = -2;
        set_current(current_line(), true);
        if (!browsing_) target_ = scroll_ = synced_ ? follow_target() : std::min(scroll_, max_scroll());
        target_ = scroll_ = std::clamp(scroll_, min_scroll(), std::max(min_scroll(), max_scroll()));
    }
}

D2D1_RECT_F NowPlayingView::cover_bounds() const {
    const float g = skin::width(cover_) * 0.3f + 14;
    D2D1_RECT_F r = skin::inflate(cover_, g, g);
    r.bottom = std::max(r.bottom, refl_.bottom + 2);
    return intersect(r, rect);
}

float NowPlayingView::line_screen_top(int i) const {
    const float y = lines_[i].y;
    if (synced_) return std::round((col_.top + col_.bottom) * 0.5f - scroll_ + y + shift(i));
    const float avail = skin::height(col_) - 32;
    const float top = content_h_ <= avail ? col_.top + 16 + std::floor((avail - content_h_) * 0.5f) : col_.top + 16;
    return std::round(top - scroll_ + y);
}

int NowPlayingView::line_at_y(float y) const {
    if (lines_.empty()) return -1;
    const float base = line_screen_top(0) - lines_[0].y;
    const float local = y - base;
    const float half = (synced_ ? kSlotGap : kPlainGap) * 0.5f;
    // First line whose slot (with half gaps) ends after `local` (positions are monotonic).
    int lo = 0, hi = static_cast<int>(lines_.size());
    while (lo < hi) {
        const int m = (lo + hi) / 2;
        const float end = lines_[m].y + shift(m) + lines_[m].h + (text_h(m) - lines_[m].small_h) + half;
        if (end < local) lo = m + 1;
        else hi = m;
    }
    if (lo >= static_cast<int>(lines_.size()) || local < lines_[lo].y + shift(lo) - half) return -1;
    return lo;
}

D2D1_RECT_F NowPlayingView::lyrics_clip() const { return skin::inflate(col_, 12, 0); }

D2D1_RECT_F NowPlayingView::line_rect(int i) const {
    if (i < 0 || i >= static_cast<int>(lines_.size())) return D2D1_RECT_F{0, 0, 0, 0};
    const float top = line_screen_top(i);
    const float h = lines_[i].h + text_h(i) - lines_[i].small_h;
    const D2D1_RECT_F r = intersect(skin::rect(col_.left - 12, top - 8, col_.right + 12, top + h + 8), lyrics_clip());
    return r.bottom > r.top ? r : D2D1_RECT_F{0, 0, 0, 0};
}

NowPlayingView::Hit NowPlayingView::hit(float x, float y) const {
    Hit h;
    if (skin::contains(back_, x, y)) {
        h.part = Part::Back;
        return h;
    }
    if (!has_track_) return h;
    if (!album_.empty() && skin::contains(skin::inflate(album_rect_, 2, 2), x, y) &&
        App::get().library().find_album(album_key_) >= 0) {
        h.part = Part::Album;
        return h;
    }
    if (!lines_.empty() && skin::contains(col_, x, y)) {
        h.part = Part::Lyrics;
        if (synced_) {
            h.line = line_at_y(y);
            if (h.line >= 0) h.part = Part::Line;
        }
    }
    return h;
}

void NowPlayingView::invalidate_hit(const Hit& h) {
    if (!window()) return;
    switch (h.part) {
        case Part::Back: window()->invalidate(skin::inflate(back_, 2, 2)); break;
        case Part::Album: window()->invalidate(sub_rect_); break;
        case Part::Line: {
            const D2D1_RECT_F r = line_rect(h.line);
            if (r.bottom > r.top) window()->invalidate(r);
            break;
        }
        default: break;
    }
}

void NowPlayingView::set_hover(const Hit& h) {
    if (h == hover_) return;
    invalidate_hit(hover_);
    hover_ = h;
    invalidate_hit(hover_);
}

void NowPlayingView::invalidate_lyrics() {
    if (window() && visible) window()->invalidate(lyrics_clip());
}

// ---- mouse ---------------------------------------------------------------------------------

void NowPlayingView::on_mouse_down(float x, float y) {
    mouse_x_ = x, mouse_y_ = y;
    press_ = hit(x, y);
    invalidate_hit(press_);
    drag_armed_ = press_.part == Part::Line || press_.part == Part::Lyrics;
    dragging_ = false;
    press_y_ = y;
    press_scroll_ = scroll_;
}

void NowPlayingView::on_double_click(float x, float y) { on_mouse_down(x, y); }

void NowPlayingView::on_mouse_move(float x, float y) {
    mouse_in_ = true;
    mouse_x_ = x, mouse_y_ = y;
    if (drag_armed_) {
        if (!dragging_ && std::fabs(y - press_y_) > kDragSlop) {
            dragging_ = true;
            if (synced_) browsing_ = true;
            set_hover(Hit());
        }
        if (dragging_) {
            const float lo = min_scroll(), hi = std::max(lo, max_scroll());
            target_ = scroll_ = std::clamp(press_scroll_ - (y - press_y_), lo, hi);
            idle_ = 0;
            invalidate_lyrics();
            return;
        }
    }
    set_hover(hit(x, y));
}

void NowPlayingView::on_mouse_up(float x, float y, bool inside) {
    const Hit p = press_;
    press_ = Hit();
    drag_armed_ = false;
    if (dragging_) {
        dragging_ = false;
        idle_ = 0;
        request_tick();
        set_hover(hit(x, y));
        return;
    }
    invalidate_hit(p);
    const Hit h = hit(x, y);
    if (!inside || h != p) return;
    switch (h.part) {
        case Part::Back: go_back(); break;
        case Part::Album: navigate_album(); break;
        case Part::Line:
            if (h.line >= 0 && h.line < static_cast<int>(App::get().lyrics().lines.size())) {
                App::get().seek(App::get().lyrics().lines[h.line].time);
                browsing_ = false;
                guide_line_ = -1;
                idle_ = 0;
                set_current(h.line, false);
                target_ = follow_target();
                invalidate_lyrics();
                request_tick();
            }
            break;
        default: break;
    }
}

bool NowPlayingView::on_wheel(float notches) {
    if (!has_track_ || lines_.empty()) return false;
    const float lo = min_scroll(), hi = std::max(lo, max_scroll());
    if (hi <= lo) return false;
    if (synced_) browsing_ = true;
    idle_ = 0;
    target_ = std::clamp(target_ - notches * kWheelStep, lo, hi);
    invalidate_lyrics();
    request_tick();
    return true;
}

void NowPlayingView::on_mouse_leave() {
    mouse_in_ = false;
    if (!dragging_) set_hover(Hit());
}

void NowPlayingView::on_capture_lost() {
    if (dragging_) idle_ = 0;
    dragging_ = drag_armed_ = false;
    invalidate_hit(press_);
    press_ = Hit();
    request_tick();
}

// ---- animation -----------------------------------------------------------------------------

bool NowPlayingView::wants_tick() const {
    if (!visible) return false;
    if (tint_t_ < 1) return true;
    if (!has_track_ || lines_.empty()) return false;
    if (e_cur_ < 1 || e_prev_ > 0 || (browsing_ && !dragging_)) return true;
    if (!dragging_ && std::fabs(target_ - scroll_) > 0.25f) return true;
    return synced_ && App::get().state() == PlayState::Playing;
}

void NowPlayingView::tick(float dt) {
    if (!window()) return;
    if (tint_t_ < 1) {
        tint_t_ = std::min(1.0f, tint_t_ + dt / kTintSecs);
        window()->invalidate(rect);
    }
    if (lyrics_dirty_ || lines_.empty()) return;   // rebuilt on the next paint
    bool moved = false;
    if (synced_) {
        const int n = current_line();
        if (n != cur_) {
            set_current(n, false);
            moved = true;
        }
        if (!browsing_) target_ = follow_target();
    }
    if (e_cur_ < 1) e_cur_ = std::min(1.0f, e_cur_ + dt / kEmphSecs), moved = true;
    if (e_prev_ > 0) e_prev_ = std::max(0.0f, e_prev_ - dt / kEmphSecs), moved = true;
    if (!dragging_ && std::fabs(target_ - scroll_) > 0.25f) {
        // Exponential ease-out, frame-rate independent.
        const float k = 1.0f - std::exp(-dt * (browsing_ ? 14.0f : 7.0f));
        scroll_ += (target_ - scroll_) * k;
        if (std::fabs(target_ - scroll_) <= 0.25f) scroll_ = target_;
        moved = true;
    }
    if (browsing_ && !dragging_) {
        idle_ += dt;
        if (idle_ >= kIdleBack) {
            end_browse();
            moved = true;
        }
    }
    if (moved) {
        invalidate_lyrics();
        if (mouse_in_ && !drag_armed_) set_hover(hit(mouse_x_, mouse_y_));
        last_progress_ = -1;
    } else if (synced_ && cur_ >= 0) {
        // Steady state: only the karaoke sweep of the current line changes.
        App& app = App::get();
        const float p = app.lyrics().progress(cur_, app.lyrics_time());
        if (std::fabs(p - last_progress_) > 0.002f) {
            last_progress_ = p;
            const D2D1_RECT_F r = line_rect(cur_);
            if (r.bottom > r.top) window()->invalidate(r);
        }
    }
}

// ---- painting --------------------------------------------------------------------------------

D2D1_COLOR_F NowPlayingView::bg_at(float y) const {
    const D2D1_COLOR_F top = tint_now();
    const D2D1_COLOR_F bottom = skin::mix(top, skin::rgb(0x0C0E11), 0.82f);
    return skin::mix(top, bottom, clamp01((y - rect.top) / std::max(1.0f, skin::height(rect))));
}

void NowPlayingView::paint_background(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& clip) {
    rt->FillRectangle(clip, c.vgrad(rect.top, rect.bottom, bg_at(rect.top), bg_at(rect.bottom)));
    // Faint top gloss (the 2010 skin).
    const float gh = std::min(110.0f, skin::height(rect) * 0.25f);
    const D2D1_RECT_F g = skin::rect(rect.left, rect.top, rect.right, rect.top + gh);
    if (skin::intersects(g, clip)) rt->FillRectangle(intersect(g, clip), c.vgrad(g.top, g.bottom, skin::white(0.045f), skin::white(0)));
}

void NowPlayingView::paint_disc(ID2D1RenderTarget* rt, skin::Canvas& c, D2D1_POINT_2F o, float r,
                                const D2D1_COLOR_F& hole) {
    const skin::Palette& p = skin::palette();
    const D2D1_GRADIENT_STOP body[3] = {{0.0f, skin::rgb(0x2A2F36)}, {0.75f, skin::rgb(0x16191D)}, {1.0f, skin::rgb(0x0B0D10)}};
    rt->FillEllipse(D2D1::Ellipse(o, r, r), c.radial(o, D2D1_POINT_2F{0, 0}, r, r, body, 3));
    // Grooves.
    for (int i = 0; i < 5; ++i) {
        const float gr = r * (0.52f + i * 0.095f);
        rt->DrawEllipse(D2D1::Ellipse(o, gr, gr), c.solid(skin::white(i % 2 ? 0.025f : 0.045f)), 1.0f);
    }
    // Sheen: two soft diagonal highlights.
    const D2D1_GRADIENT_STOP sheen[5] = {{0.0f, skin::white(0)},    {0.30f, skin::white(0.10f)}, {0.45f, skin::white(0)},
                                         {0.70f, skin::white(0.06f)}, {0.85f, skin::white(0)}};
    rt->FillEllipse(D2D1::Ellipse(o, r, r),
                    c.linear(D2D1_POINT_2F{o.x - r, o.y - r}, D2D1_POINT_2F{o.x + r, o.y + r}, sheen, 5));
    rt->DrawEllipse(D2D1::Ellipse(o, r - 0.5f, r - 0.5f), c.solid(skin::white(0.10f)), 1.0f);
    // Label.
    const float lr = r * 0.34f;
    rt->FillEllipse(D2D1::Ellipse(o, lr, lr), c.vgrad(o.y - lr, o.y + lr, p.lyric_sung_top, p.accent_deep));
    rt->FillEllipse(D2D1::Ellipse(D2D1_POINT_2F{o.x, o.y - lr * 0.45f}, lr * 0.8f, lr * 0.5f),
                    c.vgrad(o.y - lr, o.y, skin::white(0.35f), skin::white(0)));
    rt->DrawEllipse(D2D1::Ellipse(o, lr - 0.5f, lr - 0.5f), c.solid(skin::black(0.35f)), 1.0f);
    const float hr = std::max(2.5f, r * 0.045f);
    rt->FillEllipse(D2D1::Ellipse(o, hr, hr), c.solid(hole));
    rt->DrawEllipse(D2D1::Ellipse(o, hr, hr), c.solid(skin::black(0.4f)), 1.0f);
}

void NowPlayingView::paint_cover(ID2D1RenderTarget* rt, skin::Canvas& c) {
    App& app = App::get();
    const float s = skin::width(cover_);
    const D2D1_RECT_F cv = cover_;
    const float px = s * (window() ? window()->scale() : 1.0f);
    ID2D1Bitmap* bmp = path_.empty() ? nullptr : app.covers().get(rt, path_, px);
    cover_missing_ = bmp == nullptr;
    if (bmp) {
        if (!cover_brush_)
            rt->CreateBitmapBrush(bmp,
                                  D2D1::BitmapBrushProperties(D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP,
                                                              D2D1_BITMAP_INTERPOLATION_MODE_LINEAR),
                                  &cover_brush_);
        else
            cover_brush_->SetBitmap(bmp);
    }
    const bool img = bmp && cover_brush_;
    float k = 1, ox = 0, oy = 0;
    if (img) {
        const D2D1_SIZE_F bs = bmp->GetSize();
        k = std::max(s / std::max(1.0f, bs.width), s / std::max(1.0f, bs.height));   // fill, crop centre
        ox = (s - bs.width * k) * 0.5f;
        oy = (s - bs.height * k) * 0.5f;
    }

    // Reflection: the cover mirrored about its bottom edge, faded into the background.
    if (skin::height(refl_) > 1 && skin::intersects(refl_, clip_)) {
        const float m = (cv.bottom + refl_.top) * 0.5f;
        rt->PushAxisAlignedClip(intersect(refl_, clip_), D2D1_ANTIALIAS_MODE_ALIASED);
        const D2D1_RECT_F rr_ = skin::rect(refl_.left, refl_.top, refl_.right, refl_.top + s);
        if (img) {
            cover_brush_->SetOpacity(0.30f);
            cover_brush_->SetTransform(D2D1::Matrix3x2F::Scale(k, -k) *
                                       D2D1::Matrix3x2F::Translation(cv.left + ox, 2 * m - cv.top - oy));
            rt->FillRoundedRectangle(rr(rr_, kRadius), cover_brush_.Get());
            cover_brush_->SetOpacity(1.0f);
        } else {
            rt->FillRoundedRectangle(rr(rr_, kRadius), c.solid(skin::white(0.05f)));
        }
        rt->PopAxisAlignedClip();
        const D2D1_GRADIENT_STOP fade[3] = {{0.0f, skin::alpha(bg_at(refl_.top), 0.15f)},
                                            {0.55f, skin::alpha(bg_at(refl_.top + skin::height(refl_) * 0.55f), 0.8f)},
                                            {1.0f, bg_at(refl_.bottom)}};
        rt->FillRectangle(refl_, c.linear(D2D1_POINT_2F{0, refl_.top}, D2D1_POINT_2F{0, refl_.bottom}, fade, 3));
    }

    // Soft light behind the cover.
    const D2D1_POINT_2F ctr{(cv.left + cv.right) * 0.5f, (cv.top + cv.bottom) * 0.5f};
    const float gr = s * 0.78f + 10;
    const D2D1_GRADIENT_STOP glow[2] = {{0.0f, skin::white(narrow_ ? 0.03f : 0.06f)}, {1.0f, skin::white(0)}};
    rt->FillEllipse(D2D1::Ellipse(ctr, gr, gr), c.radial(ctr, D2D1_POINT_2F{0, 0}, gr, gr, glow, 2));

    // Soft shadow: stacked translucent rounded rects.
    const int layers = 6;
    for (int i = layers; i >= 1; --i) {
        const float d = i * (s > 200 ? 2.4f : 1.6f);
        const float dy = 3.0f + i * 1.1f;
        rt->FillRoundedRectangle(rr(skin::rect(cv.left - d, cv.top - d + dy, cv.right + d, cv.bottom + d + dy), kRadius + d),
                                 c.solid(skin::black(0.07f)));
    }

    if (img) {
        cover_brush_->SetTransform(D2D1::Matrix3x2F::Scale(k, k) * D2D1::Matrix3x2F::Translation(cv.left + ox, cv.top + oy));
        rt->FillRoundedRectangle(rr(cv, kRadius), cover_brush_.Get());
    } else {
        rt->FillRoundedRectangle(rr(cv, kRadius), c.vgrad(cv.top, cv.bottom, skin::rgb(0x313A45), skin::rgb(0x181D23)));
        paint_disc(rt, c, ctr, s * 0.32f, skin::rgb(0x1E242B));
    }
    // Glossy top highlight + rims.
    const float gh = s * 0.45f;
    rt->FillRoundedRectangle(rr(skin::rect(cv.left, cv.top, cv.right, cv.top + gh), kRadius),
                             c.vgrad(cv.top, cv.top + gh, skin::white(0.16f), skin::white(0)));
    rt->DrawRoundedRectangle(rr(skin::inflate(cv, -0.5f, -0.5f), kRadius - 0.5f), c.solid(skin::white(0.12f)), 1.0f);
    rt->DrawRoundedRectangle(rr(skin::inflate(cv, 0.5f, 0.5f), kRadius + 0.5f), c.solid(skin::black(0.5f)), 1.0f);
}

void NowPlayingView::paint_texts(ID2D1RenderTarget* rt, skin::Canvas& c) {
    const skin::Palette& p = skin::palette();
    gfx::TextStyle ts(gfx::pt(narrow_ ? 15 : 16), DWRITE_FONT_WEIGHT_SEMI_BOLD);
    if (!narrow_) ts.center();
    gfx::draw_text(rt, title_, title_rect_, ts, c.solid(skin::white(0.97f)));
    if (!sub_layout_) return;
    rt->DrawTextLayout(D2D1_POINT_2F{sub_rect_.left, sub_rect_.top}, sub_layout_.Get(), c.solid(p.text2));
    if ((hover_.part == Part::Album || press_.part == Part::Album) && skin::intersects(album_rect_, clip_)) {
        // Link look: the album name brightens and gets an underline.
        rt->PushAxisAlignedClip(intersect(album_rect_, clip_), D2D1_ANTIALIAS_MODE_ALIASED);
        rt->DrawTextLayout(D2D1_POINT_2F{sub_rect_.left, sub_rect_.top}, sub_layout_.Get(), c.solid(p.text));
        rt->PopAxisAlignedClip();
        const float uy = std::floor(album_rect_.bottom) - 1.5f;
        rt->FillRectangle(skin::rect(album_rect_.left, uy, album_rect_.right, uy + 1), c.solid(skin::alpha(p.text, 0.8f)));
    }
}

void NowPlayingView::paint_line(ID2D1RenderTarget* rt, skin::Canvas& c, int i, double t) {
    const skin::Palette& p = skin::palette();
    const Line& L = lines_[i];
    const float top = line_screen_top(i);
    const float w = text_w_;
    if (!skin::intersects(line_rect(i), clip_)) return;
    const float th = text_h(i);
    const float cx = (col_.left + col_.right) * 0.5f, cy = top + th * 0.5f;
    const float mid = (col_.top + col_.bottom) * 0.5f;
    const float e = synced_ ? emphasis(i) : 0.0f;

    float a = 1;
    if (synced_) {
        const float d = std::min(1.0f, std::fabs(cy - mid) / std::max(1.0f, skin::height(col_) * 0.5f));
        a = 1.0f - 0.70f * std::pow(d, 1.2f);
        if (browsing_ && i == guide_line_) a = std::max(a, 0.95f);
    }
    const float edge = std::min(cy - col_.top, col_.bottom - cy) / kEdgeFade;
    a *= smooth(edge);
    a = std::max(a, e);   // the current line stays fully visible
    a = quant(a);
    if (a <= 0.01f) return;

    if (synced_ && hover_.part == Part::Line && hover_.line == i && !dragging_)
        rt->FillRoundedRectangle(rr(skin::rect(col_.left - 8, top - 6, col_.right + 8, top + L.h + th - L.small_h + 6), 6),
                                 c.solid(skin::white(0.05f)));

    D2D1_MATRIX_3X2_F old;
    rt->GetTransform(&old);
    const D2D1_COLOR_F normal = synced_ ? skin::mix(p.text2, p.text, 0.45f) : skin::alpha(p.text, 0.88f);
    if (e < 1 && L.small) {
        const float sc = 1 + (kBigPt / kSmallPt - 1) * e;
        rt->SetTransform(D2D1::Matrix3x2F::Translation(-w * 0.5f, -L.small_h * 0.5f) * D2D1::Matrix3x2F::Scale(sc, sc) *
                         D2D1::Matrix3x2F::Translation(cx, std::round(cy)) * old);
        const D2D1_COLOR_F col = skin::mix(normal, p.lyric_base, e);
        rt->DrawTextLayout(D2D1_POINT_2F{0, 0}, L.small.Get(), c.solid(skin::alpha(col, quant(a * (1 - e) * col.a))));
    }
    if (e > 0 && L.big) {
        const float sc = kSmallPt / kBigPt + (1 - kSmallPt / kBigPt) * e;
        rt->SetTransform(D2D1::Matrix3x2F::Translation(-w * 0.5f, -L.big_h * 0.5f) * D2D1::Matrix3x2F::Scale(sc, sc) *
                         D2D1::Matrix3x2F::Translation(cx, std::round(cy)) * old);
        const float ab = quant(a * e);
        rt->DrawTextLayout(D2D1_POINT_2F{0, 0}, L.big.Get(), c.solid(skin::alpha(p.lyric_base, ab)));
        if (i == cur_ && L.sub_total > 0) {
            const float oy = std::round(cy);
            float sung = App::get().lyrics().progress(i, t) * L.sub_total;
            for (int k = 0; k < L.nsub && sung > 0.01f; ++k) {
                const D2D1_RECT_F& r = L.sub[k];
                const float take = std::min(skin::width(r), sung);
                sung -= take;
                const bool whole = take >= skin::width(r) - 0.01f;
                const D2D1_RECT_F sr = skin::rect(r.left - (k == 0 ? 3 : 0), r.top - 4, r.left + take + (whole ? 3 : 0), r.bottom + 4);
                // Skip sub-lines outside the repaint area (empty clips upset some drivers).
                const D2D1_RECT_F scr = skin::rect((sr.left - w * 0.5f) * sc + cx, (sr.top - L.big_h * 0.5f) * sc + oy,
                                                   (sr.right - w * 0.5f) * sc + cx, (sr.bottom - L.big_h * 0.5f) * sc + oy);
                if (!skin::intersects(scr, clip_)) continue;
                rt->PushAxisAlignedClip(sr, D2D1_ANTIALIAS_MODE_ALIASED);
                rt->DrawTextLayout(D2D1_POINT_2F{0, 0}, L.big.Get(),
                                   c.vgrad(r.top + 2, r.bottom - 2, skin::alpha(p.lyric_sung_top, ab),
                                           skin::alpha(p.lyric_sung_bottom, ab)));
                rt->PopAxisAlignedClip();
            }
        }
    }
    rt->SetTransform(old);
    if (L.trans) {
        const D2D1_COLOR_F col = skin::mix(p.text2, p.text, e * 0.6f);
        rt->DrawTextLayout(D2D1_POINT_2F{cx - w * 0.5f, top + th + kTransGap}, L.trans.Get(),
                           c.solid(skin::alpha(col, quant(a * (0.8f + 0.2f * e)))));
    }
}

void NowPlayingView::paint_lyrics(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& clip) {
    const D2D1_RECT_F lc = lyrics_clip();
    if (!skin::intersects(clip, lc)) return;
    const skin::Palette& p = skin::palette();
    if (lines_.empty()) {
        gfx::draw_text(rt, T(L"No lyrics", L"暂无歌词"), col_, gfx::TextStyle(gfx::pt(12)).center(),
                       c.solid(skin::alpha(p.text2, 0.85f)));
        return;
    }
    rt->PushAxisAlignedClip(intersect(lc, clip), D2D1_ANTIALIAS_MODE_ALIASED);
    const float mid = std::round((col_.top + col_.bottom) * 0.5f);
    if (synced_ && browsing_) {
        // Guide: thin line through the centre + time of the line under it.
        const int g = line_at_y(mid);
        if (g != guide_line_) {
            guide_line_ = g;
            guide_text_ = g >= 0 ? text::widen(text::format_time(App::get().lyrics().lines[g].time)) : std::wstring();
        }
        const float x0 = col_.left + 4, x1 = col_.right - 22;
        rt->FillRectangle(skin::rect(x0, mid - 0.5f, x1, mid + 0.5f),
                          c.linear(D2D1_POINT_2F{x0, 0}, D2D1_POINT_2F{x1, 0}, skin::alpha(p.accent, 0.55f), skin::white(0.06f)));
    }
    const double t = App::get().lyrics_time();
    const float base = line_screen_top(0) - lines_[0].y;
    const float from = std::max(clip.top, lc.top) - base - 12 - shift(static_cast<int>(lines_.size()));
    auto it = std::lower_bound(lines_.begin(), lines_.end(), from, [](const Line& l, float v) { return l.y + l.h + 40 < v; });
    const float to = std::min(clip.bottom, lc.bottom) - base + 12;
    for (int i = static_cast<int>(it - lines_.begin()); i < static_cast<int>(lines_.size()); ++i) {
        if (lines_[i].y + shift(i) > to) break;
        paint_line(rt, c, i, t);
    }
    if (synced_ && browsing_) {
        // Time of the line under the guide, on a small pill above the text.
        const float x1 = col_.right - 22;
        if (!guide_text_.empty()) {
            const gfx::TextStyle ts = gfx::TextStyle(gfx::pt(8.5f), DWRITE_FONT_WEIGHT_SEMI_BOLD).center();
            const float tw = gfx::measure_text(guide_text_, ts).width + 14;
            const D2D1_RECT_F pill = skin::rect(col_.left, mid - 9, col_.left + tw, mid + 9);
            rt->FillRoundedRectangle(rr(pill, 9), c.solid(skin::alpha(bg_at(mid), 0.92f)));
            rt->DrawRoundedRectangle(rr(skin::inflate(pill, -0.5f, -0.5f), 8.5f), c.solid(skin::alpha(p.accent, 0.5f)), 1.0f);
            gfx::draw_text(rt, guide_text_, pill, ts, c.solid(p.accent));
        }
        skin::draw_icon(c, skin::Icon::Play, skin::rect(x1 + 6, mid - 6, x1 + 18, mid + 6), skin::alpha(p.accent, 0.8f), 10);
    }
    rt->PopAxisAlignedClip();
}

void NowPlayingView::paint_back(ID2D1RenderTarget* rt, skin::Canvas& c) {
    BtnState st = BtnState::Normal;
    const bool hot = hover_.part == Part::Back, down = press_.part == Part::Back;
    if (down && hot) st = BtnState::Pressed;
    else if (hot || down) st = BtnState::Hover;
    const D2D1_COLOR_F fg = skin::draw_flat_button(c, back_, st);
    const float cx = (back_.left + back_.right) * 0.5f - 1, cy = (back_.top + back_.bottom) * 0.5f + (st == BtnState::Pressed ? 1 : 0);
    ID2D1SolidColorBrush* b = c.solid(fg);
    rt->DrawLine(D2D1_POINT_2F{cx + 3.5f, cy - 7}, D2D1_POINT_2F{cx - 3.5f, cy}, b, 2.0f, gfx::round_stroke());
    rt->DrawLine(D2D1_POINT_2F{cx - 3.5f, cy}, D2D1_POINT_2F{cx + 3.5f, cy + 7}, b, 2.0f, gfx::round_stroke());
}

void NowPlayingView::paint_nothing(ID2D1RenderTarget* rt, skin::Canvas& c) {
    const skin::Palette& p = skin::palette();
    const float W = skin::width(rect), H = skin::height(rect);
    const float r = std::clamp(std::min(W, H) * 0.2f, 56.0f, 120.0f);
    const D2D1_POINT_2F o{std::round(rect.left + W * 0.5f), std::round(rect.top + H * 0.5f - 24)};
    // Shadow.
    for (int i = 4; i >= 1; --i) {
        const float d = i * 2.5f;
        rt->FillEllipse(D2D1::Ellipse(D2D1_POINT_2F{o.x, o.y + 4 + i}, r + d, r + d), c.solid(skin::black(0.06f)));
    }
    paint_disc(rt, c, o, r, bg_at(o.y));
    gfx::draw_text(rt, T(L"Nothing playing", L"未在播放"), skin::rect(rect.left + 16, o.y + r + 22, rect.right - 16, o.y + r + 50),
                   gfx::TextStyle(gfx::pt(13), DWRITE_FONT_WEIGHT_SEMI_BOLD).center(), c.solid(p.text2));
}

void NowPlayingView::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    skin::Canvas& c = s.canvas;
    if (brush_rt_.Get() != rt) {   // render target recreated: drop device resources
        cover_brush_.Reset();
        brush_rt_ = rt;
    }
    ensure_layout();
    const D2D1_RECT_F clip = intersect(window() ? window()->paint_clip() : rect, rect);
    if (clip.right <= clip.left || clip.bottom <= clip.top) return;
    clip_ = clip;
    if (tint_pending_) retint(true);
    paint_background(rt, c, clip);
    if (!has_track_) {
        paint_nothing(rt, c);
    } else {
        if (skin::intersects(clip, cover_bounds())) paint_cover(rt, c);
        if (skin::intersects(clip, unite(title_rect_, sub_rect_))) paint_texts(rt, c);
        paint_lyrics(rt, c, clip);
    }
    if (skin::intersects(clip, skin::inflate(back_, 2, 2))) paint_back(rt, c);
}

}  // namespace wp
