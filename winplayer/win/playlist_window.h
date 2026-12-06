#pragma once
// PlaylistWindow: the resizable, magnetic playlist window (default 380×340
// DIPs, min 300×200), owned by the main window.
//
//   header   "Playlist / 播放列表" + close (App::show_playlist(false))
//   tabs     one tab per App playlist, "+" (new list), overflow arrows + wheel,
//            double-click / context menu → inline rename, delete, export
//   toolbar  Add ▾  Remove ▾  Sort ▾  List ▾  Locate  [native EDIT search box]
//   list     virtual list (22 DIP rows; only visible rows painted): index,
//            display name, duration; playing row in accent; missing /
//            unplayable rows red; multi-select, drag reorder, context menu
//   footer   "123 tracks · 7:45:12" (+ "· 12 found" while filtered)
//
// Everything goes through App (app.h); the window keeps only view state
// (scroll position, selection by track id, filter). Explorer drops on the
// window are appended to the shown list (App::add_paths).
//
// Keyboard (list focused): Up/Down/PgUp/PgDn/Home/End (Shift extends, Ctrl
// moves the caret only), Ctrl+Space toggle, Ctrl+A, Enter = play, Delete =
// remove, Ctrl+C = copy paths, Ctrl+F = search, F2 = rename list, Esc =
// clear filter, typing a character starts a search. In the search box: Esc
// clears (Esc again returns to the list), Enter plays the first match,
// Down/PgDn moves to the list.
//
// Settings keys (App::get().settings()):
//   playlist.window   DockManager geometry "x,y,w,h,docked" (x/y screen px,
//                     w/h DIPs). Read by create(), written by save_state().
//
// UI thread only.

#include "skin_window.h"

#include <cstdint>
#include <string>
#include <unordered_map>
#include <unordered_set>
#include <vector>

namespace wp {

class Playlist;
enum class AppEvent;

class PlaylistWindow : public SkinWindow {
public:
    PlaylistWindow();
    ~PlaylistWindow() override;

    // Creates the (hidden) window owned by `owner` (the main window), restores
    // "playlist.window" or places itself directly below the owner, registers
    // with App::get().dock() and subscribes to App events. Show it with show().
    bool create(HWND owner);

    // Scroll so that real row `row` of the shown list is visible (centred when
    // it was off-screen). Clears the search filter first if the row is hidden
    // by it. select = make it the only selected row + caret.
    void scroll_to(int row, bool select);
    // Focus the search box (shows the window if hidden) and select its text.
    void focus_search();
    // Writes "playlist.window" (call before saving Settings at exit; also done
    // automatically on WM_DESTROY).
    void save_state();

protected:
    void paint(ID2D1RenderTarget* rt) override;
    void layout(float w, float h) override;
    LRESULT handle(UINT msg, WPARAM wp, LPARAM lp, bool& handled) override;
    bool on_key(UINT vk, bool down, bool repeat) override;
    void on_focus_changed(bool focused) override;
    bool on_context_menu(POINT screen, float x, float y, Widget* w) override;

private:
    class TabStrip;
    class ListView;
    class ListScroll;
    class SearchFrame;
    friend class TabStrip;
    friend class ListView;
    friend class ListScroll;
    friend class SearchFrame;

    struct RowText {
        std::wstring name;
        wchar_t dur[14];
        uint8_t dur_len;
        bool known;   // duration known
    };

    // ---- model access ----
    Playlist* list() const;              // shown list or null
    int list_index() const;
    int count() const;                   // rows in the view
    int real_row(int v) const;           // view row → playlist row
    int view_row(int real) const;        // playlist row → view row (-1 if filtered out)
    int view_row_of_id(uint64_t id) const;
    uint64_t id_at(int v) const;
    const RowText& row_text(int v);
    uint64_t playing_id() const;         // now playing id if it is in the shown list

    // ---- state updates ----
    void on_app_event(AppEvent e);
    void sync(bool force);               // shown list / content changed
    void rebuild_tabs();
    void refilter();
    void apply_search_now();
    void update_footer();
    void update_scroll();
    void set_top(int top);
    void ensure_visible(int v);
    void schedule_tags();
    void request_visible_tags();
    void invalidate_list();
    void invalidate_view_row(int v);
    void invalidate_id(uint64_t id);

    // ---- geometry ----
    D2D1_RECT_F list_rect() const;       // panel
    D2D1_RECT_F rows_rect() const;       // area rows are painted in
    D2D1_RECT_F row_rect(int v) const;
    int row_at(float y) const;           // view row or -1
    int page_rows() const;               // fully visible rows (>= 1)
    int visible_rows() const;            // partially visible rows

    // ---- painting ----
    void paint_list(ID2D1RenderTarget* rt);
    void paint_header(ID2D1RenderTarget* rt);
    void paint_search(ID2D1RenderTarget* rt);

    // ---- selection ----
    bool selected(int v) const;
    void select_only(int v);
    void select_range(int a, int b, bool add);
    void select_all();
    void clear_selection();
    void move_caret(int v, bool shift, bool ctrl);
    std::vector<int> selected_rows() const;   // real rows (in the view), ascending
    int caret_row() const;                     // view row or -1

    // ---- list mouse ----
    void list_down(float x, float y, bool dbl);
    void list_move(float x, float y, bool pressed);
    void list_up(float x, float y);
    void list_leave();
    void list_cancel();
    bool list_wheel(float notches);
    int insertion_at(float y) const;
    void set_insertion(int ins);
    void drag_autoscroll();

    // ---- actions ----
    void play_view_row(int v);
    void remove_selected();
    void copy_paths();
    void show_properties();
    void open_folder();
    void new_list();
    void delete_list(int i);
    void begin_rename(int i);
    void end_rename(bool commit);
    void command(UINT id, int tab = -1);   // menu command ids (see .cpp)
    void menu_add(Widget* anchor);
    void menu_remove(Widget* anchor);
    void menu_sort(Widget* anchor);
    void menu_list(Widget* anchor);
    void list_context_menu(POINT screen);
    void tab_context_menu(POINT screen, int tab);
    int track_menu(HMENU m, POINT screen, bool below_anchor = false, const RECT* exclude = nullptr);
    POINT below(const Widget* w, RECT* exclude) const;
    void focus_list();

    // ---- native edit controls ----
    void create_edits();
    void update_edit_font();
    void place_edits();
    void set_search_text(const std::wstring& t, bool apply_now);
    std::wstring search_text() const;
    static LRESULT CALLBACK edit_proc(HWND h, UINT msg, WPARAM wp, LPARAM lp, UINT_PTR id, DWORD_PTR ref);

    // Widgets (owned by SkinWindow).
    Button* close_ = nullptr;
    TabStrip* tabs_ = nullptr;
    Button* add_b_ = nullptr;
    Button* rem_b_ = nullptr;
    Button* sort_b_ = nullptr;
    Button* list_b_ = nullptr;
    Button* locate_b_ = nullptr;
    SearchFrame* search_ = nullptr;
    Button* clear_b_ = nullptr;
    ListView* view_w_ = nullptr;
    ListScroll* sb_ = nullptr;
    Label* footer_ = nullptr;

    // Native children.
    HWND edit_ = nullptr;          // search box
    HWND rename_ = nullptr;        // inline tab rename (while renaming)
    int rename_tab_ = -1;
    HFONT font_ = nullptr;
    UINT font_dpi_ = 0;
    int font_h_ = 0;               // font line height (px)
    HBRUSH edit_brush_ = nullptr;
    bool search_focused_ = false;
    bool compact_ = false;         // toolbar without text labels

    int token_ = 0;                // App subscription

    // View state.
    const Playlist* shown_ = nullptr;   // list the view state belongs to
    uint64_t seen_version_ = ~0ull;
    std::string query_;                 // applied filter (UTF-8)
    bool filtered_ = false;
    std::vector<int> view_;             // real rows when filtered (ascending)
    int top_ = 0;                       // first visible view row
    float wheel_acc_ = 0;
    std::unordered_map<const Playlist*, int> saved_top_;

    std::unordered_set<uint64_t> sel_;
    uint64_t caret_id_ = 0, anchor_id_ = 0;
    int hover_ = -1;                    // view row under the mouse

    // Mouse press / drag.
    int press_row_ = -1;
    float press_y_ = 0;
    bool press_pending_single_ = false;
    bool press_active_ = false;
    bool dragging_ = false;
    int insertion_ = -1;                // view row boundary while dragging
    bool autoscroll_on_ = false;

    // Playing row tracking (to repaint only the changed rows).
    uint64_t painted_playing_ = 0;
    int painted_state_ = -1;

    // Caches.
    std::unordered_map<uint64_t, RowText> text_cache_;
    const Playlist* cache_list_ = nullptr;
    uint64_t cache_version_ = ~0ull;
    float index_w_ = 24;                // index column width (DIPs)
    int index_digits_ = 0;
    double total_secs_ = 0;
    uint64_t total_version_ = ~0ull;
    const Playlist* total_list_ = nullptr;
    std::wstring footer_text_;
};

}  // namespace wp
