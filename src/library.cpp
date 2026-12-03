#include "library.h"

#include <algorithm>
#include <cctype>
#include <filesystem>
#include <fstream>

#include <taglib/fileref.h>
#include <taglib/tag.h>
#include <taglib/audioproperties.h>
#include <taglib/mpegfile.h>
#include <taglib/id3v2tag.h>
#include <taglib/attachedpictureframe.h>
#include <taglib/flacfile.h>
#include <taglib/flacpicture.h>
#include <taglib/mp4file.h>
#include <taglib/mp4tag.h>
#include <taglib/mp4coverart.h>
#include <taglib/vorbisfile.h>
#include <taglib/opusfile.h>
#include <taglib/xiphcomment.h>

namespace fs = std::filesystem;

namespace library {

static std::string lower(std::string s) {
    std::transform(s.begin(), s.end(), s.begin(),
                   [](unsigned char c) { return std::tolower(c); });
    return s;
}

fs::path to_path(const std::string& utf8) {
    try { return fs::u8path(utf8); } catch (...) { return fs::path(utf8); }
}

std::string stem_u8(const std::string& utf8) {
    try { return to_path(utf8).stem().u8string(); } catch (...) { return utf8; }
}

std::string filename_u8(const std::string& utf8) {
    try { return to_path(utf8).filename().u8string(); } catch (...) { return utf8; }
}

bool is_audio_file(const std::string& path) {
    // We only list formats miniaudio decodes out of the box. .ogg/.opus/.m4a/
    // .aac previously appeared in the library but miniaudio's default build
    // can't play them, which made those tracks silently fail in the UI.
    std::string ext;
    try { ext = lower(to_path(path).extension().u8string()); } catch (...) { return false; }
    return ext == ".mp3" || ext == ".flac" || ext == ".wav";
}

std::vector<std::string> scan_audio(const std::string& dir) {
    std::vector<std::string> out;
    std::error_code ec;
    fs::path root = to_path(dir);
    if (!fs::exists(root, ec) || !fs::is_directory(root, ec)) return out;
    for (auto it = fs::recursive_directory_iterator(root, fs::directory_options::skip_permission_denied, ec);
         it != fs::recursive_directory_iterator(); it.increment(ec)) {
        if (ec) { ec.clear(); continue; }
        if (!it->is_regular_file(ec)) continue;
        // path::string() on MSVC throws filesystem_error when the native
        // wide path contains characters not representable in the active
        // codepage. u8string() is guaranteed to produce UTF-8 without
        // throwing, which is what TagLib / miniaudio expect on Windows.
        try {
            std::string p = it->path().u8string();
            if (is_audio_file(p)) out.push_back(std::move(p));
        } catch (...) {
            // skip unrepresentable paths
        }
    }
    std::sort(out.begin(), out.end());
    return out;
}

std::vector<std::string> find_playlists(const std::string& dir) {
    std::vector<std::string> out;
    std::error_code ec;
    fs::path root = to_path(dir);
    if (!fs::exists(root, ec) || !fs::is_directory(root, ec)) return out;
    for (auto& e : fs::directory_iterator(root, ec)) {
        if (!e.is_regular_file(ec)) continue;
        try {
            std::string ext = lower(e.path().extension().u8string());
            if (ext == ".m3u" || ext == ".m3u8") out.push_back(e.path().u8string());
        } catch (...) {}
    }
    std::sort(out.begin(), out.end());
    return out;
}

static std::string trim(const std::string& s) {
    size_t a = s.find_first_not_of(" \t\r\n");
    if (a == std::string::npos) return "";
    size_t b = s.find_last_not_of(" \t\r\n");
    return s.substr(a, b - a + 1);
}

std::vector<std::string> parse_m3u(const std::string& m3u_path) {
    std::vector<std::string> out;
    fs::path m3u = to_path(m3u_path);
    std::ifstream f(m3u, std::ios::binary);
    if (!f) return out;
    fs::path base = m3u.parent_path();
    std::string line;
    bool first = true;
    while (std::getline(f, line)) {
        // Strip a UTF-8 BOM (common in .m3u8 saved by Windows tools).
        if (first && line.size() >= 3 && (unsigned char)line[0] == 0xEF &&
            (unsigned char)line[1] == 0xBB && (unsigned char)line[2] == 0xBF) {
            line.erase(0, 3);
        }
        first = false;
        std::string s = trim(line);
        if (s.empty() || s[0] == '#') continue;
        try {
            fs::path p = fs::u8path(s);
            if (p.is_relative()) p = base / p;
            std::error_code ec;
            fs::path canon = fs::weakly_canonical(p, ec);
            if (ec) canon = p;
            std::string u8 = canon.u8string();
            if (fs::exists(canon, ec) && is_audio_file(u8)) {
                out.push_back(std::move(u8));
            }
        } catch (...) {}
    }
    return out;
}

Track read_track(const std::string& path) {
    Track t;
    t.path = path;
    t.title = stem_u8(path);
    // fs::path::c_str() is wchar_t* on Windows, which TagLib opens with the
    // wide-char API; passing the UTF-8 char* would go through the ANSI codepage.
    const fs::path fp = to_path(path);
    TagLib::FileRef f(fp.c_str());
    if (!f.isNull()) {
        if (auto* tag = f.tag()) {
            // to8Bit(true) returns an owned UTF-8 std::string. The previous
            // toCString() calls returned pointers into temporary
            // TagLib::Strings that were destroyed at the end of each
            // statement, so title/artist/album read freed memory (garbage
            // titles, artist showing the album's text).
            std::string title  = tag->title().to8Bit(true);
            std::string artist = tag->artist().to8Bit(true);
            std::string album  = tag->album().to8Bit(true);
            if (!title.empty()) t.title = std::move(title);
            t.artist = std::move(artist);
            t.album  = std::move(album);
        }
        if (auto* ap = f.audioProperties()) {
            t.duration_seconds = ap->lengthInMilliseconds() / 1000.0;
        }
    }
    return t;
}

static AlbumArt from_bytes(const TagLib::ByteVector& bv, const std::string& mime = "") {
    AlbumArt a;
    a.data.assign(bv.data(), bv.data() + bv.size());
    a.mime = mime;
    return a;
}

AlbumArt read_cover_art(const std::string& path) {
    AlbumArt none;
    std::string ext;
    try { ext = lower(to_path(path).extension().u8string()); } catch (...) { return none; }
    const fs::path fp = to_path(path);  // wide on Windows, see read_track()

    if (ext == ".mp3") {
        TagLib::MPEG::File file(fp.c_str());
        TagLib::ID3v2::Tag* id3 = file.ID3v2Tag();
        if (id3) {
            auto frames = id3->frameListMap()["APIC"];
            if (!frames.isEmpty()) {
                auto* apic = dynamic_cast<TagLib::ID3v2::AttachedPictureFrame*>(frames.front());
                if (apic) {
                    return from_bytes(apic->picture(), apic->mimeType().to8Bit(true));
                }
            }
        }
    } else if (ext == ".flac") {
        TagLib::FLAC::File file(fp.c_str());
        auto pics = file.pictureList();
        if (!pics.isEmpty()) {
            auto* p = pics.front();
            return from_bytes(p->data(), p->mimeType().to8Bit(true));
        }
    } else if (ext == ".m4a" || ext == ".aac") {
        TagLib::MP4::File file(fp.c_str());
        auto* tag = file.tag();
        if (tag) {
            auto items = tag->itemMap();
            auto it = items.find("covr");
            if (it != items.end()) {
                auto covers = it->second.toCoverArtList();
                if (!covers.isEmpty()) {
                    auto& c = covers.front();
                    std::string mime = c.format() == TagLib::MP4::CoverArt::PNG ? "image/png" : "image/jpeg";
                    return from_bytes(c.data(), mime);
                }
            }
        }
    } else if (ext == ".ogg") {
        TagLib::Ogg::Vorbis::File file(fp.c_str());
        auto* xiph = file.tag();
        if (xiph) {
            auto pics = xiph->pictureList();
            if (!pics.isEmpty()) {
                auto* p = pics.front();
                return from_bytes(p->data(), p->mimeType().to8Bit(true));
            }
        }
    } else if (ext == ".opus") {
        TagLib::Ogg::Opus::File file(fp.c_str());
        auto* xiph = file.tag();
        if (xiph) {
            auto pics = xiph->pictureList();
            if (!pics.isEmpty()) {
                auto* p = pics.front();
                return from_bytes(p->data(), p->mimeType().to8Bit(true));
            }
        }
    }
    return none;
}

} // namespace library
