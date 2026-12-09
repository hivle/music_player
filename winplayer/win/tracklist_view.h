#pragma once
// TrackListView: the three track-list pages (one instance per kind).
//
//   ViewKind::Songs     fixed header "Songs [N]"           [▶ Play all] [⤮ Shuffle]
//                       every library track (album order), grouped under album
//                       header rows (square cover 48, title, "artist · year · N songs").
//   ViewKind::Album     big scrolling album header (square cover 160 with a 1-px
//                       frame, title, artist, "year · N songs · time",
//                       [▶ Play] [⤮ Shuffle]) + the album's tracks, no groups.
//   ViewKind::Playlist  fixed header "name   N songs · time"  [▶ Play] [⤮ Shuffle] [⋯]
//                       (⋯ = Rename (inline EDIT) / Export .m3u8… / Delete),
//                       consecutive tracks of one album grouped like Songs.
//
// Look ("dark 2010, matte"): flat toolbar header with a divider, square
// covers with a 1-px dark frame (no rounding, gloss or shadow), flat 28-DIP
// rows (alternate shading, flat selection fill), rectangular buttons.
//
// Rows are virtualised (precomputed y offsets, binary search, O(visible)
// painting, per-row text cached in a small ring). App::search() filters every
// kind (Library::search_tracks / Playlist::filter). Rebuilt on activate,
// LibraryChanged, PlaylistContent, PlaylistsChanged and SearchChanged; the
// scroll position and the selection survive rebuilds (by track identity).
//
// Mouse: click / Ctrl+click / Shift+click select; double-click plays the
// visible list from that row (App::play_tracks with this view's QueueSource);
// album header row click → App::navigate(Album), its hover play button plays
// that group; right click → App::show_track_menu (playlist index + rows for
// playlists). Playlist only: drag selected rows to reorder (no search active;
// insertion line + autoscroll), Delete removes rows, Explorer drops insert
// at the drop position. Keys: arrows, PgUp/PgDn, Home/End (Shift extends),
// Ctrl+A, Enter, Delete. Smooth wheel scrolling, draggable scrollbar.
//
// Created with make_tracklist_view(kind) (declared in view.h). The host
// forwards every AppEvent via app_event(), keys via key(), right clicks via
// context_menu() and WM_DROPFILES via drop_files(). The rename EDIT is a
// child of the host window; the host's WM_CTLCOLOREDIT colours it.

#include <wrl/client.h>

#include <cstdint>
#include <string>
#include <vector>

#include "view.h"

namespace wp {

class TrackListView : public View {
public:
    explicit TrackListView(ViewKind kind);
    ~TrackListView() override;

    ViewKind kind() const override { return kind_; }
    void activate(const ViewRef& ref) override;
    void deactivate() override;
    void app_event(AppEvent e) override;
    bool key(UINT vk, bool down, bool repeat) override;
    bool context_menu(POINT screen, float x, float y) override;
    bool drop_files(const std::vector<std::string>& utf8_paths, float x, float y) override;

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

    // Rename EDIT (playlist header) finished; called from its subclass proc.
    void end_rename(bool commit);

private:
    enum class Part : uint8_t { None, Track, Group, GroupPlay, Play, Shuffle, More, ScrollThumb, ScrollTrack };
    struct Hit {
        Part part = Part::None;
        int index = -1;   // visible track (Track) or group (Group / GroupPlay)
        bool operator==(const Hit& o) const { return part == o.part && index == o.index; }
        bool operator!=(const Hit& o) const { return !(*this == o); }
    };
    enum class RowKind : uint8_t { Track, Group };
    struct Row {
        float y;        // content offset of the row's top
        int index;      // visible track index or group index
        RowKind kind;
        uint8_t alt;    // alternate shading (odd row within its album)
    };
    struct Group {
        int first = 0, count = 0;   // visible track range
        int album = -1;             // library album index, -1 if not in the library
        int row = 0;                // index into rows_
        bool text_ready = false;
        std::wstring title, sub, letter;
        uint32_t hue = 0;
    };
    struct TextSlot {               // formatted strings of one visible track
        int vis = -1;
        std::wstring num, title, artist, dur;
    };

    // model
    const std::vector<TrackInfo>* source() const;
    const TrackInfo* track(int vis) const;
    uint64_t identity(const TrackInfo& t) const;
    bool stale() const;
    void rebuild(bool keep_position);
    void build_groups();
    const TextSlot& texts(int vis);
    void ensure_group_text(Group& g);
    void refresh_header_text();
    QueueSource queue_source() const;
    std::vector<TrackInfo> visible_tracks(int first = 0, int count = -1) const;
    void play_from(int vis);
    void play_all(bool shuffle);
    void play_group(int g);
    void open_group(int g);
    void remove_selected();
    void show_more_menu();
    bool is_history() const;
    int list_slot() const;   // playlist index, kHistoryPlaylist, or -1
    void start_rename();
    int playlist_index() const;   // -1 unless a valid Playlist view

    // selection
    void select_only(int vis);
    void select_range(int a, int b, bool add);
    void toggle(int vis);
    void clear_selection();
    void move_focus(int vis, bool extend);
    std::vector<int> selected() const;   // visible indices, ascending

    // geometry
    void ensure_layout();
    D2D1_RECT_F body() const;
    float header_h() const;
    float page_h() const;
    float max_scroll() const;
    int row_at(float content_y) const;   // row containing y, or -1
    D2D1_RECT_F row_rect(int row) const; // client coords (scrolled)
    float row_h(const Row& r) const;
    bool scroll_thumb(D2D1_RECT_F& track, D2D1_RECT_F& thumb) const;
    D2D1_RECT_F btn_rect(Part p) const;  // client coords (album buttons scroll)
    D2D1_RECT_F group_play_rect(int g) const;
    Hit hit(float x, float y) const;
    void set_hover(const Hit& h);
    void invalidate_hit(const Hit& h);
    void invalidate_track(int vis);
    void invalidate_body();
    void scroll_to(float target, bool animate);
    void ensure_visible(int vis);
    int drop_index(float y) const;       // insertion point (visible index 0..n)
    void update_drag(float y);

    // painting
    void paint_fixed_header(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_album_header(ID2D1RenderTarget* rt, skin::Canvas& c, float top);
    void paint_group(ID2D1RenderTarget* rt, skin::Canvas& c, int g, const D2D1_RECT_F& r);
    void paint_track(ID2D1RenderTarget* rt, skin::Canvas& c, int vis, const D2D1_RECT_F& r);
    void paint_cover(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r, const std::string& path,
                     float radius, uint32_t hue, const std::wstring& letter, bool gloss);
    void paint_button(ID2D1RenderTarget* rt, skin::Canvas& c, Part part, skin::Icon icon, const wchar_t* label,
                      bool primary);
    void paint_empty(ID2D1RenderTarget* rt, skin::Canvas& c);
    skin::BtnState part_state(Part p, int index = -1) const;

    const ViewKind kind_;
    ViewRef ref_;
    bool has_ref_ = false;

    // data
    std::vector<int> src_;           // visible track → index into source()
    std::vector<Group> groups_;
    std::vector<Row> rows_;
    std::vector<int> track_row_;     // visible track → row index
    std::vector<uint64_t> ids_;      // visible track → identity (captured at build)
    std::vector<uint8_t> sel_;       // per visible track
    int sel_count_ = 0;
    int focus_ = -1, anchor_ = -1;
    bool focus_visible_ = false;
    int album_ = -1;                 // Album kind: library album index
    bool multi_disc_ = false;
    bool artist_col_ = true;         // Album kind: some track artist differs
    float content_h_ = 0;
    uint64_t lib_version_ = ~0ull, pl_version_ = ~0ull;
    int pl_index_ = -1;
    std::string search_;
    bool dirty_ = true;
    bool hold_offset_ = false;       // next rebuild keeps offset_ as is (own edits)
    static constexpr int kSlots = 256;
    TextSlot slots_[kSlots];

    // header strings
    std::wstring title_, count_text_, meta_text_, artist_text_;
    std::string album_cover_;
    uint32_t album_hue_ = 0;
    std::wstring album_letter_;
    float album_title_h_ = 28;
    float title_w_ = 0;              // fixed header title box width

    // layout
    D2D1_RECT_F laid_rect_{0, 0, 0, 0};
    int laid_lang_ = -1;
    D2D1_RECT_F b_play_{}, b_shuffle_{}, b_more_{};   // fixed: client; Album: content coords
    float x_num_ = 0, x_title_ = 0, x_artist_ = 0, x_dur_ = 0, x_right_ = 0;

    // scrolling
    float offset_ = 0, target_ = 0;
    bool sb_drag_ = false;
    float grab_ = 0;

    // interaction
    Hit hover_, press_;
    bool mouse_in_ = false;
    float mouse_x_ = 0, mouse_y_ = 0, down_y_ = 0;
    int pending_click_ = -1;         // plain click on a selected row: select-only on mouse up
    bool drag_pending_ = false, dragging_ = false;
    int drop_at_ = -1;
    float autoscroll_ = 0;           // DIPs/s while dragging near an edge
    ULONGLONG activated_at_ = 0;
    bool covers_pending_ = false;

    // rename
    HWND edit_ = nullptr;
    HFONT edit_font_ = nullptr;

    // device resources
    Microsoft::WRL::ComPtr<ID2D1RenderTarget> brush_rt_;
    Microsoft::WRL::ComPtr<ID2D1BitmapBrush> cover_brush_;
};

}  // namespace wp
