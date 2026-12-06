// Tests for core/playlist.{h,cpp}: ids and index, add/remove/move/sort,
// dedupe, tag updates, filtering and navigation in every play mode.
#include "playlist.h"

#include "text.h"

#include <algorithm>
#include <chrono>
#include <cstdio>
#include <set>
#include <string>
#include <vector>

#include "test.h"

using namespace wp;
using State = TrackInfo::State;

namespace {

PlaylistEntry E(std::string path, std::string title = {}, std::string artist = {}, std::string album = {},
                int track_no = 0, double duration = -1) {
    PlaylistEntry e;
    e.path = std::move(path);
    e.title = std::move(title);
    e.artist = std::move(artist);
    e.album = std::move(album);
    e.track_no = track_no;
    e.duration = duration;
    return e;
}

PlaylistEntry CueE(std::string path, double start, double end, int track_no, std::string title = {}) {
    PlaylistEntry e = E(std::move(path), std::move(title));
    e.cue = true;
    e.start = start;
    e.end = end;
    e.track_no = track_no;
    e.duration = end > 0 ? end - start : -1;
    return e;
}

// Playlist with one row per letter; the title is the letter.
void fill_letters(Playlist& pl, const std::string& letters) {
    std::vector<PlaylistEntry> v;
    for (const char c : letters) v.push_back(E(std::string("/m/") + c + ".mp3", std::string(1, c)));
    pl.add(v);
}

std::string titles(const Playlist& pl) {
    std::string s;
    for (const auto& t : pl.items()) s += t.title;
    return s;
}

// Every row's id maps back to its row.
bool index_consistent(const Playlist& pl) {
    for (size_t i = 0; i < pl.size(); ++i) {
        if (pl.index_of(pl.at(i).id) != int(i)) return false;
        if (pl.find(pl.at(i).id) != &pl.at(i)) return false;
    }
    return true;
}

std::vector<uint64_t> playable_ids(const Playlist& pl) {
    std::vector<uint64_t> v;
    for (const auto& t : pl.items())
        if (t.playable()) v.push_back(t.id);
    std::sort(v.begin(), v.end());
    return v;
}

// advance() `count` times in `mode`, checking peek_next() == advance() first.
std::vector<uint64_t> run(Playlist& pl, PlayMode mode, size_t count, bool user = false) {
    std::vector<uint64_t> out;
    for (size_t i = 0; i < count; ++i) {
        const uint64_t peek = pl.peek_next(mode);
        const uint64_t got = pl.advance(mode, user);
        CHECK_EQ(peek, got);
        CHECK_EQ(pl.current_id(), got != 0 ? got : pl.current_id());
        out.push_back(got);
    }
    return out;
}

double ms_since(std::chrono::steady_clock::time_point t0) {
    return std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
}

}  // namespace

TEST(play_mode_names) {
    CHECK_EQ(std::string(play_mode_name(PlayMode::Sequential)), std::string("Sequential"));
    CHECK_EQ(std::string(play_mode_name(PlayMode::RepeatAll)), std::string("RepeatAll"));
    CHECK_EQ(std::string(play_mode_name(PlayMode::RepeatOne)), std::string("RepeatOne"));
    CHECK_EQ(std::string(play_mode_name(PlayMode::Shuffle)), std::string("Shuffle"));
}

TEST(add_assigns_ids_and_hints) {
    Playlist pl("Default");
    CHECK_EQ(pl.name, std::string("Default"));
    CHECK_EQ(pl.size(), size_t(0));
    CHECK(!pl.modified());
    CHECK_EQ(pl.index_of(1), -1);
    CHECK_EQ(pl.index_of(0), -1);
    CHECK(pl.find(12345) == nullptr);

    PlaylistEntry cue = CueE("/m/img.flac", 60, 180, 2, "Cue Two");
    cue.duration = -1;  // hint missing: derived from the range
    CHECK_EQ(pl.add({E("/m/a.mp3", "A", "Art", "Alb", 3, 61.5), E("/m/b.mp3"), cue}), 0);
    CHECK_EQ(pl.size(), size_t(3));
    CHECK(pl.modified());
    const uint64_t v1 = pl.version();
    CHECK(v1 > 0);
    const TrackInfo& a = pl.at(0);
    CHECK(a.id != 0);
    CHECK_EQ(a.path, std::string("/m/a.mp3"));
    CHECK_EQ(a.title, std::string("A"));
    CHECK_EQ(a.artist, std::string("Art"));
    CHECK_EQ(a.album, std::string("Alb"));
    CHECK_EQ(a.track_no, 3);
    CHECK_NEAR(a.duration, 61.5, 1e-9);
    CHECK(a.state == State::Unloaded);
    CHECK_NEAR(pl.at(1).duration, 0, 1e-9);  // -1 hint → 0 (unknown)
    CHECK(pl.at(2).cue);
    CHECK_NEAR(pl.at(2).start, 60, 1e-9);
    CHECK_NEAR(pl.at(2).end, 180, 1e-9);
    CHECK_NEAR(pl.at(2).duration, 120, 1e-9);
    CHECK_EQ(pl.at(2).track_no, 2);
    CHECK(pl.at(0).id < pl.at(1).id && pl.at(1).id < pl.at(2).id);
    CHECK(index_consistent(pl));

    // Insert in the middle, past the end, and nothing.
    CHECK_EQ(pl.add({E("/m/x.mp3", "X"), E("/m/y.mp3", "Y")}, 1), 1);
    CHECK_EQ(pl.at(1).title, std::string("X"));
    CHECK_EQ(pl.at(2).title, std::string("Y"));
    CHECK_EQ(pl.at(3).path, std::string("/m/b.mp3"));
    CHECK(pl.version() > v1);
    CHECK(index_consistent(pl));
    CHECK_EQ(pl.add({E("/m/z.mp3", "Z")}, 1000), 5);
    CHECK_EQ(pl.add({E("/m/w.mp3", "W")}, 0), 0);
    const uint64_t v2 = pl.version();
    CHECK_EQ(pl.add({}), -1);
    CHECK_EQ(pl.version(), v2);
    CHECK(index_consistent(pl));

    // Ids are unique across playlists (one process-wide counter).
    Playlist other;
    other.add({E("/m/a.mp3")});
    std::set<uint64_t> ids;
    for (const auto& t : pl.items()) ids.insert(t.id);
    CHECK(!ids.count(other.at(0).id));
    CHECK(other.at(0).id > *ids.rbegin());
    CHECK_EQ(other.index_of(pl.at(0).id), -1);

    pl.clear_modified();
    CHECK(!pl.modified());
}

TEST(index_survives_incremental_growth) {
    Playlist pl;
    for (int i = 0; i < 1500; ++i) pl.add({E("/m/" + std::to_string(i) + ".mp3")});
    CHECK_EQ(pl.size(), size_t(1500));
    CHECK(index_consistent(pl));
    pl.add({E("/m/front.mp3")}, 0);
    CHECK(index_consistent(pl));
    CHECK_EQ(pl.index_of(pl.at(0).id), 0);
}

TEST(remove_rows) {
    Playlist pl;
    fill_letters(pl, "ABCDEF");
    const uint64_t a = pl.at(0).id, d = pl.at(3).id;
    const uint64_t v = pl.version();
    pl.remove({3, 0, 3, 99, -1});
    CHECK_EQ(titles(pl), std::string("BCEF"));
    CHECK_EQ(pl.index_of(a), -1);
    CHECK_EQ(pl.index_of(d), -1);
    CHECK(pl.find(a) == nullptr);
    CHECK(index_consistent(pl));
    CHECK(pl.version() > v);
    const uint64_t v2 = pl.version();
    pl.remove({});
    pl.remove({7, -3});
    CHECK_EQ(pl.version(), v2);
    pl.remove({0, 1, 2, 3});
    CHECK_EQ(pl.size(), size_t(0));
    CHECK(index_consistent(pl));
}

TEST(move_rows_drag_and_drop) {
    Playlist pl;
    auto reset = [&] {
        pl.clear();
        fill_letters(pl, "ABCDEF");
    };
    reset();
    CHECK_EQ(pl.move({4, 1}, 0), 0);  // any order in, row order kept
    CHECK_EQ(titles(pl), std::string("BEACDF"));
    CHECK(index_consistent(pl));

    reset();
    CHECK_EQ(pl.move({0, 2}, 6), 4);  // to == size(): end
    CHECK_EQ(titles(pl), std::string("BDEFAC"));
    CHECK(index_consistent(pl));

    reset();
    CHECK_EQ(pl.move({1, 3}, 5), 3);  // before F
    CHECK_EQ(titles(pl), std::string("ACEBDF"));

    reset();
    CHECK_EQ(pl.move({4, 5}, 1), 1);
    CHECK_EQ(titles(pl), std::string("AEFBCD"));

    reset();
    CHECK_EQ(pl.move({5}, 0), 0);
    CHECK_EQ(titles(pl), std::string("FABCDE"));

    reset();
    CHECK_EQ(pl.move({0, 5}, 3), 2);  // non-contiguous both sides of `to`
    CHECK_EQ(titles(pl), std::string("BCAFDE"));
    CHECK(index_consistent(pl));

    // Dropping a selection onto itself changes nothing.
    reset();
    const uint64_t v = pl.version();
    CHECK_EQ(pl.move({2, 3}, 3), 2);
    CHECK_EQ(pl.move({2, 3}, 2), 2);
    CHECK_EQ(pl.move({2, 3}, 4), 2);
    CHECK_EQ(pl.move({5}, 6), 5);
    CHECK_EQ(titles(pl), std::string("ABCDEF"));
    CHECK_EQ(pl.version(), v);

    // Out-of-range input.
    CHECK_EQ(pl.move({}, 0), -1);
    CHECK_EQ(pl.move({9, -1}, 0), -1);
    CHECK_EQ(pl.move({1}, -5), 0);  // `to` clamped
    CHECK_EQ(titles(pl), std::string("BACDEF"));
    CHECK_EQ(pl.move({0}, 100), 5);
    CHECK_EQ(titles(pl), std::string("ACDEFB"));
    CHECK(index_consistent(pl));
}

TEST(sort_by_each_key) {
    Playlist pl;
    pl.add({
        E("/m/c/10.mp3", "Track 10", "beta", "Second", 2, 30),
        E("/m/c/2.mp3", "track 2", "Alpha", "First", 1, 10),
        E("/m/a/1.mp3", "Track 1", "alpha", "Second", 1, 20),
        E("/m/b/x.mp3", "", "Beta", "First", 3, 0),  // no title: sorts by file name "x"
    });
    auto paths_of = [&] {
        std::string s;
        for (const auto& t : pl.items()) s += t.path + " ";
        return s;
    };
    pl.sort(SortKey::Title);
    CHECK_EQ(titles(pl), std::string("Track 1track 2Track 10"));
    CHECK_EQ(pl.at(3).path, std::string("/m/b/x.mp3"));
    CHECK(index_consistent(pl));
    pl.sort(SortKey::Title, true);
    CHECK_EQ(pl.at(0).path, std::string("/m/b/x.mp3"));
    CHECK_EQ(pl.at(3).title, std::string("Track 1"));

    // Artist (case-folded), then album, then track number.
    pl.sort(SortKey::Artist);
    CHECK_EQ(paths_of(), std::string("/m/c/2.mp3 /m/a/1.mp3 /m/b/x.mp3 /m/c/10.mp3 "));
    pl.sort(SortKey::Album);  // First(1: 2.mp3, 3: x) Second(1: 1.mp3, 2: 10.mp3)
    CHECK_EQ(paths_of(), std::string("/m/c/2.mp3 /m/b/x.mp3 /m/a/1.mp3 /m/c/10.mp3 "));
    pl.sort(SortKey::Path);
    CHECK_EQ(paths_of(), std::string("/m/a/1.mp3 /m/b/x.mp3 /m/c/2.mp3 /m/c/10.mp3 "));
    pl.sort(SortKey::Duration);
    CHECK_EQ(paths_of(), std::string("/m/b/x.mp3 /m/c/2.mp3 /m/a/1.mp3 /m/c/10.mp3 "));
    pl.sort(SortKey::Duration, true);
    CHECK_EQ(paths_of(), std::string("/m/c/10.mp3 /m/a/1.mp3 /m/c/2.mp3 /m/b/x.mp3 "));
    pl.sort(SortKey::TrackNo);  // 1 (First, Second), 2, 3
    CHECK_EQ(paths_of(), std::string("/m/c/2.mp3 /m/a/1.mp3 /m/c/10.mp3 /m/b/x.mp3 "));
    pl.sort(SortKey::Reverse);
    CHECK_EQ(paths_of(), std::string("/m/b/x.mp3 /m/c/10.mp3 /m/a/1.mp3 /m/c/2.mp3 "));
    CHECK(index_consistent(pl));

    // Sorting an already sorted list is not a change.
    pl.sort(SortKey::Path);
    const uint64_t v = pl.version();
    pl.sort(SortKey::Path);
    CHECK_EQ(pl.version(), v);
    CHECK(pl.modified());

    // Random keeps the same rows.
    std::vector<uint64_t> before;
    for (const auto& t : pl.items()) before.push_back(t.id);
    pl.sort(SortKey::Random);
    std::vector<uint64_t> after;
    for (const auto& t : pl.items()) after.push_back(t.id);
    std::sort(before.begin(), before.end());
    std::sort(after.begin(), after.end());
    CHECK(before == after);
    CHECK(index_consistent(pl));
}

TEST(sort_is_stable_and_folds_cjk) {
    Playlist pl;
    // Katakana and hiragana fold together; fullwidth digits/letters to ASCII.
    pl.add({
        E("/m/1.mp3", "\xE3\x82\xB5\xE3\x82\xAF\xE3\x83\xA9", "", "B"),  // サクラ, album B
        E("/m/2.mp3", "\xE3\x81\x95\xE3\x81\x8F\xE3\x82\x89", "", "A"),  // さくら, album A
        E("/m/3.mp3", "\xEF\xBC\xA1" "bc"),                            // Ａbc
        E("/m/4.mp3", "abd"),
    });
    pl.sort(SortKey::Title);
    CHECK_EQ(pl.at(0).path, std::string("/m/3.mp3"));
    CHECK_EQ(pl.at(1).path, std::string("/m/4.mp3"));
    CHECK_EQ(pl.at(2).path, std::string("/m/2.mp3"));  // equal titles: album A before B
    CHECK_EQ(pl.at(3).path, std::string("/m/1.mp3"));

    // Exact ties keep their order (stable), ascending and descending.
    Playlist dup;
    dup.add({E("/m/s.mp3", "Same"), E("/m/s.mp3", "Same"), E("/m/s.mp3", "Same"), E("/m/a.mp3", "Aaa")});
    const uint64_t i0 = dup.at(0).id, i1 = dup.at(1).id, i2 = dup.at(2).id;
    dup.sort(SortKey::Title);
    CHECK_EQ(dup.at(1).id, i0);
    CHECK_EQ(dup.at(2).id, i1);
    CHECK_EQ(dup.at(3).id, i2);
    dup.sort(SortKey::Title, true);
    CHECK_EQ(dup.at(0).id, i0);
    CHECK_EQ(dup.at(1).id, i1);
    CHECK_EQ(dup.at(2).id, i2);

    // CUE tracks of one image: track number, then start.
    Playlist cue;
    cue.add({CueE("/m/img.flac", 200, 0, 3), CueE("/m/img.flac", 0, 100, 1), CueE("/m/img.flac", 100, 200, 2)});
    cue.sort(SortKey::Album);
    CHECK_EQ(cue.at(0).track_no, 1);
    CHECK_EQ(cue.at(2).track_no, 3);
    cue.sort(SortKey::Path);
    CHECK_NEAR(cue.at(0).start, 0, 1e-9);
    CHECK_NEAR(cue.at(2).start, 200, 1e-9);
}

TEST(sort_order_matches_natural_compare) {
    // Random titles from a nasty alphabet (digit runs with leading zeros,
    // fullwidth digits and letters, case, CJK, kana, punctuation) must come
    // out ordered by text::natural_compare on the folded strings.
    const char* atoms[] = {"0", "1", "2", "9", "00", "007", "10", "a", "A", "b", "Z", " ", "-", ".", "_",
                           "\xEF\xBC\x91",        // fullwidth 1
                           "\xEF\xBC\xA1",        // fullwidth A
                           "\xE4\xB8\x83",        // 七
                           "\xE3\x82\xB5",        // サ
                           "\xE3\x81\x95",        // さ
                           "\xC3\x89", "\xC3\xA9",  // É é
                           "~", "9999999999999999999999"};
    const size_t na = sizeof atoms / sizeof atoms[0];
    uint64_t seed = 12345;
    auto rnd = [&](size_t n) {
        seed = seed * 6364136223846793005ull + 1442695040888963407ull;
        return size_t((seed >> 33) % n);
    };
    std::vector<PlaylistEntry> v;
    for (int i = 0; i < 3000; ++i) {
        std::string t;
        const size_t len = 1 + rnd(6);
        for (size_t k = 0; k < len; ++k) t += atoms[rnd(na)];
        v.push_back(E("/m/" + std::to_string(i) + ".mp3", t));
    }
    Playlist pl;
    pl.add(v);
    for (const bool desc : {false, true}) {
        pl.sort(SortKey::Title, desc);
        int bad = 0;
        for (size_t i = 1; i < pl.size(); ++i) {
            const int c = text::natural_compare(text::fold_case(pl.at(i - 1).title), text::fold_case(pl.at(i).title));
            if (desc ? c < 0 : c > 0) ++bad;
        }
        CHECK_EQ(bad, 0);
    }
    pl.sort(SortKey::Path);
    int bad = 0;
    for (size_t i = 1; i < pl.size(); ++i)
        if (text::natural_compare(text::fold_case(pl.at(i - 1).path), text::fold_case(pl.at(i).path)) > 0) ++bad;
    CHECK_EQ(bad, 0);
    CHECK(index_consistent(pl));
}

TEST(clear_remove_missing_and_duplicates) {
    Playlist pl;
    pl.add({
        E("/m/a.mp3"), E("/m/./a.mp3"), E("/m/x/../a.mp3"), E("/m/b.mp3"), E("/m//b.mp3"),
        CueE("/m/img.flac", 0, 100, 1), CueE("/m/img.flac", 100, 0, 2), CueE("/m/img.flac", 0, 100, 1),
        CueE("/m/img.flac", 0.0000001, 100.0000001, 1),  // same range at ms resolution
        E("/m/img.flac"),                               // whole file: different from its CUE tracks
        E("/m/A.mp3"),                                  // case differs
    });
    const uint64_t first_a = pl.at(0).id;
#ifdef _WIN32
    CHECK_EQ(pl.remove_duplicates(), 6);  // case-insensitive file system
    CHECK_EQ(pl.size(), size_t(5));
#else
    CHECK_EQ(pl.remove_duplicates(), 5);
    CHECK_EQ(pl.size(), size_t(6));
#endif
    CHECK_EQ(pl.at(0).id, first_a);  // keeps the first
    CHECK(index_consistent(pl));
    CHECK_EQ(pl.remove_duplicates(), 0);

    Playlist m;
    fill_letters(m, "ABCDE");
    m.set_state(m.at(1).id, State::Missing);
    m.set_state(m.at(3).id, State::Unplayable);
    m.set_state(m.at(4).id, State::Loaded);
    CHECK_EQ(m.remove_missing(), 2);
    CHECK_EQ(titles(m), std::string("ACE"));
    CHECK_EQ(m.remove_missing(), 0);

    const uint64_t v = m.version();
    m.clear();
    CHECK_EQ(m.size(), size_t(0));
    CHECK(m.version() > v);
    CHECK_EQ(m.index_of(1), -1);
    const uint64_t v2 = m.version();
    m.clear();
    CHECK_EQ(m.version(), v2);
    CHECK_NEAR(m.total_duration(), 0, 1e-9);
    CHECK_EQ(m.peek_next(PlayMode::Shuffle), uint64_t(0));
    CHECK_EQ(m.advance(PlayMode::RepeatAll, true), uint64_t(0));
    CHECK_EQ(m.previous(PlayMode::Shuffle), uint64_t(0));
    m.reshuffle();
    fill_letters(m, "XY");  // usable again after clear()
    CHECK(index_consistent(m));
    CHECK(m.advance(PlayMode::Shuffle, false) != 0);
}

TEST(apply_tags_and_state) {
    Playlist pl;
    PlaylistEntry last = CueE("/m/img.flac", 60, 0, 3, "Cue Title");
    last.artist = "Cue Artist";
    pl.add({E("/m/a.mp3", "Hint", "Hint Artist", "Hint Album", 0, 100), last, CueE("/m/img.flac", 0, 60, 2, "Mid"),
            E("/m/b.mp3", "B")});
    const uint64_t a = pl.at(0).id, c3 = pl.at(1).id, c2 = pl.at(2).id, b = pl.at(3).id;

    tags::TagResult r;
    r.ok = true;
    r.title = "Real Title";
    r.track_no = 4;
    r.duration = 200.5;
    r.bitrate = 320;
    r.sample_rate = 44100;
    r.channels = 2;
    uint64_t v = pl.version();
    pl.apply_tags(a, r);
    const TrackInfo* t = pl.find(a);
    CHECK_EQ(t->title, std::string("Real Title"));
    CHECK_EQ(t->artist, std::string("Hint Artist"));  // empty tag keeps the hint
    CHECK_EQ(t->album, std::string("Hint Album"));
    CHECK_EQ(t->track_no, 4);
    CHECK_NEAR(t->duration, 200.5, 1e-9);
    CHECK_EQ(t->bitrate, 320);
    CHECK_EQ(t->sample_rate, 44100);
    CHECK_EQ(t->channels, 2);
    CHECK(t->state == State::Loaded);
    CHECK(pl.version() > v);
    v = pl.version();
    pl.apply_tags(a, r);  // nothing new: no change
    CHECK_EQ(pl.version(), v);

    // CUE sub-tracks only take audio properties (+ duration for the last one).
    tags::TagResult img;
    img.ok = true;
    img.title = "Image Title";
    img.artist = "Image Artist";
    img.album = "Image Album";
    img.track_no = 9;
    img.duration = 300;
    img.bitrate = 900;
    img.sample_rate = 48000;
    img.channels = 2;
    pl.apply_tags(c3, img);
    t = pl.find(c3);
    CHECK_EQ(t->title, std::string("Cue Title"));
    CHECK_EQ(t->artist, std::string("Cue Artist"));
    CHECK_EQ(t->album, std::string());
    CHECK_EQ(t->track_no, 3);
    CHECK_NEAR(t->duration, 240, 1e-9);  // 300 - 60
    CHECK_EQ(t->bitrate, 900);
    CHECK_EQ(t->sample_rate, 48000);
    CHECK(t->state == State::Loaded);
    pl.apply_tags(c2, img);
    CHECK_NEAR(pl.find(c2)->duration, 60, 1e-9);  // has an end: keeps the range length
    CHECK_EQ(pl.find(c2)->title, std::string("Mid"));

    // A failed read marks an Unloaded row loaded, nothing else.
    tags::TagResult bad;
    pl.apply_tags(b, bad);
    CHECK(pl.find(b)->state == State::Loaded);
    CHECK_EQ(pl.find(b)->title, std::string("B"));
    pl.set_state(b, State::Missing);
    pl.apply_tags(b, bad);
    CHECK(pl.find(b)->state == State::Missing);
    pl.apply_tags(b, r);  // readable again → the file is back
    CHECK(pl.find(b)->state == State::Loaded);
    pl.set_state(b, State::Unplayable);
    pl.apply_tags(b, r);
    CHECK(pl.find(b)->state == State::Unplayable);

    v = pl.version();
    pl.apply_tags(999999999, r);  // unknown id
    pl.set_state(999999999, State::Missing);
    pl.set_state(b, State::Unplayable);  // same state
    CHECK_EQ(pl.version(), v);
    pl.clear_modified();
    pl.set_state(b, State::Loaded);
    CHECK(pl.version() > v);
    CHECK(pl.modified());

    CHECK_NEAR(pl.total_duration(), 200.5 + 240 + 60 + 200.5, 1e-9);
}

TEST(apply_tags_album_fields) {
    Playlist pl;
    pl.add({E("/m/a.mp3", "A"), CueE("/m/img.flac", 0, 60, 1, "Cue One")});
    const uint64_t a = pl.at(0).id, c = pl.at(1).id;
    tags::TagResult r;
    r.ok = true;
    r.album_artist = "群星";
    r.year = 2004;
    r.disc_no = 2;
    uint64_t v = pl.version();
    pl.apply_tags(a, r);
    CHECK_EQ(pl.find(a)->album_artist, std::string("群星"));
    CHECK_EQ(pl.find(a)->year, 2004);
    CHECK_EQ(pl.find(a)->disc_no, 2);
    CHECK(pl.version() > v);
    v = pl.version();
    pl.apply_tags(a, r);
    CHECK_EQ(pl.version(), v);  // unchanged
    tags::TagResult empty;
    empty.ok = true;
    pl.apply_tags(a, empty);  // empty fields keep what is there
    CHECK_EQ(pl.find(a)->album_artist, std::string("群星"));
    CHECK_EQ(pl.find(a)->year, 2004);
    CHECK_EQ(pl.version(), v);
    // CUE sub-tracks take the album fields of their audio file.
    r.title = "File Title";
    pl.apply_tags(c, r);
    CHECK_EQ(pl.find(c)->title, std::string("Cue One"));
    CHECK_EQ(pl.find(c)->album_artist, std::string("群星"));
    CHECK_EQ(pl.find(c)->year, 2004);
    CHECK_EQ(pl.find(c)->disc_no, 2);
}

TEST(add_tracks_keeps_fields_and_assigns_ids) {
    Playlist pl;
    fill_letters(pl, "xy");
    pl.set_current(pl.at(1).id);
    std::vector<TrackInfo> lib(3);
    for (int i = 0; i < 3; ++i) {
        TrackInfo& t = lib[size_t(i)];
        t.path = "/lib/" + std::to_string(i) + ".flac";
        t.title = std::string(1, char('a' + i));
        t.artist = "歌手";
        t.album = "专辑";
        t.album_artist = "群星";
        t.year = 2010;
        t.disc_no = 1;
        t.track_no = i + 1;
        t.duration = 100 + i;
        t.bitrate = 900;
        t.sample_rate = 44100;
        t.channels = 2;
        t.state = State::Loaded;
    }
    lib[2].cue = true;
    lib[2].start = 30;
    lib[2].end = 60;
    lib[1].state = State::Unplayable;
    uint64_t v = pl.version();
    CHECK_EQ(pl.add_tracks({}), -1);
    CHECK_EQ(pl.version(), v);
    CHECK_EQ(pl.add_tracks(lib, 1), 1);  // insert before "y"
    CHECK_EQ(titles(pl), std::string("xabcy"));
    CHECK(pl.version() > v);
    CHECK(pl.modified());
    CHECK(index_consistent(pl));
    std::set<uint64_t> ids;
    for (const auto& t : pl.items()) {
        CHECK(t.id != 0);
        ids.insert(t.id);
    }
    CHECK_EQ(ids.size(), size_t(5));
    const TrackInfo& b = pl.at(2);
    CHECK_EQ(b.path, std::string("/lib/1.flac"));
    CHECK_EQ(b.album_artist, std::string("群星"));
    CHECK_EQ(b.year, 2010);
    CHECK_EQ(b.disc_no, 1);
    CHECK_EQ(b.track_no, 2);
    CHECK_NEAR(b.duration, 101, 1e-9);
    CHECK_EQ(b.bitrate, 900);
    CHECK(b.state == State::Unplayable);  // state kept
    CHECK(pl.at(3).cue);
    CHECK_NEAR(pl.at(3).start, 30, 1e-9);
    CHECK_NEAR(pl.at(3).end, 60, 1e-9);
    CHECK(pl.at(1).state == State::Loaded);
    CHECK_EQ(pl.current_id(), pl.at(4).id);  // cursor follows its row
    // Adding the same library tracks again gives new ids; append by default.
    CHECK_EQ(pl.add_tracks(lib), 5);
    CHECK_EQ(titles(pl), std::string("xabcyabc"));
    CHECK(pl.at(5).id != pl.at(1).id);
    CHECK(index_consistent(pl));
    // Navigation covers the new rows (Unplayable ones skipped).
    std::set<uint64_t> seen;
    pl.set_current(0);
    for (int i = 0; i < 16; ++i) seen.insert(pl.advance(PlayMode::Shuffle, false));
    seen.erase(0);
    CHECK_EQ(seen.size(), size_t(6));
}

TEST(nav_sequential) {
    Playlist pl;
    fill_letters(pl, "ABCDE");
    std::vector<uint64_t> id;
    for (const auto& t : pl.items()) id.push_back(t.id);
    pl.set_state(id[2], State::Unplayable);
    pl.set_state(id[4], State::Missing);
    const uint64_t v = pl.version();

    CHECK_EQ(pl.current_id(), uint64_t(0));
    const auto seq = run(pl, PlayMode::Sequential, 4);
    CHECK_EQ(seq[0], id[0]);  // no current: first playable
    CHECK_EQ(seq[1], id[1]);
    CHECK_EQ(seq[2], id[3]);  // skips the unplayable row
    CHECK_EQ(seq[3], uint64_t(0));  // end (the last row is missing)
    CHECK_EQ(pl.current_id(), id[3]);  // cursor stays on the last track
    CHECK_EQ(pl.version(), v);         // navigation is not an edit

    CHECK_EQ(pl.previous(PlayMode::Sequential), id[1]);
    CHECK_EQ(pl.previous(PlayMode::Sequential), id[0]);
    CHECK_EQ(pl.previous(PlayMode::Sequential), uint64_t(0));  // no wrap
    CHECK_EQ(pl.current_id(), id[0]);

    // The current row was removed: next = first playable.
    pl.set_current(id[3]);
    pl.remove({3});
    CHECK_EQ(pl.peek_next(PlayMode::Sequential), id[0]);
    CHECK_EQ(pl.advance(PlayMode::Sequential, false), id[0]);
    pl.set_current(0);
    CHECK_EQ(pl.previous(PlayMode::Sequential), id[0]);

    // An unplayable current row still navigates from its position.
    pl.set_current(id[2]);
    CHECK_EQ(pl.peek_next(PlayMode::Sequential), uint64_t(0));
    CHECK_EQ(pl.previous(PlayMode::Sequential), id[1]);

    pl.set_current(0);
    pl.set_state(id[0], State::Missing);
    pl.set_state(id[1], State::Missing);
    CHECK_EQ(pl.advance(PlayMode::Sequential, true), uint64_t(0));  // nothing playable
    CHECK_EQ(pl.advance(PlayMode::RepeatAll, true), uint64_t(0));
    CHECK_EQ(pl.advance(PlayMode::Shuffle, true), uint64_t(0));
    CHECK_EQ(pl.previous(PlayMode::RepeatOne), uint64_t(0));
}

TEST(nav_repeat_all_and_one) {
    Playlist pl;
    fill_letters(pl, "ABCD");
    std::vector<uint64_t> id;
    for (const auto& t : pl.items()) id.push_back(t.id);
    pl.set_state(id[0], State::Missing);

    pl.set_current(id[3]);
    CHECK_EQ(pl.peek_next(PlayMode::RepeatAll), id[1]);  // wraps, skipping A
    const auto all = run(pl, PlayMode::RepeatAll, 5);
    CHECK(all == (std::vector<uint64_t>{id[1], id[2], id[3], id[1], id[2]}));
    pl.set_current(id[1]);
    CHECK_EQ(pl.previous(PlayMode::RepeatAll), id[3]);  // wraps backwards
    CHECK_EQ(pl.previous(PlayMode::RepeatAll), id[2]);

    // RepeatOne: auto-advance repeats; user next/prev move and wrap.
    pl.set_current(id[2]);
    CHECK_EQ(pl.peek_next(PlayMode::RepeatOne), id[2]);
    const auto one = run(pl, PlayMode::RepeatOne, 3);
    CHECK(one == (std::vector<uint64_t>{id[2], id[2], id[2]}));
    CHECK_EQ(pl.advance(PlayMode::RepeatOne, true), id[3]);
    CHECK_EQ(pl.advance(PlayMode::RepeatOne, true), id[1]);
    CHECK_EQ(pl.previous(PlayMode::RepeatOne), id[3]);
    CHECK_EQ(pl.current_id(), id[3]);
    // ... but not onto an unplayable current track.
    pl.set_state(id[3], State::Unplayable);
    CHECK_EQ(pl.peek_next(PlayMode::RepeatOne), id[1]);
    CHECK_EQ(pl.advance(PlayMode::RepeatOne, false), id[1]);
    // No current: first playable.
    pl.set_current(0);
    CHECK_EQ(pl.peek_next(PlayMode::RepeatOne), id[1]);

    // A single playable track repeats in RepeatAll too.
    Playlist single;
    fill_letters(single, "Q");
    CHECK_EQ(single.advance(PlayMode::RepeatAll, false), single.at(0).id);
    CHECK_EQ(single.advance(PlayMode::RepeatAll, true), single.at(0).id);
    CHECK_EQ(single.previous(PlayMode::RepeatAll), single.at(0).id);
    CHECK_EQ(single.advance(PlayMode::Sequential, true), uint64_t(0));
}

TEST(nav_shuffle_cycles) {
    for (const bool user : {false, true}) {
        Playlist pl;
        fill_letters(pl, "ABCDEFGHIJKLMNOPQRST");
        pl.set_state(pl.at(3).id, State::Missing);
        pl.set_state(pl.at(7).id, State::Unplayable);
        pl.set_state(pl.at(19).id, State::Missing);
        const std::vector<uint64_t> want = playable_ids(pl);
        CHECK_EQ(want.size(), size_t(17));

        std::vector<std::vector<uint64_t>> cycles;
        for (int c = 0; c < 8; ++c) {
            std::vector<uint64_t> got = run(pl, PlayMode::Shuffle, want.size(), user);
            cycles.push_back(got);
            std::sort(got.begin(), got.end());
            CHECK(got == want);  // each playable id exactly once per cycle
        }
        for (size_t c = 1; c < cycles.size(); ++c)
            CHECK(cycles[c].front() != cycles[c - 1].back());  // no immediate repeat
        bool differ = false;
        for (size_t c = 1; c < cycles.size(); ++c) differ |= cycles[c] != cycles[0];
        CHECK(differ);  // a new permutation per cycle
    }

    // Two tracks: never the same one twice in a row.
    Playlist two;
    fill_letters(two, "AB");
    const auto seq = run(two, PlayMode::Shuffle, 40);
    for (size_t i = 1; i < seq.size(); ++i) CHECK(seq[i] != seq[i - 1]);

    // One track: repeats (nothing else to play).
    Playlist one;
    fill_letters(one, "A");
    const auto s1 = run(one, PlayMode::Shuffle, 3);
    CHECK(s1 == (std::vector<uint64_t>{one.at(0).id, one.at(0).id, one.at(0).id}));
}

TEST(nav_shuffle_previous_and_reshuffle) {
    Playlist pl;
    fill_letters(pl, "ABCDEFGHIJ");
    const auto fwd = run(pl, PlayMode::Shuffle, 6);
    for (int k = 4; k >= 0; --k) CHECK_EQ(pl.previous(PlayMode::Shuffle), fwd[size_t(k)]);
    // Forward again replays the same order.
    const auto again = run(pl, PlayMode::Shuffle, 5);
    for (size_t k = 0; k < 5; ++k) CHECK_EQ(again[k], fwd[k + 1]);
    // At the start of the permutation, previous wraps to its end.
    for (int k = 0; k < 5; ++k) pl.previous(PlayMode::Shuffle);
    CHECK_EQ(pl.current_id(), fwd[0]);
    const uint64_t wrapped = pl.previous(PlayMode::Shuffle);
    CHECK(wrapped != 0 && wrapped != fwd[0]);
    CHECK(std::find(fwd.begin(), fwd.end(), wrapped) == fwd.end());

    // reshuffle(): the playing track opens a new cycle; all others follow once.
    pl.set_current(pl.at(4).id);
    pl.reshuffle();
    CHECK_EQ(pl.current_id(), pl.at(4).id);
    std::vector<uint64_t> rest = run(pl, PlayMode::Shuffle, 9);
    rest.push_back(pl.at(4).id);
    std::sort(rest.begin(), rest.end());
    CHECK(rest == playable_ids(pl));
}

TEST(nav_shuffle_with_mutations) {
    Playlist pl;
    fill_letters(pl, "ABCDEFGHIJ");
    const std::vector<uint64_t> old_ids = playable_ids(pl);
    std::vector<uint64_t> played = run(pl, PlayMode::Shuffle, 4);

    // Added ids join the current cycle, after the cursor.
    pl.add({E("/m/n1.mp3"), E("/m/n2.mp3"), E("/m/n3.mp3")});
    pl.add({E("/m/n4.mp3"), E("/m/n5.mp3")}, 2);
    std::vector<uint64_t> rest = run(pl, PlayMode::Shuffle, 6 + 5);
    std::vector<uint64_t> all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(pl));
    CHECK(std::adjacent_find(all.begin(), all.end()) == all.end());

    // Removing unplayed ids mid-cycle: the rest still plays exactly once.
    Playlist r;
    fill_letters(r, "ABCDEFGHIJ");
    played = run(r, PlayMode::Shuffle, 3);
    std::vector<int> drop;
    for (size_t i = 0; i < r.size() && drop.size() < 2; ++i)
        if (std::find(played.begin(), played.end(), r.at(i).id) == played.end()) drop.push_back(int(i));
    r.remove(drop);
    rest = run(r, PlayMode::Shuffle, 5);
    all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(r));

    // A track becoming unplayable mid-cycle is skipped.
    Playlist u;
    fill_letters(u, "ABCDEF");
    played = run(u, PlayMode::Shuffle, 2);
    uint64_t victim = 0;
    for (const auto& t : u.items())
        if (std::find(played.begin(), played.end(), t.id) == played.end()) victim = t.id;
    u.set_state(victim, State::Unplayable);
    rest = run(u, PlayMode::Shuffle, 3);
    CHECK(std::find(rest.begin(), rest.end(), victim) == rest.end());
    all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(u));

    // The user picks an unplayed track: the cycle continues without losing
    // or repeating anything.
    Playlist s;
    fill_letters(s, "ABCDEFGH");
    played = run(s, PlayMode::Shuffle, 2);
    uint64_t pick = 0;
    for (const auto& t : s.items())
        if (!pick && std::find(played.begin(), played.end(), t.id) == played.end()) pick = t.id;
    s.set_current(pick);
    played.push_back(pick);
    rest = run(s, PlayMode::Shuffle, 5);
    all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(s));

    // Sequential play keeps the shuffle cycle in step: switching to shuffle
    // continues with tracks not yet played.
    Playlist m;
    fill_letters(m, "ABCDEF");
    played = run(m, PlayMode::Sequential, 2);
    rest = run(m, PlayMode::Shuffle, 4);
    all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(m));

    // Removing the current track: next is the first playable of the cycle.
    Playlist c;
    fill_letters(c, "ABCDE");
    run(c, PlayMode::Shuffle, 2);
    c.remove({c.index_of(c.current_id())});
    const uint64_t peek = c.peek_next(PlayMode::Shuffle);
    CHECK(peek != 0 && c.index_of(peek) >= 0);
    CHECK_EQ(c.advance(PlayMode::Shuffle, false), peek);
    // Sorting and moving rows does not disturb the cycle.
    Playlist o;
    fill_letters(o, "ABCDEFG");
    played = run(o, PlayMode::Shuffle, 3);
    o.sort(SortKey::Reverse);
    o.move({0, 1}, 5);
    rest = run(o, PlayMode::Shuffle, 4);
    all = played;
    all.insert(all.end(), rest.begin(), rest.end());
    std::sort(all.begin(), all.end());
    CHECK(all == playable_ids(o));
}

TEST(filter_queries) {
    Playlist pl;
    pl.add({
        E("/m/jay/01.mp3", "\xE4\xB8\x83\xE9\x87\x8C\xE9\xA6\x99", "\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6",
          "\xE4\xB8\x83\xE9\x87\x8C\xE9\xA6\x99"),                          // 七里香 / 周杰伦
        E("/m/x/hello.MP3", "Hello World", "Adele", "25"),
        E("/m/sakura.flac", "\xE3\x82\xB5\xE3\x82\xAF\xE3\x83\xA9", "Ikimono"),  // サクラ
        E("/m/Unknown Song.ogg"),
        E("/m/w.wav", "\xEF\xBC\xA6\xEF\xBC\xB5\xEF\xBC\xAC\xEF\xBC\xAC", "\xEF\xBC\xB7idth"),  // ＦＵＬＬ / Ｗidth
        E("/m/e.mp3", "Beyonc\xC3\x89", "", "\xC3\x89t\xC3\xA9"),                            // BeyoncÉ / Été
    });
    auto f = [&](std::string_view q) { return pl.filter(q); };
    using V = std::vector<int>;
    CHECK(f("") == (V{0, 1, 2, 3, 4, 5}));
    CHECK(f("  \t ") == (V{0, 1, 2, 3, 4, 5}));
    CHECK(f("\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6") == (V{0}));
    CHECK(f("\xE4\xB8\x83\xE9\x87\x8C\xE9\xA6\x99 \xE5\x91\xA8\xE6\x9D\xB0") == (V{0}));
    CHECK(f("\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6\xE3\x80\x80\xE4\xB8\x83") == (V{0}));  // ideographic space
    CHECK(f("hello adele") == (V{1}));
    CHECK(f("HELLO zzz").empty());
    CHECK(f("\xE3\x81\x95\xE3\x81\x8F\xE3\x82\x89") == (V{2}));  // hiragana finds katakana
    CHECK(f("song") == (V{3}));                                   // file name
    CHECK(f(".mp3") == (V{0, 1, 5}));
    CHECK(f("full width") == (V{4}));
    CHECK(f("beyonc\xC3\xA9 \xC3\xA9t\xC3\xA9") == (V{5}));
    CHECK(f("jay").empty());  // folder names are not searched
    CHECK(f("world\nadele").size() == 1);
}

TEST(perf_20k_items) {
    const size_t n = 20000;
    std::vector<PlaylistEntry> entries;
    entries.reserve(n);
    const char* artists[] = {"Alpha", "Beta", "\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6", "Gamma Band", "\xE7\x8E\x8B\xE8\x8F\xB2"};
    for (size_t i = 0; i < n; ++i) {
        const size_t k = (i * 7919) % n;  // scrambled numbering
        std::string title = (k % 3 == 0) ? "\xE6\xAD\x8C\xE6\x9B\xB2 " + std::to_string(k) : "Song " + std::to_string(k);
#ifdef _WIN32
        const std::string dir = "C:\\music\\album " + std::to_string(k % 500) + "\\";
#else
        const std::string dir = "/music/album " + std::to_string(k % 500) + "/";
#endif
        entries.push_back(E(dir + std::to_string(k) + " track.mp3", title,
                            artists[k % 5], "Album " + std::to_string(k % 500), int(k % 12) + 1, 180 + double(k % 60)));
    }
    Playlist pl;
    auto t0 = std::chrono::steady_clock::now();
    pl.add(entries);
    const double t_add = ms_since(t0);

    t0 = std::chrono::steady_clock::now();
    pl.sort(SortKey::Title);
    const double t_sort_title = ms_since(t0);
    t0 = std::chrono::steady_clock::now();
    pl.sort(SortKey::Artist);
    const double t_sort_artist = ms_since(t0);
    t0 = std::chrono::steady_clock::now();
    pl.sort(SortKey::Path);
    const double t_sort_path = ms_since(t0);

    t0 = std::chrono::steady_clock::now();
    const auto hits = pl.filter("song 12");
    const double t_filter = ms_since(t0);
    t0 = std::chrono::steady_clock::now();
    const auto cjk_hits = pl.filter("\xE5\x91\xA8\xE6\x9D\xB0\xE4\xBC\xA6 \xE6\xAD\x8C\xE6\x9B\xB2");
    const double t_filter_cjk = ms_since(t0);

    t0 = std::chrono::steady_clock::now();
    bool ok = true;
    for (size_t i = 0; i < n; ++i) ok &= pl.index_of(pl.at(i).id) == int(i);
    const double t_index = ms_since(t0);

    t0 = std::chrono::steady_clock::now();
    for (int i = 0; i < 100; ++i) pl.advance(PlayMode::Shuffle, false);
    const double t_shuffle = ms_since(t0);

    t0 = std::chrono::steady_clock::now();
    const int dups = pl.remove_duplicates();
    const double t_dedupe = ms_since(t0);

    std::printf("    20k: add %.1f ms, sort title %.1f / artist %.1f / path %.1f ms, filter %.1f / cjk %.1f ms "
                "(%zu, %zu hits), index_of x20k %.1f ms, 100 shuffle steps %.1f ms, dedupe %.1f ms\n",
                t_add, t_sort_title, t_sort_artist, t_sort_path, t_filter, t_filter_cjk, hits.size(),
                cjk_hits.size(), t_index, t_shuffle, t_dedupe);
    CHECK(ok);
    CHECK_EQ(dups, 0);
    CHECK(!hits.empty());
    CHECK(!cjk_hits.empty());
    // Generous bounds: sanitizer builds are several times slower than release.
    CHECK(t_add < 1000);
    CHECK(t_sort_title < 1500);
    CHECK(t_filter < 1000);
    CHECK(t_filter_cjk < 1000);
}

TEST_MAIN()
