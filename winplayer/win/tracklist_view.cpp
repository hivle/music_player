// TrackListView: Songs / Album page / Playlist. See tracklist_view.h.

#include "tracklist_view.h"

#include <commctrl.h>

#include <algorithm>
#include <cmath>
#include <cwctype>
#include <numeric>
#include <unordered_set>

#include "../core/playlist_io.h"
#include "../core/text.h"
#include "cover_cache.h"
#include "i18n.h"
#include "skin_window.h"

using Microsoft::WRL::ComPtr;

namespace wp {

namespace {

using skin::BtnState;
using skin::Icon;

constexpr float kHeaderH = 44;      // fixed header (Songs / Playlist)
constexpr float kAlbumPad = 20;     // album header: padding above/below the cover
constexpr float kAlbumCover = 160;
constexpr float kAlbumH = kAlbumPad + kAlbumCover + kAlbumPad;
constexpr float kGroupH = 62;       // album header row in grouped lists
constexpr float kGroupCover = 48;
constexpr float kGroupCoverTop = 8; // group row top → cover
constexpr float kRowH = 28;
constexpr float kTopPad = 4;
constexpr float kBottomPad = 24;
constexpr float kSide = 20;
constexpr float kRowL = 12, kRowR = 14;   // row background insets (scrollbar on the right)
constexpr float kBtnH = 24;
constexpr float kAlbumBtnH = 26;
constexpr float kGroupPlayW = 26, kGroupPlayH = 20;   // rectangular play button over a group cover
constexpr float kWheelStep = 112;   // 4 rows per notch
constexpr float kDragEdge = 36;

constexpr uint32_t kHeaderBg = 0x1C2025;   // matte toolbar / album header panel
constexpr UINT kMsgEndRename = WM_APP + 0x60;   // posted to the rename EDIT itself

uint64_t fnv64(std::string_view s, uint64_t h = 1469598103934665603ull) {
    for (unsigned char c : s) {
        h ^= c;
        h *= 1099511628211ull;
    }
    return h;
}

// Placeholder tones (light, dark), mixed into a flat matte fill.
constexpr uint32_t kPlaceholder[][2] = {
    {0x3B6290, 0x1A2A40}, {0x2F706B, 0x153431}, {0x5D4C8E, 0x281F44}, {0x7E3F55, 0x371A25},
    {0x5F6B3B, 0x2A2F18}, {0x4B5664, 0x20262E}, {0x8C5C2F, 0x3B2612}, {0x2E5E86, 0x14283C},
};
constexpr int kPlaceholderCount = sizeof(kPlaceholder) / sizeof(kPlaceholder[0]);

std::wstring first_letter(const std::wstring& s) {
    for (size_t i = 0; i < s.size(); ++i) {
        const wchar_t ch = s[i];
        if (ch < 0x80 && !std::iswalnum(ch)) continue;
        if (ch == 0x3010 || ch == 0x300C || ch == 0x300E || ch == 0x300A || ch == 0xFF08) continue;
        if (ch >= 0xD800 && ch <= 0xDBFF && i + 1 < s.size()) return s.substr(i, 2);
        if (ch < 0x250) return std::wstring(1, static_cast<wchar_t>(std::towupper(ch)));
        return std::wstring(1, ch);
    }
    return L"♪";
}

std::string_view parent_dir(std::string_view p) {
    const size_t k = p.find_last_of("\\/");
    return k == std::string_view::npos ? std::string_view() : p.substr(0, k);
}

std::string_view file_stem(std::string_view p) {
    const size_t k = p.find_last_of("\\/");
    if (k != std::string_view::npos) p.remove_prefix(k + 1);
    const size_t d = p.rfind('.');
    if (d != std::string_view::npos && d > 0) p = p.substr(0, d);
    return p;
}

std::wstring songs_text(size_t n) {
    if (ui_lang() == Lang::Zh) return std::to_wstring(n) + L" 首歌曲";
    return std::to_wstring(n) + (n == 1 ? L" song" : L" songs");
}

std::wstring total_text(double seconds) {
    if (!(seconds > 0)) return {};
    const long long mins = static_cast<long long>(std::llround(seconds / 60.0));
    const long long h = mins / 60, m = mins % 60;
    if (ui_lang() == Lang::Zh) {
        if (h > 0) return std::to_wstring(h) + L" 小时 " + std::to_wstring(m) + L" 分钟";
        return std::to_wstring(std::max(1LL, m)) + L" 分钟";
    }
    if (h > 0) return std::to_wstring(h) + L" hr " + std::to_wstring(m) + L" min";
    return std::to_wstring(std::max(1LL, m)) + L" min";
}

void join(std::wstring& out, const std::wstring& part) {
    if (part.empty()) return;
    if (!out.empty()) out += L"  ·  ";
    out += part;
}

// ---- rename EDIT ------------------------------------------------------------------------

LRESULT CALLBACK rename_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR ref) {
    auto* v = reinterpret_cast<TrackListView*>(ref);
    switch (msg) {
        case WM_GETDLGCODE: return DLGC_WANTALLKEYS | DefSubclassProc(h, msg, wp, lp);
        case WM_KEYDOWN:
            if (wp == VK_RETURN || wp == VK_ESCAPE) {
                PostMessageW(h, kMsgEndRename, wp == VK_RETURN ? 1 : 0, 0);
                return 0;
            }
            break;
        case WM_CHAR:
            if (wp == L'\r' || wp == 27 || wp == L'\t') return 0;   // no beep
            break;
        case WM_KILLFOCUS: PostMessageW(h, kMsgEndRename, 1, 0); break;
        case kMsgEndRename:
            v->end_rename(wp != 0);   // destroys h
            return 0;
        case WM_NCDESTROY: RemoveWindowSubclass(h, &rename_proc, id); break;
        default: break;
    }
    return DefSubclassProc(h, msg, wp, lp);
}

}  // namespace

std::unique_ptr<View> make_tracklist_view(ViewKind kind) { return std::make_unique<TrackListView>(kind); }

TrackListView::TrackListView(ViewKind kind) : kind_(kind) { ref_.kind = kind; }

TrackListView::~TrackListView() {
    if (edit_ && IsWindow(edit_)) {
        RemoveWindowSubclass(edit_, &rename_proc, 1);
        DestroyWindow(edit_);
    }
    if (edit_font_) DeleteObject(edit_font_);
}

// ---- model ---------------------------------------------------------------------------

// Index of the editable user playlist shown, or -1 (other kinds, history).
int TrackListView::playlist_index() const {
    if (kind_ != ViewKind::Playlist) return -1;
    const int i = ref_.playlist;
    return i >= 0 && i < App::get().playlist_count() ? i : -1;
}

bool TrackListView::is_history() const {
    return kind_ == ViewKind::Playlist && ref_.playlist == kHistoryPlaylist;
}

// The playlist behind this view: a user playlist or the play history.
int TrackListView::list_slot() const { return is_history() ? kHistoryPlaylist : playlist_index(); }

const std::vector<TrackInfo>* TrackListView::source() const {
    App& app = App::get();
    if (kind_ == ViewKind::Playlist) {
        const int i = list_slot();
        return i != -1 ? &app.playlist(i).items() : nullptr;
    }
    return &app.library().tracks();
}

const TrackInfo* TrackListView::track(int vis) const {
    if (vis < 0 || vis >= static_cast<int>(src_.size())) return nullptr;
    const std::vector<TrackInfo>* s = source();
    const int i = src_[vis];
    return s && i >= 0 && i < static_cast<int>(s->size()) ? &(*s)[i] : nullptr;
}

uint64_t TrackListView::identity(const TrackInfo& t) const {
    if (kind_ == ViewKind::Playlist) return t.id;
    return fnv64(t.path) ^ (static_cast<uint64_t>(std::llround(t.start * 1000.0)) * 0x9E3779B97F4A7C15ull);
}

bool TrackListView::stale() const {
    App& app = App::get();
    if (search_ != app.search()) return true;
    if (kind_ == ViewKind::Playlist) {
        const int i = list_slot();
        if (i != pl_index_) return true;
        if (i != -1 && app.playlist(i).version() != pl_version_) return true;
    }
    return app.library().version() != lib_version_;
}

QueueSource TrackListView::queue_source() const {
    QueueSource q;
    switch (kind_) {
        case ViewKind::Album:
            q.kind = QueueSource::Kind::Album;
            q.album_key = ref_.album_key;
            break;
        case ViewKind::Playlist:
            q.kind = QueueSource::Kind::Playlist;
            q.playlist = ref_.playlist;
            break;
        default: q.kind = QueueSource::Kind::Songs; break;
    }
    return q;
}

void TrackListView::rebuild(bool keep_position) {
    App& app = App::get();
    const Library& lib = app.library();

    // Remember what the user looks at, by identity (the source may already
    // have changed under the old indices, so use the ids captured at build).
    std::vector<uint64_t> ids_sel;
    uint64_t focus_id = 0, anchor_id = 0, top_id = 0;
    float top_delta = 0;
    const int old_n = static_cast<int>(ids_.size());
    if (sel_count_ > 0)
        for (int i = 0; i < old_n && i < static_cast<int>(sel_.size()); ++i)
            if (sel_[i]) ids_sel.push_back(ids_[i]);
    if (focus_ >= 0 && focus_ < old_n) focus_id = ids_[focus_];
    if (anchor_ >= 0 && anchor_ < old_n) anchor_id = ids_[anchor_];
    if (keep_position && !hold_offset_ && !rows_.empty()) {
        int r = row_at(offset_);
        if (r < 0) r = offset_ < rows_.front().y ? 0 : -1;
        if (r >= 0) {
            const Row& R = rows_[r];
            const int vis = R.kind == RowKind::Track ? R.index : groups_[R.index].first;
            if (vis >= 0 && vis < old_n) {
                top_id = ids_[vis];
                top_delta = offset_ - rows_[track_row_[vis]].y;
            }
        }
    }

    src_.clear();
    groups_.clear();
    rows_.clear();
    track_row_.clear();
    ids_.clear();
    for (TextSlot& s : slots_) s.vis = -1;
    album_ = -1;
    multi_disc_ = false;
    artist_col_ = true;
    search_ = app.search();
    lib_version_ = lib.version();
    pl_index_ = list_slot();
    pl_version_ = pl_index_ != -1 ? app.playlist(pl_index_).version() : ~0ull;

    const std::vector<TrackInfo>* s = source();
    if (kind_ == ViewKind::Album) {
        album_ = lib.find_album(ref_.album_key);
        if (album_ >= 0) {
            const Album& a = lib.albums()[album_];
            if (search_.empty()) {
                src_ = a.tracks;
            } else {
                std::vector<int> hits = lib.search_tracks(search_);   // ascending
                for (int t : a.tracks)
                    if (std::binary_search(hits.begin(), hits.end(), t)) src_.push_back(t);
            }
        }
    } else if (kind_ == ViewKind::Songs) {
        if (search_.empty()) {
            src_.resize(lib.tracks().size());
            std::iota(src_.begin(), src_.end(), 0);
        } else {
            src_ = lib.search_tracks(search_);
        }
    } else if (pl_index_ != -1) {
        const Playlist& pl = app.playlist(pl_index_);
        if (search_.empty()) {
            src_.resize(pl.size());
            std::iota(src_.begin(), src_.end(), 0);
        } else {
            src_ = pl.filter(search_);
        }
    }
    if (s)
        src_.erase(std::remove_if(src_.begin(), src_.end(),
                                  [&](int i) { return i < 0 || i >= static_cast<int>(s->size()); }),
                   src_.end());
    const int n = static_cast<int>(src_.size());

    ids_.resize(n);
    for (int i = 0; i < n; ++i) ids_[i] = identity((*s)[src_[i]]);

    // Rows.
    rows_.reserve(n + n / 6 + 1);
    track_row_.resize(n);
    if (kind_ == ViewKind::Album) {
        float y = kAlbumH;
        const std::string* album_artist = album_ >= 0 ? &lib.albums()[album_].artist : nullptr;
        bool differs = false;
        for (int i = 0; i < n; ++i) {
            const TrackInfo& t = (*s)[src_[i]];
            if (t.disc_no > 1) multi_disc_ = true;
            if (!differs && album_artist && !t.artist.empty() && t.artist != *album_artist) differs = true;
            track_row_[i] = static_cast<int>(rows_.size());
            rows_.push_back(Row{y, i, RowKind::Track, static_cast<uint8_t>(i & 1)});
            y += kRowH;
        }
        artist_col_ = differs;
        content_h_ = y + kBottomPad;
    } else {
        build_groups();
        float y = kTopPad;
        size_t g = 0;
        for (int i = 0; i < n; ++i) {
            if (g < groups_.size() && groups_[g].first == i) {
                groups_[g].row = static_cast<int>(rows_.size());
                rows_.push_back(Row{y, static_cast<int>(g), RowKind::Group, 0});
                y += kGroupH;
                ++g;
            }
            track_row_[i] = static_cast<int>(rows_.size());
            rows_.push_back(Row{y, i, RowKind::Track, static_cast<uint8_t>((i - groups_[g - 1].first) & 1)});
            y += kRowH;
        }
        content_h_ = n > 0 ? y + kBottomPad : 0;
    }

    // Restore selection / focus / scroll.
    sel_.assign(n, 0);
    sel_count_ = 0;
    focus_ = anchor_ = -1;
    int top_vis = -1;
    if (!ids_sel.empty() || focus_id || anchor_id || top_id) {
        std::unordered_set<uint64_t> want(ids_sel.begin(), ids_sel.end());
        for (int i = 0; i < n; ++i) {
            const uint64_t id = ids_[i];
            if (!want.empty() && want.count(id) && !sel_[i]) {
                sel_[i] = 1;
                ++sel_count_;
            }
            if (focus_id && id == focus_id && focus_ < 0) focus_ = i;
            if (anchor_id && id == anchor_id && anchor_ < 0) anchor_ = i;
            if (top_id && id == top_id && top_vis < 0) top_vis = i;
        }
    }
    float pos = keep_position ? offset_ : 0;
    if (keep_position && !hold_offset_ && top_vis >= 0) pos = rows_[track_row_[top_vis]].y + top_delta;
    hold_offset_ = false;
    laid_lang_ = -1;   // header texts / column widths
    refresh_header_text();
    ensure_layout();
    offset_ = std::clamp(pos, 0.0f, max_scroll());
    target_ = keep_position ? std::clamp(target_ + (offset_ - pos), 0.0f, max_scroll()) : offset_;
    if (!keep_position) target_ = offset_;
    if (dragging_ || drag_pending_) {
        dragging_ = drag_pending_ = false;
        autoscroll_ = 0;
    }
    pending_click_ = -1;
    press_ = Hit();
    hover_ = (mouse_in_ && !sb_drag_) ? hit(mouse_x_, mouse_y_) : Hit();
    dirty_ = false;
    invalidate();
}

void TrackListView::build_groups() {
    App& app = App::get();
    const Library& lib = app.library();
    const std::vector<TrackInfo>* s = source();
    const int n = static_cast<int>(src_.size());
    if (!s || n == 0) return;
    if (kind_ == ViewKind::Songs) {
        int prev = -2;
        for (int i = 0; i < n; ++i) {
            const int a = lib.album_of_track(src_[i]);
            if (a != prev || a < 0) {
                Group g;
                g.first = i;
                g.album = a;
                groups_.push_back(std::move(g));
                prev = a;
            }
            ++groups_.back().count;
        }
    } else {
        // Playlist: consecutive tracks with the same Library::album_key. Cheap
        // pre-check avoids folding strings for the common "same album" case.
        std::string prev_key;
        const TrackInfo* prev = nullptr;
        for (int i = 0; i < n; ++i) {
            const TrackInfo& t = (*s)[src_[i]];
            bool same = false;
            if (prev && t.album == prev->album && t.album_artist == prev->album_artist &&
                (!t.album_artist.empty() || parent_dir(t.path) == parent_dir(prev->path))) {
                same = true;
            } else {
                std::string key = Library::album_key(t);
                same = prev && key == prev_key;
                prev_key.swap(key);
                if (!same) {
                    Group g;
                    g.first = i;
                    g.album = lib.find_album(prev_key);
                    groups_.push_back(std::move(g));
                }
            }
            prev = &t;
            ++groups_.back().count;
        }
    }
}

const TrackListView::TextSlot& TrackListView::texts(int vis) {
    TextSlot& s = slots_[vis % kSlots];
    if (s.vis == vis) return s;
    s.vis = vis;
    s.num.clear();
    s.title.clear();
    s.artist.clear();
    s.dur.clear();
    const TrackInfo* t = track(vis);
    if (!t) return s;
    if (kind_ == ViewKind::Playlist) {
        s.num = std::to_wstring(src_[vis] + 1);
    } else if (t->track_no > 0) {
        if (kind_ == ViewKind::Album && multi_disc_) {
            wchar_t b[24];
            swprintf(b, 24, L"%d-%02d", std::max(1, t->disc_no), t->track_no);
            s.num = b;
        } else {
            s.num = std::to_wstring(t->track_no);
        }
    } else if (kind_ == ViewKind::Album) {
        s.num = std::to_wstring(vis + 1);
    }
    s.title = text::widen(t->title.empty() ? file_stem(t->path) : std::string_view(t->title));
    if (!t->artist.empty()) s.artist = text::widen(t->artist);
    else if (!t->album_artist.empty()) s.artist = text::widen(t->album_artist);
    s.dur = t->duration > 0 ? text::widen(text::format_time(t->duration)) : std::wstring(L"--:--");
    return s;
}

void TrackListView::ensure_group_text(Group& g) {
    if (g.text_ready) return;
    g.text_ready = true;
    const Library& lib = App::get().library();
    std::string title, artist;
    int year = 0;
    if (g.album >= 0 && g.album < static_cast<int>(lib.albums().size())) {
        const Album& a = lib.albums()[g.album];
        title = a.title;
        artist = a.artist;
        year = a.year;
    } else if (const TrackInfo* t = track(g.first)) {
        title = t->album;
        if (title.empty()) {
            const std::string_view d = parent_dir(t->path);
            const size_t k = d.find_last_of("\\/");
            title = std::string(k == std::string_view::npos ? d : d.substr(k + 1));
        }
        artist = !t->album_artist.empty() ? t->album_artist : t->artist;
        year = t->year;
    }
    g.title = title.empty() ? std::wstring(T(L"Unknown album", L"未知专辑")) : text::widen(title);
    g.sub.clear();
    join(g.sub, artist.empty() ? std::wstring(T(L"Unknown artist", L"未知艺术家")) : text::widen(artist));
    if (year > 0) join(g.sub, std::to_wstring(year));
    join(g.sub, songs_text(static_cast<size_t>(g.count)));
    g.letter = first_letter(g.title);
    g.hue = static_cast<uint32_t>(fnv64(title) ^ (fnv64(artist) >> 7));
}

void TrackListView::refresh_header_text() {
    App& app = App::get();
    const Library& lib = app.library();
    double total = 0;
    if (const std::vector<TrackInfo>* s = source())
        for (int i : src_) total += std::max(0.0, (*s)[i].duration);
    count_text_ = std::to_wstring(src_.size());
    meta_text_.clear();
    artist_text_.clear();
    album_cover_.clear();
    switch (kind_) {
        case ViewKind::Songs: title_ = T(L"Songs", L"歌曲"); break;
        case ViewKind::Playlist: {
            const int i = playlist_index();
            title_ = is_history() ? std::wstring(T(L"History", L"播放历史"))
                     : i >= 0 ? text::widen(app.playlist(i).name) : std::wstring(T(L"Playlist", L"歌单"));
            join(meta_text_, songs_text(src_.size()));
            join(meta_text_, total_text(total));
            break;
        }
        case ViewKind::Album:
            if (album_ >= 0 && album_ < static_cast<int>(lib.albums().size())) {
                const Album& a = lib.albums()[album_];
                title_ = a.title.empty() ? std::wstring(T(L"Unknown album", L"未知专辑")) : text::widen(a.title);
                artist_text_ =
                    a.artist.empty() ? std::wstring(T(L"Unknown artist", L"未知艺术家")) : text::widen(a.artist);
                if (a.year > 0) join(meta_text_, std::to_wstring(a.year));
                join(meta_text_, songs_text(a.tracks.size()));
                join(meta_text_, total_text(a.duration));
                album_cover_ = a.cover_path;
                album_hue_ = static_cast<uint32_t>(fnv64(a.title) ^ (fnv64(a.artist) >> 7));
                album_letter_ = first_letter(title_);
            } else {
                title_ = T(L"Album", L"专辑");
            }
            break;
        default: break;
    }
}

std::vector<TrackInfo> TrackListView::visible_tracks(int first, int count) const {
    std::vector<TrackInfo> out;
    const std::vector<TrackInfo>* s = source();
    const int n = static_cast<int>(src_.size());
    if (!s) return out;
    const int end = count < 0 ? n : std::min(n, first + count);
    out.reserve(static_cast<size_t>(std::max(0, end - first)));
    for (int i = std::max(0, first); i < end; ++i) out.push_back((*s)[src_[i]]);
    return out;
}

void TrackListView::play_from(int vis) {
    if (vis < 0 || vis >= static_cast<int>(src_.size())) return;
    const std::vector<TrackInfo> tracks = visible_tracks();
    App::get().play_tracks(tracks, vis, queue_source());
}

void TrackListView::play_all(bool shuffle) {
    App& app = App::get();
    if (kind_ == ViewKind::Album) {
        if (album_ < 0) return;
        const std::string key = ref_.album_key;
        app.play_album(key, shuffle);
        return;
    }
    if (src_.empty()) return;
    const std::vector<TrackInfo> tracks = visible_tracks();
    if (shuffle)
        app.set_play_mode(PlayMode::Shuffle);
    else if (app.play_mode() == PlayMode::Shuffle)
        app.set_play_mode(PlayMode::RepeatAll);   // "Play" means in order
    const int start = shuffle ? static_cast<int>(GetTickCount64() % tracks.size()) : 0;
    app.play_tracks(tracks, start, queue_source());
}

void TrackListView::play_group(int g) {
    if (g < 0 || g >= static_cast<int>(groups_.size())) return;
    const std::vector<TrackInfo> tracks = visible_tracks(groups_[g].first, groups_[g].count);
    if (!tracks.empty()) App::get().play_tracks(tracks, 0, queue_source());
}

void TrackListView::open_group(int g) {
    if (g < 0 || g >= static_cast<int>(groups_.size())) return;
    const auto& albums = App::get().library().albums();
    const int a = groups_[g].album;
    if (a < 0 || a >= static_cast<int>(albums.size())) return;
    ViewRef ref;
    ref.kind = ViewKind::Album;
    ref.album_key = albums[a].key;
    App::get().navigate(ref);
}

void TrackListView::remove_selected() {
    const int pi = playlist_index();
    if (pi < 0 || sel_count_ == 0) return;
    std::vector<int> rows;
    for (int v : selected()) rows.push_back(src_[v]);
    // Focus the row after the removed block.
    const std::vector<int> sel = selected();
    int next = sel.back() + 1;
    while (next < static_cast<int>(src_.size()) && sel_[next]) ++next;
    uint64_t next_id = next < static_cast<int>(ids_.size()) ? ids_[next] : 0;
    if (!next_id) {
        int prev = sel.front() - 1;
        if (prev >= 0) next_id = ids_[prev];
    }
    clear_selection();
    App& app = App::get();
    app.playlist(pi).remove(rows);
    hold_offset_ = true;
    app.playlist_changed(pi);
    if (stale()) rebuild(true);
    hold_offset_ = false;
    if (next_id)
        for (int i = 0; i < static_cast<int>(ids_.size()); ++i)
            if (ids_[i] == next_id) {
                select_only(i);
                focus_visible_ = true;
                break;
            }
}

void TrackListView::show_more_menu() {
    SkinWindow* w = window();
    const int pi = playlist_index();
    if (w && is_history()) {   // the only action on the history
        HMENU hm = CreatePopupMenu();
        if (!hm) return;
        AppendMenuW(hm, MF_STRING, 1, T(L"Clear history", L"清空播放历史"));
        const D2D1_RECT_F hb = btn_rect(Part::More);
        POINT hp{w->to_px(hb.right), w->to_px(hb.bottom + 2)};
        ClientToScreen(w->hwnd(), &hp);
        const int cmd = TrackPopupMenu(hm, TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY, hp.x, hp.y, 0,
                                       w->hwnd(), nullptr);
        DestroyMenu(hm);
        if (cmd == 1) App::get().clear_history();
        return;
    }
    if (!w || pi < 0) return;
    HMENU m = CreatePopupMenu();
    if (!m) return;
    AppendMenuW(m, MF_STRING, 1, T(L"Rename", L"重命名"));
    AppendMenuW(m, MF_STRING, 2, T(L"Export .m3u8…", L"导出 .m3u8…"));
    AppendMenuW(m, MF_SEPARATOR, 0, nullptr);
    AppendMenuW(m, MF_STRING, 3, T(L"Delete playlist", L"删除歌单"));
    const D2D1_RECT_F b = btn_rect(Part::More);
    POINT pt{w->to_px(b.right), w->to_px(b.bottom + 2)};
    ClientToScreen(w->hwnd(), &pt);
    const int cmd = static_cast<int>(TrackPopupMenuEx(
        m, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTALIGN | TPM_TOPALIGN | TPM_LEFTBUTTON, pt.x, pt.y, w->hwnd(), nullptr));
    DestroyMenu(m);
    App& app = App::get();
    switch (cmd) {
        case 1: start_rename(); break;
        case 2: app.export_playlist_dialog(w->hwnd(), pi); break;
        case 3: app.delete_playlist(pi); break;
        default: break;
    }
}

void TrackListView::start_rename() {
    SkinWindow* w = window();
    const int pi = playlist_index();
    if (!w || pi < 0 || edit_) return;
    ensure_layout();
    const float x = rect.left + kSide - 4;
    const float right = std::max(x + 120, std::min(x + 360, b_play_.left - 16));
    const float cy = rect.top + (kHeaderH - 2) * 0.5f;
    const int font_px = w->to_px(gfx::pt(13));
    if (edit_font_) DeleteObject(edit_font_);
    edit_font_ = CreateFontW(-font_px, 0, 0, 0, FW_SEMIBOLD, FALSE, FALSE, FALSE, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                             CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH | FF_DONTCARE, gfx::ui_font());
    int hh = font_px + 8;
    if (HDC dc = GetDC(w->hwnd())) {
        HGDIOBJ o = SelectObject(dc, edit_font_);
        TEXTMETRICW tm{};
        if (GetTextMetricsW(dc, &tm)) hh = tm.tmHeight + 4;
        SelectObject(dc, o);
        ReleaseDC(w->hwnd(), dc);
    }
    const int l = w->to_px(x), r = w->to_px(right), c = w->to_px(cy);
    edit_ = CreateWindowExW(0, L"EDIT", text::widen(App::get().playlist(pi).name).c_str(),
                            WS_CHILD | WS_VISIBLE | WS_BORDER | ES_AUTOHSCROLL, l, c - hh / 2, std::max(1, r - l), hh,
                            w->hwnd(), nullptr, GetModuleHandleW(nullptr), nullptr);
    if (!edit_) return;
    SendMessageW(edit_, WM_SETFONT, reinterpret_cast<WPARAM>(edit_font_), FALSE);
    SendMessageW(edit_, EM_SETMARGINS, EC_LEFTMARGIN | EC_RIGHTMARGIN, MAKELPARAM(4, 4));
    SendMessageW(edit_, EM_LIMITTEXT, 200, 0);
    SetWindowSubclass(edit_, &rename_proc, 1, reinterpret_cast<DWORD_PTR>(this));
    SetFocus(edit_);
    SendMessageW(edit_, EM_SETSEL, 0, -1);
    if (w) w->invalidate(skin::rect(rect.left, rect.top, rect.right, rect.top + kHeaderH));
}

void TrackListView::end_rename(bool commit) {
    if (!edit_) return;
    HWND h = edit_;
    edit_ = nullptr;
    std::wstring txt;
    if (commit) {
        txt.resize(static_cast<size_t>(GetWindowTextLengthW(h)) + 1);
        txt.resize(static_cast<size_t>(GetWindowTextW(h, txt.data(), static_cast<int>(txt.size()))));
    }
    const bool had_focus = GetFocus() == h;
    DestroyWindow(h);
    if (edit_font_) {
        DeleteObject(edit_font_);
        edit_font_ = nullptr;
    }
    SkinWindow* w = window();
    if (had_focus && w) SetFocus(w->hwnd());
    if (w) w->invalidate(skin::rect(rect.left, rect.top, rect.right, rect.top + kHeaderH));
    const int pi = playlist_index();
    if (commit && pi >= 0) {
        const std::string name = text::trim(text::narrow(txt));
        if (!name.empty() && name != App::get().playlist(pi).name) App::get().rename_playlist(pi, name);
    }
}

// ---- selection -------------------------------------------------------------------------

std::vector<int> TrackListView::selected() const {
    std::vector<int> v;
    v.reserve(static_cast<size_t>(sel_count_));
    for (int i = 0; i < static_cast<int>(sel_.size()) && static_cast<int>(v.size()) < sel_count_; ++i)
        if (sel_[i]) v.push_back(i);
    return v;
}

void TrackListView::clear_selection() {
    if (sel_count_ > 0) std::fill(sel_.begin(), sel_.end(), 0);
    sel_count_ = 0;
    invalidate_body();
}

void TrackListView::select_only(int vis) {
    if (vis < 0 || vis >= static_cast<int>(sel_.size())) return;
    clear_selection();
    sel_[vis] = 1;
    sel_count_ = 1;
    focus_ = anchor_ = vis;
}

void TrackListView::select_range(int a, int b, bool add) {
    const int n = static_cast<int>(sel_.size());
    if (n == 0) return;
    if (!add) clear_selection();
    a = std::clamp(a, 0, n - 1);
    b = std::clamp(b, 0, n - 1);
    if (a > b) std::swap(a, b);
    for (int i = a; i <= b; ++i)
        if (!sel_[i]) {
            sel_[i] = 1;
            ++sel_count_;
        }
    invalidate_body();
}

void TrackListView::toggle(int vis) {
    if (vis < 0 || vis >= static_cast<int>(sel_.size())) return;
    sel_[vis] = !sel_[vis];
    sel_count_ += sel_[vis] ? 1 : -1;
    focus_ = anchor_ = vis;
    invalidate_track(vis);
}

void TrackListView::move_focus(int vis, bool extend) {
    const int n = static_cast<int>(src_.size());
    if (n == 0) return;
    vis = std::clamp(vis, 0, n - 1);
    if (extend && anchor_ >= 0) {
        select_range(anchor_, vis, false);
        focus_ = vis;
    } else {
        select_only(vis);
    }
    focus_visible_ = true;
    ensure_visible(vis);
}

// ---- View ----------------------------------------------------------------------------

void TrackListView::activate(const ViewRef& ref) {
    activated_at_ = GetTickCount64();
    const bool same = has_ref_ && ref == ref_;
    if (!same) {
        end_rename(true);
        ref_ = ref;
        ref_.kind = kind_;
        has_ref_ = true;
        sel_.clear();
        sel_count_ = 0;
        focus_ = anchor_ = -1;
        focus_visible_ = false;
        offset_ = target_ = 0;
        rows_.clear();
        rebuild(false);
    } else if (dirty_ || stale()) {
        rebuild(true);
    }
    hover_ = press_ = Hit();
    invalidate();
}

void TrackListView::deactivate() {
    end_rename(true);
    hover_ = press_ = Hit();
    sb_drag_ = dragging_ = drag_pending_ = false;
    autoscroll_ = 0;
    pending_click_ = -1;
    mouse_in_ = false;
}

void TrackListView::app_event(AppEvent e) {
    switch (e) {
        case AppEvent::LibraryChanged:
        case AppEvent::PlaylistContent:
        case AppEvent::PlaylistsChanged:
            if (e == AppEvent::PlaylistContent && kind_ != ViewKind::Playlist) break;
            if (e == AppEvent::PlaylistsChanged && kind_ != ViewKind::Playlist) break;
            if (!has_ref_) break;
            if (e == AppEvent::PlaylistsChanged && edit_ && playlist_index() < 0) end_rename(false);
            if (!visible) {
                dirty_ = true;
            } else if (stale()) {
                rebuild(true);
            } else if (e == AppEvent::PlaylistsChanged) {   // renamed
                refresh_header_text();
                laid_lang_ = -1;
                invalidate();
            }
            break;
        case AppEvent::SearchChanged:
            if (!has_ref_) break;
            if (!visible) {
                dirty_ = true;
                break;
            }
            rebuild(false);
            if (focus_ >= 0) {   // keep the focused track in view
                ensure_visible(focus_);
                offset_ = target_;
            }
            break;
        case AppEvent::TrackChanged:
        case AppEvent::PlayStateChanged:
            if (visible) invalidate_body();
            break;
        case AppEvent::CoverReady:
            if (covers_pending_ && visible) invalidate();
            break;
        case AppEvent::SettingsChanged:   // language
            for (TextSlot& s : slots_) s.vis = -1;
            for (Group& g : groups_) g.text_ready = false;
            refresh_header_text();
            laid_lang_ = -1;
            if (visible) invalidate();
            break;
        default: break;
    }
}

bool TrackListView::key(UINT vk, bool down, bool repeat) {
    if (!down) return false;
    const int n = static_cast<int>(src_.size());
    const bool ctrl = GetKeyState(VK_CONTROL) < 0;
    const bool shift = GetKeyState(VK_SHIFT) < 0;
    ensure_layout();
    const int page = std::max(1, static_cast<int>(page_h() / kRowH) - 1);
    const int f = focus_ >= 0 && focus_ < n ? focus_ : -1;
    switch (vk) {
        case 'A':
            if (!ctrl || n == 0) return false;
            select_range(0, n - 1, false);
            return true;
        case VK_RETURN:
            if (n == 0) return false;
            if (!repeat) play_from(f >= 0 ? f : (sel_count_ > 0 ? selected().front() : 0));
            return true;
        case VK_DELETE:
            if (kind_ != ViewKind::Playlist || sel_count_ == 0) return false;
            if (!repeat) remove_selected();
            return true;
        case VK_UP:
        case VK_DOWN:
            if (n == 0) return false;
            if (f < 0) move_focus(vk == VK_UP ? n - 1 : 0, false);
            else move_focus(f + (vk == VK_UP ? -1 : 1), shift);
            return true;
        case VK_PRIOR:
        case VK_NEXT:
            if (n == 0) {
                scroll_to(target_ + (vk == VK_PRIOR ? -1 : 1) * page_h() * 0.9f, true);
                return true;
            }
            move_focus((f < 0 ? 0 : f) + (vk == VK_PRIOR ? -page : page), shift);
            return true;
        case VK_HOME:
        case VK_END:
            if (n == 0) return false;
            move_focus(vk == VK_HOME ? 0 : n - 1, shift);
            if (vk == VK_HOME) scroll_to(0, true);
            return true;
        default: return false;
    }
}

bool TrackListView::context_menu(POINT screen, float x, float y) {
    SkinWindow* w = window();
    if (!w) return false;
    if (x >= 0) {
        ensure_layout();
        const Hit h = hit(x, y);
        if (h.part == Part::Track) {
            if (!sel_[h.index]) select_only(h.index);
            focus_ = h.index;
        } else if (h.part == Part::Group || h.part == Part::GroupPlay) {
            const Group& g = groups_[h.index];
            select_range(g.first, g.first + g.count - 1, false);
            focus_ = anchor_ = g.first;
        } else {
            return true;   // header / empty space: no menu
        }
    } else if (sel_count_ == 0) {
        if (focus_ < 0) return true;
        select_only(focus_);
    }
    const std::vector<int> sel = selected();
    if (sel.empty()) return true;
    const std::vector<TrackInfo>* s = source();
    if (!s) return true;
    std::vector<TrackInfo> tracks;
    std::vector<int> rows;
    tracks.reserve(sel.size());
    for (int v : sel) {
        tracks.push_back((*s)[src_[v]]);
        if (kind_ == ViewKind::Playlist) rows.push_back(src_[v]);
    }
    if (x < 0) {   // keyboard: below the focused row
        const int vis = focus_ >= 0 ? focus_ : sel.front();
        const D2D1_RECT_F r = row_rect(track_row_[vis]);
        POINT pt{w->to_px(x_title_), w->to_px(std::clamp(r.bottom, body().top, body().bottom))};
        ClientToScreen(w->hwnd(), &pt);
        screen = pt;
    }
    App::get().show_track_menu(w->hwnd(), screen, tracks, kind_ == ViewKind::Playlist ? playlist_index() : -1, rows);
    return true;
}

bool TrackListView::drop_files(const std::vector<std::string>& utf8_paths, float x, float y) {
    const int pi = playlist_index();
    if (pi < 0) return false;
    App& app = App::get();
    ensure_layout();
    Playlist& pl = app.playlist(pi);
    const int vis = drop_index(y);
    int pos = vis < static_cast<int>(src_.size()) ? src_[vis] : -1;   // -1 = append
    const std::vector<PlaylistEntry> entries = expand_paths(utf8_paths);
    if (entries.empty()) return true;
    const Library& lib = app.library();
    std::vector<TrackInfo> run_t;
    std::vector<PlaylistEntry> run_e;
    int first = -1, added = 0;
    auto flush = [&] {
        int at = -1, k = 0;
        if (!run_t.empty()) {
            at = pl.add_tracks(run_t, pos);
            k = static_cast<int>(run_t.size());
            run_t.clear();
        } else if (!run_e.empty()) {
            at = pl.add(run_e, pos);
            k = static_cast<int>(run_e.size());
            run_e.clear();
        }
        if (at < 0) return;
        if (first < 0) first = at;
        added += k;
        if (pos >= 0) pos = at + k;
    };
    for (const PlaylistEntry& e : entries) {
        const int k = lib.find_track(e.path, e.cue ? e.start : 0);
        if (k >= 0) {
            if (!run_e.empty()) flush();
            run_t.push_back(lib.tracks()[static_cast<size_t>(k)]);
        } else {
            if (!run_t.empty()) flush();
            run_e.push_back(e);
        }
    }
    flush();
    if (first < 0) return true;
    // Select what was dropped.
    std::vector<uint64_t> new_ids;
    for (int i = first; i < first + added && i < static_cast<int>(pl.size()); ++i) new_ids.push_back(pl.at(i).id);
    hold_offset_ = true;
    app.playlist_changed(pi);
    if (stale()) rebuild(true);
    hold_offset_ = false;
    if (!new_ids.empty()) {
        std::unordered_set<uint64_t> want(new_ids.begin(), new_ids.end());
        clear_selection();
        int lo = -1;
        for (int i = 0; i < static_cast<int>(ids_.size()); ++i)
            if (want.count(ids_[i])) {
                sel_[i] = 1;
                ++sel_count_;
                if (lo < 0) lo = i;
            }
        if (lo >= 0) {
            focus_ = anchor_ = lo;
            ensure_visible(lo);
        }
        invalidate_body();
    }
    return true;
}

// ---- geometry ------------------------------------------------------------------------

float TrackListView::header_h() const { return kind_ == ViewKind::Album ? 0.0f : kHeaderH; }

D2D1_RECT_F TrackListView::body() const {
    return skin::rect(rect.left, rect.top + header_h(), rect.right, rect.bottom);
}

float TrackListView::page_h() const { return std::max(0.0f, rect.bottom - rect.top - header_h()); }

float TrackListView::max_scroll() const { return std::max(0.0f, content_h_ - page_h()); }

float TrackListView::row_h(const Row& r) const { return r.kind == RowKind::Group ? kGroupH : kRowH; }

int TrackListView::row_at(float cy) const {
    if (rows_.empty()) return -1;
    auto it = std::upper_bound(rows_.begin(), rows_.end(), cy, [](float v, const Row& r) { return v < r.y; });
    if (it == rows_.begin()) return -1;
    --it;
    if (cy >= it->y + row_h(*it)) return -1;
    return static_cast<int>(it - rows_.begin());
}

D2D1_RECT_F TrackListView::row_rect(int row) const {
    const Row& r = rows_[row];
    const float y = body().top + r.y - offset_;
    return skin::rect(rect.left, y, rect.right, y + row_h(r));
}

void TrackListView::ensure_layout() {
    const int lang = static_cast<int>(ui_lang());
    if (laid_lang_ == lang && rect.left == laid_rect_.left && rect.top == laid_rect_.top &&
        rect.right == laid_rect_.right && rect.bottom == laid_rect_.bottom)
        return;
    laid_rect_ = rect;
    laid_lang_ = lang;

    const gfx::TextStyle bs(gfx::pt(9));
    const wchar_t* play_label = kind_ == ViewKind::Songs ? T(L"Play all", L"播放全部") : T(L"Play", L"播放");
    const float wplay = std::ceil(10 + 13 + 6 + gfx::measure_text(play_label, bs).width + 12);
    const float wshuf = std::ceil(10 + 13 + 6 + gfx::measure_text(T(L"Shuffle", L"随机播放"), bs).width + 12);
    if (kind_ == ViewKind::Album) {
        // Content coordinates: buttons aligned with the cover's bottom edge.
        const float x0 = kSide + kAlbumCover + 24;
        const float y1 = kAlbumPad + kAlbumCover;
        b_play_ = skin::rect(std::round(rect.left + x0), y1 - kAlbumBtnH, std::round(rect.left + x0) + wplay + 8, y1);
        b_shuffle_ = skin::rect(b_play_.right + 6, y1 - kAlbumBtnH, b_play_.right + 6 + wshuf + 4, y1);
        b_more_ = {};
        const float maxw = std::max(60.0f, rect.right - kSide - (rect.left + x0));
        const gfx::TextStyle ts = gfx::TextStyle(gfx::pt(20), DWRITE_FONT_WEIGHT_SEMI_BOLD).wrapping();
        const float one = gfx::measure_text(L"Ag", ts, maxw).height;
        album_title_h_ = std::min(gfx::measure_text(title_.empty() ? L" " : title_, ts, maxw).height, one * 2 + 1);
    } else {
        const float y = std::round(rect.top + (kHeaderH - 2 - kBtnH) * 0.5f);
        float x = std::round(rect.right - kSide);
        if (kind_ == ViewKind::Playlist) {
            b_more_ = skin::rect(x - 28, y, x, y + kBtnH);
            x = b_more_.left - 4;
        } else {
            b_more_ = {};
        }
        b_shuffle_ = skin::rect(x - wshuf, y, x, y + kBtnH);
        b_play_ = skin::rect(b_shuffle_.left - 4 - wplay, y, b_shuffle_.left - 4, y + kBtnH);
        const float avail = b_play_.left - 16 - (rect.left + kSide);
        const gfx::TextStyle ts(gfx::pt(13), DWRITE_FONT_WEIGHT_SEMI_BOLD);
        title_w_ = std::max(0.0f, std::min(gfx::measure_text(title_, ts).width + 2, avail * 0.7f));
    }

    // Track row columns.
    x_num_ = std::round(rect.left + kSide);
    x_title_ = x_num_ + kGroupCover + 12;
    x_right_ = std::round(rect.right - kRowR - 10);
    x_dur_ = x_right_ - 52;
    const float avail = x_dur_ - 16 - x_title_;
    x_artist_ = x_dur_ - 16 - std::clamp(avail * 0.36f, 110.0f, 260.0f);

    offset_ = std::clamp(offset_, 0.0f, max_scroll());
    target_ = std::clamp(target_, 0.0f, max_scroll());

    if (edit_ && window()) {   // keep the rename box on the title
        SkinWindow* w = window();
        RECT er{};
        GetWindowRect(edit_, &er);
        const int hh = er.bottom - er.top;
        const float x = rect.left + kSide - 4;
        const float right = std::max(x + 120, std::min(x + 360, b_play_.left - 16));
        const int l = w->to_px(x), r = w->to_px(right), c = w->to_px(rect.top + (kHeaderH - 2) * 0.5f);
        SetWindowPos(edit_, nullptr, l, c - hh / 2, std::max(1, r - l), hh, SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

bool TrackListView::scroll_thumb(D2D1_RECT_F& track, D2D1_RECT_F& thumb) const {
    const float ms = max_scroll();
    if (ms <= 0) return false;
    const D2D1_RECT_F b = body();
    track = skin::rect(rect.right - 10, b.top + 2, rect.right - 3, b.bottom - 2);
    const float th_total = skin::height(track);
    const float th = std::min(th_total, std::max(24.0f, th_total * page_h() / content_h_));
    const float t = track.top + (th_total - th) * std::clamp(offset_ / ms, 0.0f, 1.0f);
    thumb = skin::rect(track.left, t, track.right, t + th);
    return true;
}

D2D1_RECT_F TrackListView::btn_rect(Part p) const {
    D2D1_RECT_F r{};
    switch (p) {
        case Part::Play: r = b_play_; break;
        case Part::Shuffle: r = b_shuffle_; break;
        case Part::More: r = b_more_; break;
        default: return r;
    }
    if (kind_ == ViewKind::Album) {
        const float dy = body().top - offset_;
        r.top += dy;
        r.bottom += dy;
    }
    return r;
}

D2D1_RECT_F TrackListView::group_play_rect(int g) const {
    const D2D1_RECT_F r = row_rect(groups_[g].row);
    const float l = x_num_ + std::round((kGroupCover - kGroupPlayW) * 0.5f);
    const float t = r.top + kGroupCoverTop + std::round((kGroupCover - kGroupPlayH) * 0.5f);
    return skin::rect(l, t, l + kGroupPlayW, t + kGroupPlayH);
}

TrackListView::Hit TrackListView::hit(float x, float y) const {
    Hit h;
    if (!skin::contains(rect, x, y)) return h;
    const D2D1_RECT_F b = body();
    const bool has_tracks = !src_.empty();
    if (y < b.top) {
        if (has_tracks && skin::contains(b_play_, x, y)) h.part = Part::Play;
        else if (has_tracks && skin::contains(b_shuffle_, x, y)) h.part = Part::Shuffle;
        else if (kind_ == ViewKind::Playlist && list_slot() != -1 && skin::contains(b_more_, x, y))
            h.part = Part::More;
        return h;
    }
    D2D1_RECT_F track, thumb;
    if (scroll_thumb(track, thumb) && x >= track.left - 3) {
        h.part = (y >= thumb.top && y < thumb.bottom) ? Part::ScrollThumb : Part::ScrollTrack;
        return h;
    }
    const float cy = y - b.top + offset_;
    if (kind_ == ViewKind::Album && cy < kAlbumH) {
        if (album_ >= 0) {
            if (skin::contains(btn_rect(Part::Play), x, y)) h.part = Part::Play;
            else if (skin::contains(btn_rect(Part::Shuffle), x, y)) h.part = Part::Shuffle;
        }
        return h;
    }
    const int r = row_at(cy);
    if (r < 0 || x < rect.left + kRowL || x >= rect.right - kRowR) return h;
    const Row& R = rows_[r];
    h.index = R.index;
    if (R.kind == RowKind::Track) {
        h.part = Part::Track;
    } else {
        h.part = Part::Group;
        if (skin::contains(skin::inflate(group_play_rect(R.index), 1, 1), x, y)) h.part = Part::GroupPlay;
    }
    return h;
}

void TrackListView::invalidate_body() {
    SkinWindow* w = window();
    if (!w || !visible) return;
    w->invalidate(body());
}

void TrackListView::invalidate_track(int vis) {
    SkinWindow* w = window();
    if (!w || !visible || vis < 0 || vis >= static_cast<int>(track_row_.size())) return;
    D2D1_RECT_F r = row_rect(track_row_[vis]);
    const D2D1_RECT_F b = body();
    r.top = std::max(r.top, b.top);
    r.bottom = std::min(r.bottom, b.bottom);
    if (r.bottom > r.top) w->invalidate(r);
}

void TrackListView::invalidate_hit(const Hit& h) {
    SkinWindow* w = window();
    if (!w || !visible) return;
    switch (h.part) {
        case Part::Track: invalidate_track(h.index); break;
        case Part::Group:
        case Part::GroupPlay:
            if (h.index >= 0 && h.index < static_cast<int>(groups_.size())) {
                D2D1_RECT_F r = row_rect(groups_[h.index].row);
                const D2D1_RECT_F b = body();
                r.top = std::max(r.top, b.top);
                r.bottom = std::min(r.bottom, b.bottom);
                if (r.bottom > r.top) w->invalidate(r);
            }
            break;
        case Part::Play:
        case Part::Shuffle:
        case Part::More: w->invalidate(skin::inflate(btn_rect(h.part), 2, 2)); break;
        case Part::ScrollThumb:
        case Part::ScrollTrack: {
            D2D1_RECT_F track, thumb;
            if (scroll_thumb(track, thumb)) w->invalidate(skin::inflate(track, 2, 2));
            break;
        }
        case Part::None: break;
    }
}

void TrackListView::set_hover(const Hit& h) {
    if (h == hover_) return;
    invalidate_hit(hover_);
    hover_ = h;
    invalidate_hit(hover_);
}

void TrackListView::scroll_to(float target, bool animate) {
    target_ = std::clamp(target, 0.0f, max_scroll());
    if (!animate) offset_ = target_;
    invalidate_body();
    if (kind_ == ViewKind::Album) invalidate();
    request_tick();
}

void TrackListView::ensure_visible(int vis) {
    if (vis < 0 || vis >= static_cast<int>(track_row_.size())) return;
    const int r = track_row_[vis];
    float top = rows_[r].y;
    const float bottom = top + kRowH;
    if (r > 0 && rows_[r - 1].kind == RowKind::Group) top = rows_[r - 1].y;   // show its album header
    if (kind_ == ViewKind::Album && vis == 0) top = 0;
    const float h = page_h();
    if (top < target_) scroll_to(top - (r > 0 ? 4 : 0), true);
    else if (bottom > target_ + h) scroll_to(bottom - h + 4, true);
}

int TrackListView::drop_index(float y) const {
    const int n = static_cast<int>(src_.size());
    if (n == 0 || rows_.empty()) return 0;
    const float cy = y - body().top + offset_;
    if (cy < rows_.front().y) return 0;
    const int r = row_at(cy);
    if (r < 0) return n;
    const Row& R = rows_[r];
    if (R.kind == RowKind::Group) return groups_[R.index].first;
    return cy < R.y + kRowH * 0.5f ? R.index : R.index + 1;
}

void TrackListView::update_drag(float y) {
    const D2D1_RECT_F b = body();
    const int at = drop_index(std::clamp(y, b.top + 1, b.bottom - 1));
    if (at != drop_at_) {
        drop_at_ = at;
        invalidate_body();
    }
    float speed = 0;
    if (y < b.top + kDragEdge) speed = -std::min(1600.0f, (b.top + kDragEdge - y) * 22.0f);
    else if (y > b.bottom - kDragEdge) speed = std::min(1600.0f, (y - (b.bottom - kDragEdge)) * 22.0f);
    if ((speed != 0) != (autoscroll_ != 0)) {
        autoscroll_ = speed;
        request_tick();
    }
    autoscroll_ = speed;
}

// ---- mouse ---------------------------------------------------------------------------

void TrackListView::on_mouse_move(float x, float y) {
    mouse_in_ = true;
    mouse_x_ = x;
    mouse_y_ = y;
    if (sb_drag_) {
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            const float range = skin::height(track) - skin::height(thumb);
            if (range > 0) scroll_to((y - grab_ - track.top) / range * max_scroll(), false);
        }
        return;
    }
    if (drag_pending_ && !dragging_ && std::fabs(y - down_y_) > 5) {
        dragging_ = true;
        pending_click_ = -1;
        set_hover(Hit());
    }
    if (dragging_) {
        update_drag(y);
        return;
    }
    if (press_.part == Part::None) set_hover(hit(x, y));
}

void TrackListView::on_mouse_down(float x, float y) {
    ensure_layout();
    SkinWindow* w = window();
    if (w && GetFocus() != w->hwnd() && !edit_) SetFocus(w->hwnd());   // keys go to the list
    const Hit h = hit(x, y);
    press_ = h;
    down_y_ = y;
    pending_click_ = -1;
    drag_pending_ = dragging_ = false;
    switch (h.part) {
        case Part::ScrollThumb: {
            D2D1_RECT_F track, thumb;
            if (scroll_thumb(track, thumb)) {
                sb_drag_ = true;
                grab_ = y - thumb.top;
                target_ = offset_;
            }
            invalidate_hit(h);
            break;
        }
        case Part::ScrollTrack: {
            D2D1_RECT_F track, thumb;
            if (scroll_thumb(track, thumb)) scroll_to(target_ + (y < thumb.top ? -1 : 1) * page_h() * 0.9f, true);
            break;
        }
        case Part::Track: {
            const bool ctrl = GetKeyState(VK_CONTROL) < 0, shift = GetKeyState(VK_SHIFT) < 0;
            focus_visible_ = false;
            const int v = h.index;
            if (shift && anchor_ >= 0) {
                select_range(anchor_, v, ctrl);
                focus_ = v;
            } else if (ctrl) {
                toggle(v);
            } else if (sel_[v] && sel_count_ > 1) {
                pending_click_ = v;   // maybe the start of a drag of the whole selection
                focus_ = anchor_ = v;
            } else {
                select_only(v);
            }
            drag_pending_ = kind_ == ViewKind::Playlist && search_.empty() && !shift && !ctrl && sel_[v] &&
                            playlist_index() >= 0;
            break;
        }
        default: invalidate_hit(h); break;
    }
}

void TrackListView::on_mouse_up(float x, float y, bool inside) {
    const Hit pressed = press_;
    press_ = Hit();
    if (sb_drag_) {
        sb_drag_ = false;
        invalidate_hit(Hit{Part::ScrollThumb, -1});
        set_hover(hit(x, y));
        return;
    }
    if (dragging_) {
        dragging_ = drag_pending_ = false;
        autoscroll_ = 0;
        const int pi = playlist_index();
        const int to = drop_at_;
        drop_at_ = -1;
        invalidate_body();
        if (pi >= 0 && to >= 0 && sel_count_ > 0 && search_.empty()) {
            std::vector<int> rows;
            for (int v : selected()) rows.push_back(src_[v]);
            App& app = App::get();
            app.playlist(pi).move(rows, to < static_cast<int>(src_.size()) ? src_[to] : static_cast<int>(src_.size()));
            hold_offset_ = true;
            app.playlist_changed(pi);
            if (stale()) rebuild(true);
            hold_offset_ = false;
        }
        set_hover(hit(x, y));
        return;
    }
    drag_pending_ = false;
    if (pending_click_ >= 0) {
        const int v = pending_click_;
        pending_click_ = -1;
        select_only(v);
    }
    invalidate_hit(pressed);
    const Hit h = hit(x, y);
    set_hover(h);
    if (!inside || h != pressed) return;
    switch (h.part) {
        case Part::Group: open_group(h.index); break;
        case Part::GroupPlay: play_group(h.index); break;
        case Part::Play: play_all(false); break;
        case Part::Shuffle: play_all(true); break;
        case Part::More: show_more_menu(); break;
        default: break;
    }
}

void TrackListView::on_double_click(float x, float y) {
    // A click that navigated here (album header row) must not play the
    // track that now sits under the cursor.
    if (GetTickCount64() - activated_at_ < GetDoubleClickTime()) return;
    ensure_layout();
    const Hit h = hit(x, y);
    if (h.part == Part::Track) {
        press_ = Hit();
        pending_click_ = -1;
        drag_pending_ = dragging_ = false;
        select_only(h.index);
        play_from(h.index);
        return;
    }
    if (h.part == Part::Group) {   // first click already navigated
        press_ = Hit();
        return;
    }
    on_mouse_down(x, y);
}

bool TrackListView::on_wheel(float notches) {
    if (max_scroll() <= 0) return false;
    UINT lines = 3;
    SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &lines, 0);
    const float step = lines == WHEEL_PAGESCROLL ? page_h() * 0.9f : kWheelStep * std::max(1u, lines) / 3.0f;
    scroll_to(target_ - notches * step, true);
    return true;
}

void TrackListView::on_mouse_leave() {
    mouse_in_ = false;
    if (!sb_drag_ && !dragging_) set_hover(Hit());
}

void TrackListView::on_capture_lost() {
    if (sb_drag_) {
        sb_drag_ = false;
        invalidate_hit(Hit{Part::ScrollThumb, -1});
    }
    if (dragging_) {
        dragging_ = false;
        autoscroll_ = 0;
        drop_at_ = -1;
        invalidate_body();
    }
    drag_pending_ = false;
    pending_click_ = -1;
    if (press_.part != Part::None) {
        invalidate_hit(press_);
        press_ = Hit();
    }
}

bool TrackListView::wants_tick() const {
    return std::fabs(target_ - offset_) > 0.25f || (dragging_ && autoscroll_ != 0 && max_scroll() > 0);
}

void TrackListView::tick(float dt) {
    if (dragging_ && autoscroll_ != 0) {
        offset_ = target_ = std::clamp(offset_ + autoscroll_ * dt, 0.0f, max_scroll());
        drop_at_ = -1;   // force a repaint of the insertion line
        update_drag(mouse_y_);
        invalidate_body();
        return;
    }
    const float k = 1.0f - std::exp(-dt * 15.0f);
    offset_ += (target_ - offset_) * k;
    if (std::fabs(target_ - offset_) <= 0.25f) offset_ = target_;
    invalidate_body();
    if (kind_ == ViewKind::Album && offset_ < kAlbumH + 40) invalidate();
    if (mouse_in_ && !sb_drag_ && press_.part == Part::None) set_hover(hit(mouse_x_, mouse_y_));
}

// ---- painting ------------------------------------------------------------------------

skin::BtnState TrackListView::part_state(Part p, int index) const {
    const bool hot = hover_.part == p && hover_.index == index;
    const bool down = press_.part == p && press_.index == index;
    if (down && hot) return BtnState::Pressed;
    if (hot || (down && p == Part::ScrollThumb)) return BtnState::Hover;
    return BtnState::Normal;
}

void TrackListView::paint(ID2D1RenderTarget* rt, const SkinState& s) {
    skin::Canvas& c = s.canvas;
    if (has_ref_ && (dirty_ || stale())) rebuild(true);
    ensure_layout();
    if (brush_rt_.Get() != rt) {
        cover_brush_.Reset();
        brush_rt_ = rt;
    }
    const D2D1_RECT_F clip = window() ? window()->paint_clip() : rect;
    const D2D1_RECT_F b = body();
    if (clip.top <= b.top && clip.bottom >= b.bottom) covers_pending_ = false;
    rt->FillRectangle(rect, c.solid(skin::palette().content_bg));

    if (skin::intersects(b, clip)) {
        rt->PushAxisAlignedClip(b, D2D1_ANTIALIAS_MODE_ALIASED);
        if (kind_ == ViewKind::Album && offset_ < kAlbumH) paint_album_header(rt, c, b.top - offset_);
        if (!rows_.empty()) {
            const float y0 = std::max(b.top, clip.top) - b.top + offset_;
            const float y1 = std::min(b.bottom, clip.bottom) - b.top + offset_;
            auto it = std::upper_bound(rows_.begin(), rows_.end(), y0, [](float v, const Row& r) { return v < r.y; });
            int r = static_cast<int>(it - rows_.begin()) - 1;
            if (r < 0) r = 0;
            const int nrows = static_cast<int>(rows_.size());
            for (; r < nrows && rows_[r].y < y1; ++r) {
                const D2D1_RECT_F rr_ = row_rect(r);
                if (rows_[r].kind == RowKind::Group) paint_group(rt, c, rows_[r].index, rr_);
                else paint_track(rt, c, rows_[r].index, rr_);
            }
            // Insertion line while reordering.
            if (dragging_ && drop_at_ >= 0) {
                const int n = static_cast<int>(src_.size());
                float ly;
                if (drop_at_ < n) {
                    const int tr = track_row_[drop_at_];
                    ly = (tr > 0 && rows_[tr - 1].kind == RowKind::Group) ? rows_[tr - 1].y + 4 : rows_[tr].y;
                } else {
                    ly = rows_.back().y + row_h(rows_.back());
                }
                ly = std::round(ly + b.top - offset_);
                const skin::Palette& p = skin::palette();
                const float l = rect.left + kRowL, rr2 = rect.right - kRowR;
                // 2-px accent bar with square end caps (a classic insertion mark).
                rt->FillRectangle(skin::rect(l, ly - 1, rr2, ly + 1), c.solid(p.accent));
                rt->FillRectangle(skin::rect(l, ly - 4, l + 3, ly + 4), c.solid(p.accent));
                rt->FillRectangle(skin::rect(rr2 - 3, ly - 4, rr2, ly + 4), c.solid(p.accent));
            }
        }
        if (src_.empty()) paint_empty(rt, c);
        rt->PopAxisAlignedClip();
        D2D1_RECT_F track, thumb;
        if (scroll_thumb(track, thumb)) {
            BtnState st = BtnState::Normal;
            if (sb_drag_) st = BtnState::Pressed;
            else if (hover_.part == Part::ScrollThumb || hover_.part == Part::ScrollTrack) st = BtnState::Hover;
            skin::draw_scrollbar(c, track, thumb, st);
        }
    }
    if (header_h() > 0 && clip.top < b.top) paint_fixed_header(rt, c);
}

void TrackListView::paint_button(ID2D1RenderTarget* rt, skin::Canvas& c, Part part, Icon icon, const wchar_t* label,
                                 bool primary) {
    const D2D1_RECT_F r = btn_rect(part);
    const BtnState st = part_state(part);
    const D2D1_COLOR_F fg = skin::draw_text_button(c, r, st, primary);
    D2D1_RECT_F in = r;
    if (st == BtnState::Pressed) in.left += 1, in.right += 1, in.top += 1, in.bottom += 1;
    if (part == Part::More) {   // three square dots
        const float cx = std::round((in.left + in.right) * 0.5f), cy = std::round((in.top + in.bottom) * 0.5f);
        for (int i = -1; i <= 1; ++i)
            rt->FillRectangle(skin::rect(cx + i * 5.0f - 1, cy - 1, cx + i * 5.0f + 1, cy + 1), c.solid(fg));
        return;
    }
    const float isz = 13;
    float x = in.left + 10;
    skin::draw_icon(c, icon, skin::rect(x, in.top, x + isz, in.bottom), fg, isz);
    x += isz + 6;
    gfx::draw_text(rt, label, skin::rect(x, in.top, in.right - 4, in.bottom),
                   gfx::TextStyle(gfx::pt(9), primary ? DWRITE_FONT_WEIGHT_SEMI_BOLD : DWRITE_FONT_WEIGHT_NORMAL),
                   c.solid(fg));
}

void TrackListView::paint_fixed_header(ID2D1RenderTarget* rt, skin::Canvas& c) {
    // Matte toolbar: flat fill, 1-px top highlight, divider underneath.
    const D2D1_RECT_F h = skin::rect(rect.left, rect.top, rect.right, rect.top + kHeaderH);
    rt->FillRectangle(h, c.solid(skin::rgb(kHeaderBg)));
    rt->FillRectangle(skin::rect(h.left, h.top, h.right, h.top + 1), c.solid(skin::white(0.03f)));
    skin::draw_separator(c, D2D1_POINT_2F{h.left, h.bottom - 2}, D2D1_POINT_2F{h.right, h.bottom - 2});

    const skin::Palette& p = skin::palette();
    const bool searching = !search_.empty();
    const float x = rect.left + kSide;
    const D2D1_RECT_F title_box = skin::rect(x, h.top, x + title_w_, h.bottom - 2);
    if (!edit_)
        gfx::draw_text(rt, title_, title_box, gfx::TextStyle(gfx::pt(13), DWRITE_FONT_WEIGHT_SEMI_BOLD), c.solid(p.text));
    const float limit = (src_.empty() && kind_ != ViewKind::Playlist ? rect.right - kSide : b_play_.left - 10);
    if (kind_ == ViewKind::Songs) {   // count in a small sunken box, like the albums page
        const gfx::TextStyle cs = gfx::TextStyle(gfx::pt(8), DWRITE_FONT_WEIGHT_SEMI_BOLD).center();
        const float cw = std::ceil(std::max(22.0f, gfx::measure_text(count_text_, cs).width + 12));
        const float cy = std::round((h.top + h.bottom - 2) * 0.5f);
        const float bx = std::round(title_box.right + 8);
        const D2D1_RECT_F box = skin::rect(bx, cy - 8, bx + cw, cy + 8);
        if (box.right < limit) {
            skin::draw_sunken(c, box, skin::rgb(0x121417));
            gfx::draw_text(rt, count_text_, box, cs, c.solid(searching ? p.accent : p.text2));
        }
    } else if (!edit_ && !meta_text_.empty()) {
        const float mx = title_box.right + 12;
        if (mx + 40 < limit)
            gfx::draw_text(rt, meta_text_, skin::rect(mx, h.top + 1, limit, h.bottom - 2), gfx::TextStyle(gfx::pt(9)),
                           c.solid(searching ? p.accent : p.text2));
    }
    if (!src_.empty()) {
        paint_button(rt, c, Part::Play, Icon::Play,
                     kind_ == ViewKind::Songs ? T(L"Play all", L"播放全部") : T(L"Play", L"播放"), false);
        paint_button(rt, c, Part::Shuffle, Icon::Shuffle, T(L"Shuffle", L"随机播放"), false);
    }
    if (kind_ == ViewKind::Playlist && list_slot() != -1) paint_button(rt, c, Part::More, Icon::None, nullptr, false);
}

void TrackListView::paint_cover(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r0, const std::string& path,
                                float /*radius*/, uint32_t hue, const std::wstring& letter, bool /*gloss*/) {
    // Square art, 1-px dark frame just outside it; no rounding, gloss or shadow.
    App& app = App::get();
    const D2D1_RECT_F r = skin::snap_rect(c, r0);
    const float size = skin::width(r);
    const float px = size * (window() ? window()->scale() : 1.0f);
    ID2D1Bitmap* bmp = path.empty() ? nullptr : app.covers().get(rt, path, px);
    if (bmp) {
        if (!cover_brush_)
            rt->CreateBitmapBrush(bmp,
                                  D2D1::BitmapBrushProperties(D2D1_EXTEND_MODE_CLAMP, D2D1_EXTEND_MODE_CLAMP,
                                                              D2D1_BITMAP_INTERPOLATION_MODE_LINEAR),
                                  &cover_brush_);
        else
            cover_brush_->SetBitmap(bmp);
    }
    if (bmp && cover_brush_) {
        const D2D1_SIZE_F bs = bmp->GetSize();
        const float k = std::max(size / std::max(1.0f, bs.width), size / std::max(1.0f, bs.height));
        cover_brush_->SetTransform(D2D1::Matrix3x2F::Scale(k, k) *
                                   D2D1::Matrix3x2F::Translation(r.left + (size - bs.width * k) * 0.5f,
                                                                 r.top + (size - bs.height * k) * 0.5f));
        rt->FillRectangle(r, cover_brush_.Get());
    } else {
        if (!path.empty()) {
            const CoverCache::State cs = app.covers().state(path, px);
            if (cs == CoverCache::State::Pending || cs == CoverCache::State::Unknown) covers_pending_ = true;
        }
        const uint32_t* g = kPlaceholder[hue % kPlaceholderCount];
        rt->FillRectangle(r, c.vgrad(r.top, r.bottom, skin::mix(skin::rgb(g[0]), skin::rgb(g[1]), 0.35f),
                                     skin::mix(skin::rgb(g[0]), skin::rgb(g[1]), 0.60f)));
        gfx::draw_text(rt, letter, skin::rect(r.left, r.top - size * 0.03f, r.right, r.bottom - size * 0.03f),
                       gfx::TextStyle(size * 0.40f, DWRITE_FONT_WEIGHT_SEMI_BOLD).center().no_ellipsis(),
                       c.solid(skin::white(0.32f)));
    }
    skin::draw_frame(c, skin::inflate(r, 1, 1), skin::black(0.45f));
}

void TrackListView::paint_album_header(ID2D1RenderTarget* rt, skin::Canvas& c, float top) {
    const skin::Palette& p = skin::palette();
    App& app = App::get();
    top = std::round(top);
    const D2D1_RECT_F area = skin::rect(rect.left, top, rect.right, top + kAlbumH);
    // Flat panel, faintly tinted from the cover's average colour (when known).
    D2D1_COLOR_F bg = skin::rgb(kHeaderBg);
    if (!album_cover_.empty()) {
        const int64_t avg = app.covers().average_color(album_cover_);
        if (avg >= 0) bg = skin::mix(bg, skin::rgb(static_cast<uint32_t>(avg)), 0.08f);
    }
    rt->FillRectangle(area, c.solid(bg));
    skin::draw_separator(c, D2D1_POINT_2F{area.left, area.bottom - 2}, D2D1_POINT_2F{area.right, area.bottom - 2});
    if (album_ < 0) return;

    const D2D1_RECT_F cv = skin::rect_xywh(std::round(rect.left + kSide), top + kAlbumPad, kAlbumCover, kAlbumCover);
    paint_cover(rt, c, cv, album_cover_, 0, album_hue_, album_letter_, false);

    const float x = cv.right + 24, xr = rect.right - kSide;
    float y = cv.top + 6;
    gfx::draw_text(rt, T(L"ALBUM", L"专辑"), skin::rect(x, y, xr, y + 16),
                   gfx::TextStyle(gfx::pt(7.5f), DWRITE_FONT_WEIGHT_SEMI_BOLD), c.solid(p.text2));
    y += 20;
    gfx::draw_text(rt, title_, skin::rect(x, y, xr, y + album_title_h_),
                   gfx::TextStyle(gfx::pt(20), DWRITE_FONT_WEIGHT_SEMI_BOLD).wrapping().top(), c.solid(p.text));
    y += album_title_h_ + 4;
    gfx::draw_text(rt, artist_text_, skin::rect(x, y, xr, y + 22), gfx::TextStyle(gfx::pt(11)),
                   c.solid(skin::mix(p.text, p.text2, 0.25f)));
    y += 23;
    gfx::draw_text(rt, meta_text_, skin::rect(x, y, xr, y + 18), gfx::TextStyle(gfx::pt(9)), c.solid(p.text2));
    paint_button(rt, c, Part::Play, Icon::Play, T(L"Play", L"播放"), true);
    paint_button(rt, c, Part::Shuffle, Icon::Shuffle, T(L"Shuffle", L"随机播放"), false);
}

void TrackListView::paint_group(ID2D1RenderTarget* rt, skin::Canvas& c, int gi, const D2D1_RECT_F& r) {
    Group& g = groups_[gi];
    ensure_group_text(g);
    const skin::Palette& p = skin::palette();
    const bool hot = (hover_.part == Part::Group || hover_.part == Part::GroupPlay) && hover_.index == gi;
    if (gi > 0)   // divider between albums
        skin::draw_separator(c, D2D1_POINT_2F{rect.left + kRowL, r.top + 1}, D2D1_POINT_2F{rect.right - kRowR, r.top + 1});
    if (hot) rt->FillRectangle(skin::rect(rect.left + kRowL, r.top + 3, rect.right - kRowR, r.bottom - 1), c.solid(p.hover));
    const D2D1_RECT_F cv = skin::rect_xywh(x_num_, r.top + kGroupCoverTop, kGroupCover, kGroupCover);
    std::string none;
    const auto& albums = App::get().library().albums();
    const std::string* path = &none;
    if (g.album >= 0 && g.album < static_cast<int>(albums.size())) path = &albums[g.album].cover_path;
    else if (const TrackInfo* t = track(g.first)) path = &t->path;
    paint_cover(rt, c, cv, *path, 0, g.hue, g.letter, false);
    if (hot) {
        const D2D1_RECT_F pr = group_play_rect(gi);
        const BtnState ps = part_state(Part::GroupPlay, gi);
        const D2D1_COLOR_F fg = skin::draw_button(c, pr, ps, false, true);
        const float off = ps == BtnState::Pressed ? 1.0f : 0.0f;
        skin::draw_icon(c, Icon::Play, skin::rect(pr.left + 1 + off, pr.top + off, pr.right + 1 + off, pr.bottom + off), fg, 10);
    }
    const float x = x_title_, xr = rect.right - kSide - 8;
    const bool link = g.album >= 0 && kind_ != ViewKind::Album;
    gfx::draw_text(rt, g.title, skin::rect(x, r.top + 13, xr, r.top + 33),
                   gfx::TextStyle(gfx::pt(10), DWRITE_FONT_WEIGHT_SEMI_BOLD),
                   c.solid(hot && link ? skin::white(1) : p.text));
    gfx::draw_text(rt, g.sub, skin::rect(x, r.top + 33, xr, r.top + 51), gfx::TextStyle(gfx::pt(8.5f)), c.solid(p.text2));
}

void TrackListView::paint_track(ID2D1RenderTarget* rt, skin::Canvas& c, int vis, const D2D1_RECT_F& r) {
    const TrackInfo* t = track(vis);
    if (!t) return;
    const TextSlot& tx = texts(vis);
    const skin::Palette& p = skin::palette();
    App& app = App::get();
    const bool sel = vis < static_cast<int>(sel_.size()) && sel_[vis];
    const bool hot = hover_.part == Part::Track && hover_.index == vis && !dragging_;
    const D2D1_RECT_F row = skin::rect(rect.left + kRowL, r.top, rect.right - kRowR, r.bottom);
    skin::draw_row(c, row, sel, hot, focus_visible_ && vis == focus_, rows_[track_row_[vis]].alt != 0);

    const bool playing = app.is_now_playing(*t);
    const bool bad = !t->playable();
    D2D1_COLOR_F c_title = playing ? p.accent : p.text;
    D2D1_COLOR_F c_sub = p.text2;
    if (bad) {
        c_title = skin::alpha(p.error, 0.85f);
        c_sub = skin::alpha(p.error, 0.55f);
    }
    if (sel) {
        if (!playing && !bad) c_title = skin::white(1);
        if (!bad) c_sub = skin::mix(p.text2, skin::white(1), 0.45f);
    }
    if (dragging_ && sel) {
        c_title = skin::alpha(c_title, 0.55f);
        c_sub = skin::alpha(c_sub, 0.55f);
    }

    const D2D1_RECT_F numbox = skin::rect(x_num_, r.top, x_num_ + kGroupCover, r.bottom);
    if (playing) {
        const bool paused = app.state() != PlayState::Playing;
        skin::draw_icon(c, paused ? Icon::Pause : Icon::Play, numbox, p.accent, 11);
    } else if (!tx.num.empty()) {
        gfx::draw_text(rt, tx.num, numbox, gfx::TextStyle(gfx::pt(9)).center(), c.solid(bad ? c_sub : skin::alpha(c_sub, 0.85f)));
    }
    const bool show_artist = kind_ != ViewKind::Album || artist_col_;
    const float title_r = show_artist ? x_artist_ - 16 : x_dur_ - 16;
    gfx::draw_text(rt, tx.title, skin::rect(x_title_, r.top, title_r, r.bottom),
                   gfx::TextStyle(gfx::pt(10), playing ? DWRITE_FONT_WEIGHT_SEMI_BOLD : DWRITE_FONT_WEIGHT_NORMAL),
                   c.solid(c_title));
    if (show_artist && !tx.artist.empty()) {
        bool draw = true;
        if (kind_ == ViewKind::Album && album_ >= 0) {   // only artists differing from the album artist
            const auto& albums = app.library().albums();
            draw = album_ < static_cast<int>(albums.size()) && t->artist != albums[album_].artist;
        }
        if (draw)
            gfx::draw_text(rt, tx.artist, skin::rect(x_artist_, r.top, x_dur_ - 16, r.bottom),
                           gfx::TextStyle(gfx::pt(9.5f)), c.solid(playing && !sel ? skin::alpha(p.accent, 0.8f) : c_sub));
    }
    gfx::draw_text(rt, tx.dur, skin::rect(x_dur_, r.top, x_right_, r.bottom), gfx::TextStyle(gfx::pt(9)).right(),
                   c.solid(playing && !sel ? skin::alpha(p.accent, 0.8f) : c_sub));
}

void TrackListView::paint_empty(ID2D1RenderTarget* rt, skin::Canvas& c) {
    const skin::Palette& p = skin::palette();
    App& app = App::get();
    const Library& lib = app.library();
    D2D1_RECT_F b = body();
    if (kind_ == ViewKind::Album && album_ >= 0) b.top = b.top - offset_ + kAlbumH;
    const float cx = (b.left + b.right) * 0.5f;
    const float cy = kind_ == ViewKind::Album && album_ >= 0 ? b.top + 60 : (b.top + b.bottom) * 0.5f;
    const wchar_t* line1 = nullptr;
    const wchar_t* line2 = nullptr;
    if (!search_.empty() && (kind_ != ViewKind::Album || album_ >= 0)) {
        line1 = T(L"No songs found", L"没有找到歌曲");
        line2 = T(L"Try a different search.", L"换个关键词试试。");
    } else if (kind_ == ViewKind::Album) {
        line1 = T(L"Album not found", L"找不到这张专辑");
        line2 = T(L"It may have been removed from your library.", L"它可能已从音乐库中移除。");
    } else if (kind_ == ViewKind::Playlist) {
        if (playlist_index() < 0) {
            line1 = T(L"Playlist not found", L"找不到这个歌单");
            line2 = L"";
        } else {
            line1 = T(L"This playlist is empty", L"这个歌单还是空的");
            line2 = T(L"Drop music files here, or use “Add to playlist” on any song.",
                      L"把音乐文件拖到这里，或在任意歌曲上使用“添加到歌单”。");
        }
    } else if (lib.scanning()) {
        line1 = T(L"Scanning your music…", L"正在扫描音乐…");
        line2 = T(L"Songs appear here as they are found.", L"找到的歌曲会显示在这里。");
    } else {
        line1 = T(L"No songs yet", L"还没有歌曲");
        line2 = T(L"Add a music folder from the settings menu.", L"请在设置菜单中添加音乐文件夹。");
    }
    if (!(kind_ == ViewKind::Album && album_ >= 0)) {   // emblem: square sleeve with a flat disc
        const float es = 52;
        const float sl = std::round(cx - es * 0.5f - 12), st = std::round(cy - 58 - es * 0.5f);
        const D2D1_RECT_F sleeve = skin::rect(sl, st, sl + es, st + es);
        const D2D1_POINT_2F e{sleeve.right + 2, (sleeve.top + sleeve.bottom) * 0.5f};
        const float er = es * 0.5f - 4;
        rt->FillEllipse(D2D1::Ellipse(e, er, er), c.solid(skin::rgb(0x0F1113)));
        rt->DrawEllipse(D2D1::Ellipse(e, er * 0.72f, er * 0.72f), c.solid(skin::white(0.07f)), 1.0f);
        rt->DrawEllipse(D2D1::Ellipse(e, er - 0.5f, er - 0.5f), c.solid(skin::white(0.06f)), 1.0f);
        rt->FillEllipse(D2D1::Ellipse(e, 5, 5), c.solid(p.accent_deep));
        rt->FillRectangle(sleeve, c.solid(skin::rgb(0x262B31)));
        skin::draw_bevel(c, sleeve, true);
        skin::draw_frame(c, skin::inflate(sleeve, 1, 1), p.divider);
    }
    gfx::draw_text(rt, line1, skin::rect(b.left + 16, cy - 22, b.right - 16, cy + 2),
                   gfx::TextStyle(gfx::pt(12), DWRITE_FONT_WEIGHT_SEMI_BOLD).center(), c.solid(p.text));
    if (line2 && *line2)
        gfx::draw_text(rt, line2, skin::rect(b.left + 16, cy + 2, b.right - 16, cy + 22), gfx::TextStyle(gfx::pt(9)).center(),
                       c.solid(p.text2));
}

}  // namespace wp
