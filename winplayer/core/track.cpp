#include "track.h"

#include <string_view>

namespace wp {
namespace {

// True if `s` has something other than ASCII whitespace (tags padded with
// spaces should not produce "Artist - ").
bool has_text(std::string_view s) {
    for (const char c : s)
        if (c != ' ' && c != '\t' && c != '\r' && c != '\n') return true;
    return false;
}

// File name without directory and extension. Lexical, accepts both separators
// (playlist paths may come from either platform), keeps dot-files whole.
std::string_view file_stem(std::string_view path) {
    const size_t sep = path.find_last_of("/\\");
    if (sep != std::string_view::npos) path.remove_prefix(sep + 1);
    const size_t dot = path.rfind('.');
    if (dot != std::string_view::npos && dot > 0) path = path.substr(0, dot);
    return path;
}

}  // namespace

std::string TrackInfo::display_name() const {
    if (has_text(title)) {
        if (!has_text(artist)) return title;
        std::string s;
        s.reserve(artist.size() + 3 + title.size());
        s += artist;
        s += " - ";
        s += title;
        return s;
    }
    return std::string(file_stem(path));
}

}  // namespace wp
