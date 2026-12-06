#pragma once
// AlbumsView (ViewKind::Albums): the album-cover grid of the library.
//
//   header (44 DIPs, matte toolbar): "Albums [128]"  [▶ Play all] [⤮ Shuffle]  [⇅ Artist ▾]
//   body: grid of 128-DIP square covers (1-px dark frame, no rounding or
//         shadow) + one-line title + artist; columns fill the width, left-
//         aligned with the header; virtualised (only visible tiles are drawn
//         and request covers), smooth wheel scrolling, own draggable scrollbar.
//
// Mouse: click a tile → App::navigate({Album, key}); hover frames the cover
// in the accent colour and shows a small rectangular play button in its
// bottom-right corner → App::play_album(key, false); right click → App::
// show_track_menu with the album's tracks. Keyboard: arrows move a focus ring,
// Enter opens, PgUp/PgDn/Home/End. Search (App::search()) filters with
// Library::search_albums, keeping the chosen sort order. The sort order is
// persisted in the setting "albums.sort" (artist / title / year / added).
//
// Created with make_albums_view() (declared in view.h); the host must forward
// AppEvent::LibraryChanged, SearchChanged, CoverReady and SettingsChanged via
// app_event(), keys via key() and right clicks via context_menu().

#include <wrl/client.h>

#include <string>
#include <vector>

#include "view.h"

namespace wp {

class AlbumsView : public View {
public:
    AlbumsView();
    ~AlbumsView() override;

    ViewKind kind() const override { return ViewKind::Albums; }
    void activate(const ViewRef& ref) override;
    void deactivate() override;
    void app_event(AppEvent e) override;
    bool key(UINT vk, bool down, bool repeat) override;
    bool context_menu(POINT screen, float x, float y) override;

    void paint(ID2D1RenderTarget* rt, const SkinState& s) override;
    void on_mouse_down(float x, float y) override;
    void on_mouse_up(float x, float y, bool inside) override;
    void on_mouse_move(float x, float y) override;
    bool on_wheel(float notches) override;
    void on_mouse_leave() override;
    void on_capture_lost() override;
    bool wants_tick() const override;
    void tick(float dt) override;

private:
    enum class Part : uint8_t { None, Tile, TilePlay, PlayAll, Shuffle, Sort, AddFolder, ScrollThumb, ScrollTrack };
    struct Hit {
        Part part = Part::None;
        int index = -1;   // item index for Tile / TilePlay
        bool operator==(const Hit& o) const { return part == o.part && index == o.index; }
        bool operator!=(const Hit& o) const { return !(*this == o); }
    };
    struct Strings {   // cached UTF-16 per album (no per-frame conversions)
        std::wstring title, artist, letter;
        uint32_t hue = 0;
    };

    // model
    void rebuild(bool keep_position);
    void ensure_strings();
    const std::string* album_key(int item) const;
    void collect_tracks(int item, std::vector<TrackInfo>& out) const;
    void play_all(bool shuffle);
    void show_sort_menu();

    // geometry
    void ensure_layout();
    D2D1_RECT_F body() const;
    D2D1_RECT_F tile_rect(int item) const;    // cover + text, scrolled
    D2D1_RECT_F cover_rect(int item) const;   // includes hover lift
    D2D1_RECT_F play_rect(const D2D1_RECT_F& cover) const;
    float content_height() const;
    float max_scroll() const;
    bool scroll_thumb(D2D1_RECT_F& track, D2D1_RECT_F& thumb) const;
    Hit hit(float x, float y) const;
    void set_hover(const Hit& h);
    void invalidate_hit(const Hit& h);
    void scroll_to(float target, bool animate);
    void ensure_visible(int item);
    void move_focus(int item);

    // painting
    void paint_header(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_tile(ID2D1RenderTarget* rt, skin::Canvas& c, int item);
    void paint_placeholder(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r, const Strings& st);
    void paint_empty(ID2D1RenderTarget* rt, skin::Canvas& c);
    void paint_header_button(ID2D1RenderTarget* rt, skin::Canvas& c, const D2D1_RECT_F& r, Part part,
                             skin::Icon icon, const wchar_t* label, bool flat);
    skin::BtnState part_state(Part p, int index = -1) const;

    // data
    std::vector<int> items_;             // album indices in display order
    std::vector<Strings> strings_;       // per album index
    uint64_t strings_version_ = ~0ull;
    uint64_t items_version_ = ~0ull;
    AlbumSort sort_ = AlbumSort::Artist;
    std::string search_;                 // search the items were built for
    bool searching_ = false;
    std::wstring count_text_;

    // layout (recomputed when rect / language / item count change)
    D2D1_RECT_F laid_rect_{0, 0, 0, 0};
    int laid_lang_ = -1;
    int cols_ = 1;
    float x0_ = 0, gap_ = 20;
    D2D1_RECT_F btn_play_{}, btn_shuffle_{}, btn_sort_{}, btn_add_{};
    float title_w_ = 0;

    // scrolling
    float offset_ = 0, target_ = 0;
    bool dragging_ = false;
    float grab_ = 0;

    // interaction
    Hit hover_, press_;
    int focus_ = -1;
    bool focus_visible_ = false;
    bool mouse_in_ = false;
    float mouse_x_ = 0, mouse_y_ = 0;
    bool covers_pending_ = false;   // a visible tile waits for its cover

    // device resources
    Microsoft::WRL::ComPtr<ID2D1RenderTarget> brush_rt_;
    Microsoft::WRL::ComPtr<ID2D1BitmapBrush> cover_brush_;
    Microsoft::WRL::ComPtr<ID2D1PathGeometry> note_;   // music note, 16-unit box
};

}  // namespace wp
