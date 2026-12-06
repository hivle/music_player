#include "tags.h"

#include "paths.h"
#include "text.h"

#include <algorithm>
#include <charconv>
#include <climits>
#include <cmath>
#include <condition_variable>
#include <cstdio>
#include <cstring>
#include <deque>
#include <filesystem>
#include <mutex>
#include <new>
#include <string_view>
#include <thread>
#include <unordered_map>
#include <unordered_set>
#include <utility>

#include <taglib/aifffile.h>
#include <taglib/apefile.h>
#include <taglib/apeitem.h>
#include <taglib/apetag.h>
#include <taglib/asfattribute.h>
#include <taglib/asffile.h>
#include <taglib/asfpicture.h>
#include <taglib/asftag.h>
#include <taglib/attachedpictureframe.h>
#include <taglib/audioproperties.h>
#include <taglib/fileref.h>
#include <taglib/flacfile.h>
#include <taglib/flacpicture.h>
#include <taglib/id3v1tag.h>
#include <taglib/id3v2tag.h>
#include <taglib/infotag.h>
#include <taglib/mp4coverart.h>
#include <taglib/mp4file.h>
#include <taglib/mp4item.h>
#include <taglib/mp4tag.h>
#include <taglib/mpcfile.h>
#include <taglib/mpegfile.h>
#include <taglib/synchronizedlyricsframe.h>
#include <taglib/tag.h>
#include <taglib/tfilestream.h>
#include <taglib/trueaudiofile.h>
#include <taglib/unsynchronizedlyricsframe.h>
#include <taglib/wavfile.h>
#include <taglib/wavpackfile.h>
#include <taglib/xiphcomment.h>

#ifdef _WIN32
#include <windows.h>
#endif

namespace wp::tags {
namespace {

using TagLib::ByteVector;
using text::Encoding;

constexpr size_t kMaxFolderImage = 16u << 20;

std::string_view view(const ByteVector& v) { return std::string_view(v.data(), v.size()); }

TagLib::String to_tl(const std::string& utf8) { return TagLib::String(utf8, TagLib::String::UTF8); }

char ascii_lower(char c) { return (c >= 'A' && c <= 'Z') ? char(c + ('a' - 'A')) : c; }

std::string lower_ascii(std::string_view s) {
    std::string out(s);
    for (char& c : out) c = ascii_lower(c);
    return out;
}

bool starts_with(std::string_view s, std::string_view prefix) { return s.substr(0, prefix.size()) == prefix; }

bool is_cjk(Encoding e) { return e == Encoding::Gbk || e == Encoding::Big5 || e == Encoding::ShiftJis; }

// ---------------------------------------------------------------------------
// Legacy 8-bit text
// ---------------------------------------------------------------------------

// Bytes of a field that claims to be Latin-1 (ID3v1, ID3v2 encoding 0, RIFF
// INFO). Old Chinese / Japanese software wrote the ANSI code page there and
// some software writes UTF-8, so: ASCII / UTF-8 as is, a confidently detected
// CJK encoding, else Windows-1252. `fixed_width` = ID3v1-style field padded to
// a fixed size, where a long CJK string may be cut in the middle of a
// character.
std::string decode_8bit_field(std::string_view raw, bool fixed_width) {
    const size_t nul = raw.find('\0');
    const bool full = nul == std::string_view::npos;
    if (!full) raw = raw.substr(0, nul);
    if (text::is_ascii(raw) || text::is_valid_utf8(raw)) return std::string(raw);
    const Encoding e = text::detect(raw);
    if (fixed_width && full && raw.size() >= 3 && static_cast<unsigned char>(raw.back()) >= 0x81 &&
        e != Encoding::Gbk && e != Encoding::Big5) {
        // The field may have cut a double-byte character in half. Then the
        // whole field is not valid GBK / Big5 and detect() settles for a poor
        // reading (Shift-JIS halfwidth katakana, Latin-1). Accept the reading
        // without the last byte if, in that encoding, exactly the last byte
        // was the problem.
        const std::string_view cut = raw.substr(0, raw.size() - 1);
        const Encoding ce = text::detect(cut);
        if (is_cjk(ce) && ce != e) {
            constexpr std::string_view kReplacement = "\xEF\xBF\xBD";
            const std::string whole = text::to_utf8(raw, ce);
            if (whole.size() >= 3 && std::string_view(whole).substr(whole.size() - 3) == kReplacement) {
                std::string head = text::to_utf8(cut, ce);
                if (head.find(kReplacement) == std::string::npos) return head;
            }
        }
    }
    if (is_cjk(e)) return text::to_utf8(raw, e);
    return text::to_utf8(raw, Encoding::Latin1);
}

class Id3v1Handler final : public TagLib::ID3v1::StringHandler {
public:
    TagLib::String parse(const ByteVector& data) const override {
        try {
            return to_tl(decode_8bit_field(view(data), true));
        } catch (...) {
            return TagLib::String();
        }
    }
};

class Id3v2Latin1Handler final : public TagLib::ID3v2::Latin1StringHandler {
public:
    TagLib::String parse(const ByteVector& data) const override {
        try {
            return to_tl(decode_8bit_field(view(data), false));
        } catch (...) {
            return TagLib::String();
        }
    }
};

class RiffInfoHandler final : public TagLib::RIFF::Info::StringHandler {
public:
    TagLib::String parse(const ByteVector& data) const override {
        try {
            return to_tl(decode_8bit_field(view(data), false));
        } catch (...) {
            return TagLib::String();
        }
    }
};

// TagLib keeps plain pointers to the handlers in globals. They are allocated
// once and never freed, so a TagLib call racing with static destruction at
// exit can never see a dangling handler.
void install_handlers() {
    static std::once_flag once;
    std::call_once(once, [] {
        static Id3v1Handler* v1 = new (std::nothrow) Id3v1Handler;
        static Id3v2Latin1Handler* v2 = new (std::nothrow) Id3v2Latin1Handler;
        static RiffInfoHandler* riff = new (std::nothrow) RiffInfoHandler;
        if (v1) TagLib::ID3v1::Tag::setStringHandler(v1);
        if (v2) TagLib::ID3v2::Tag::setLatin1StringHandler(v2);
        if (riff) TagLib::RIFF::Info::Tag::setStringHandler(riff);
    });
}

// Title / artist / album: repair mojibake that reached TagLib as "UTF-8" or
// UTF-16 (APE, Xiph, MP4, ID3v2 UTF-16 frames converted by old software),
// collapse control characters to spaces, trim.
std::string clean_field(const TagLib::String& s) {
    if (s.isEmpty()) return {};
    std::string u = s.to8Bit(true);
    if (!text::is_ascii(u)) u = text::repair_latin1_mojibake(u);
    for (char& c : u)
        if (static_cast<unsigned char>(c) < 0x20) c = ' ';
    return text::trim(u);
}

// ---------------------------------------------------------------------------
// Opening files
// ---------------------------------------------------------------------------

struct Opened {
    // Declaration order matters: `ref` points into `stream` and must die first.
    std::unique_ptr<TagLib::FileStream> stream;
    TagLib::FileRef ref;
};

enum class OpenStatus { Ok, IoError, Unsupported };

// Read-only stream: FileRef(FileName) would first try to open for writing,
// which on Windows blocks the decoder from opening the same file meanwhile.
OpenStatus open_file(const std::string& utf8_path, bool audio_properties, Opened& o) {
    install_handlers();
    if (utf8_path.empty()) return OpenStatus::IoError;
    const std::filesystem::path p = paths::to_path(utf8_path);
    o.stream.reset(new (std::nothrow) TagLib::FileStream(TagLib::FileName(p.c_str()), true));
    if (!o.stream || !o.stream->isOpen()) return OpenStatus::IoError;
    o.ref = TagLib::FileRef(o.stream.get(), audio_properties, TagLib::AudioProperties::Average);
    return o.ref.isNull() ? OpenStatus::Unsupported : OpenStatus::Ok;
}

// Format-specific tags of an opened file (any of them may be null).
struct FormatTags {
    TagLib::ID3v2::Tag* id3v2 = nullptr;
    TagLib::Ogg::XiphComment* xiph = nullptr;
    TagLib::FLAC::File* flac = nullptr;
    TagLib::APE::Tag* ape = nullptr;
    TagLib::MP4::Tag* mp4 = nullptr;
    TagLib::ASF::Tag* asf = nullptr;
};

FormatTags format_tags(TagLib::File* f) {
    FormatTags t;
    if (!f) return t;
    if (auto* mpeg = dynamic_cast<TagLib::MPEG::File*>(f)) {
        t.id3v2 = mpeg->ID3v2Tag(false);
        t.ape = mpeg->APETag(false);
    } else if (auto* flac = dynamic_cast<TagLib::FLAC::File*>(f)) {
        t.flac = flac;
        t.xiph = flac->xiphComment(false);
        t.id3v2 = flac->ID3v2Tag(false);
    } else if (auto* mp4 = dynamic_cast<TagLib::MP4::File*>(f)) {
        t.mp4 = mp4->tag();
    } else if (auto* asf = dynamic_cast<TagLib::ASF::File*>(f)) {
        t.asf = asf->tag();
    } else if (auto* ape = dynamic_cast<TagLib::APE::File*>(f)) {
        t.ape = ape->APETag(false);
    } else if (auto* wv = dynamic_cast<TagLib::WavPack::File*>(f)) {
        t.ape = wv->APETag(false);
    } else if (auto* mpc = dynamic_cast<TagLib::MPC::File*>(f)) {
        t.ape = mpc->APETag(false);
    } else if (auto* tta = dynamic_cast<TagLib::TrueAudio::File*>(f)) {
        t.id3v2 = tta->ID3v2Tag(false);
    } else if (auto* wav = dynamic_cast<TagLib::RIFF::WAV::File*>(f)) {
        if (wav->hasID3v2Tag()) t.id3v2 = wav->ID3v2Tag();
    } else if (auto* aiff = dynamic_cast<TagLib::RIFF::AIFF::File*>(f)) {
        if (aiff->hasID3v2Tag()) t.id3v2 = aiff->tag();
    } else {
        t.xiph = dynamic_cast<TagLib::Ogg::XiphComment*>(f->tag());  // Ogg Vorbis / Opus / Speex / FLAC
    }
    return t;
}

// ---------------------------------------------------------------------------
// Album fields: album artist, disc number, year fallback
// ---------------------------------------------------------------------------

// Leading decimal number of "3", " 3/12", "03 of 12"; 0 if none. Clamped.
int leading_number(std::string_view s, int max_value) {
    size_t i = 0;
    while (i < s.size() && (s[i] == ' ' || s[i] == '\t')) ++i;
    long v = 0;
    bool any = false;
    for (; i < s.size() && s[i] >= '0' && s[i] <= '9'; ++i) {
        any = true;
        v = v * 10 + (s[i] - '0');
        if (v > max_value) return 0;
    }
    return any ? int(v) : 0;
}

// Year of a date string: the first run of exactly four digits ("2004",
// "2004-05-01", "05/01/2004"); 0 if none.
int year_of(std::string_view s) {
    for (size_t i = 0; i < s.size();) {
        if (s[i] < '0' || s[i] > '9') {
            ++i;
            continue;
        }
        size_t j = i;
        while (j < s.size() && s[j] >= '0' && s[j] <= '9') ++j;
        if (j - i == 4) {
            const int y = leading_number(s.substr(i, 4), 9999);
            if (y > 0) return y;
        }
        i = j;
    }
    return 0;
}

std::string first_string(const TagLib::StringList& l) {
    for (const TagLib::String& s : l) {
        std::string u = clean_field(s);
        if (!u.empty()) return u;
    }
    return {};
}

struct AlbumFields {
    std::string album_artist;
    std::string disc;  // raw "1/2"
    std::string date;  // raw date, only used when TagLib found no year

    void offer(std::string& dst, std::string v) {
        if (dst.empty() && !v.empty()) dst = std::move(v);
    }
};

void id3v2_album_fields(const TagLib::ID3v2::Tag& tag, AlbumFields& a) {
    const TagLib::ID3v2::FrameListMap& m = tag.frameListMap();
    auto text = [&](const char* id) -> std::string {
        const auto it = m.find(id);
        if (it == m.end()) return {};
        for (const TagLib::ID3v2::Frame* f : it->second) {
            std::string u = clean_field(f->toString());
            if (!u.empty()) return u;
        }
        return {};
    };
    a.offer(a.album_artist, text("TPE2"));
    a.offer(a.disc, text("TPOS"));
    a.offer(a.date, text("TDRC"));
    a.offer(a.date, text("TYER"));
}

void xiph_album_fields(const TagLib::Ogg::XiphComment& x, AlbumFields& a) {
    const TagLib::Ogg::FieldListMap& m = x.fieldListMap();
    auto field = [&](const char* key) -> std::string {
        const auto it = m.find(key);
        return it == m.end() ? std::string() : first_string(it->second);
    };
    a.offer(a.album_artist, field("ALBUMARTIST"));
    a.offer(a.album_artist, field("ALBUM ARTIST"));
    a.offer(a.album_artist, field("ALBUM_ARTIST"));
    a.offer(a.disc, field("DISCNUMBER"));
    a.offer(a.disc, field("DISC"));
    a.offer(a.date, field("DATE"));
    a.offer(a.date, field("YEAR"));
}

void mp4_album_fields(const TagLib::MP4::Tag& t, AlbumFields& a) {
    if (t.contains("aART")) a.offer(a.album_artist, first_string(t.item("aART").toStringList()));
    if (t.contains("disk")) {
        const int d = t.item("disk").toIntPair().first;
        if (d > 0 && d < 1000) a.offer(a.disc, std::to_string(d));
    }
    if (t.contains("\251day")) a.offer(a.date, first_string(t.item("\251day").toStringList()));
}

void ape_album_fields(const TagLib::APE::Tag& t, AlbumFields& a) {
    const TagLib::APE::ItemListMap& m = t.itemListMap();  // upper-case keys
    auto item = [&](const char* key) -> std::string {
        const auto it = m.find(key);
        if (it == m.end() || it->second.type() != TagLib::APE::Item::Text) return {};
        return first_string(it->second.values());
    };
    a.offer(a.album_artist, item("ALBUM ARTIST"));
    a.offer(a.album_artist, item("ALBUMARTIST"));
    a.offer(a.disc, item("DISC"));
    a.offer(a.disc, item("DISCNUMBER"));
    a.offer(a.date, item("YEAR"));
}

void asf_album_fields(TagLib::ASF::Tag& t, AlbumFields& a) {
    auto attr = [&](const char* key) -> std::string {
        if (!t.contains(key)) return {};
        for (const TagLib::ASF::Attribute& at : t.attribute(key)) {
            std::string u;
            if (at.type() == TagLib::ASF::Attribute::UnicodeType) u = clean_field(at.toString());
            else if (at.type() == TagLib::ASF::Attribute::DWordType) u = std::to_string(at.toUInt());
            if (!u.empty()) return u;
        }
        return {};
    };
    a.offer(a.album_artist, attr("WM/AlbumArtist"));
    a.offer(a.disc, attr("WM/PartOfSet"));
    a.offer(a.date, attr("WM/Year"));
}

// Fills album_artist and disc_no (and year when Tag::year() had none).
// ID3v2 wins over APE in MPEG files, like the other fields.
void read_album_fields(TagLib::FileRef& ref, TagResult& r) {
    const FormatTags t = format_tags(ref.file());
    AlbumFields a;
    if (t.id3v2) id3v2_album_fields(*t.id3v2, a);
    if (t.xiph) xiph_album_fields(*t.xiph, a);
    if (t.mp4) mp4_album_fields(*t.mp4, a);
    if (t.ape) ape_album_fields(*t.ape, a);
    if (t.asf) asf_album_fields(*t.asf, a);
    r.album_artist = std::move(a.album_artist);
    r.disc_no = leading_number(a.disc, 999);
    if (r.year <= 0 || r.year > 9999) r.year = year_of(a.date);
}

TagResult read_impl(const std::string& utf8_path, bool* io_error) {
    TagResult r;
    if (io_error) *io_error = false;
    Opened o;
    const OpenStatus st = open_file(utf8_path, true, o);
    if (st != OpenStatus::Ok) {
        if (io_error) *io_error = st == OpenStatus::IoError;
        return r;
    }
    if (TagLib::Tag* t = o.ref.tag()) {
        r.title = clean_field(t->title());
        r.artist = clean_field(t->artist());
        r.album = clean_field(t->album());
        r.track_no = int(std::min<unsigned>(t->track(), 9999u));
        r.year = t->year() <= 9999u ? int(t->year()) : 0;
    }
    // WAV::File::tag() is only the ID3v2 tag (TagLib 1.x); most WAV files
    // carry RIFF INFO instead, so fill the gaps from it.
    if (auto* wav = dynamic_cast<TagLib::RIFF::WAV::File*>(o.ref.file()); wav && wav->hasInfoTag()) {
        if (TagLib::RIFF::Info::Tag* info = wav->InfoTag()) {
            if (r.title.empty()) r.title = clean_field(info->title());
            if (r.artist.empty()) r.artist = clean_field(info->artist());
            if (r.album.empty()) r.album = clean_field(info->album());
            if (r.track_no == 0) r.track_no = int(std::min<unsigned>(info->track(), 9999u));
            if (r.year == 0 && info->year() <= 9999u) r.year = int(info->year());
        }
    }
    read_album_fields(o.ref, r);
    if (TagLib::AudioProperties* ap = o.ref.audioProperties()) {
        r.duration = std::max(0, ap->lengthInMilliseconds()) / 1000.0;
        r.bitrate = std::max(0, ap->bitrate());
        r.sample_rate = std::max(0, ap->sampleRate());
        r.channels = std::max(0, ap->channels());
    }
    r.ok = true;
    return r;
}

// ---------------------------------------------------------------------------
// Cover art
// ---------------------------------------------------------------------------

const char* sniff_image(std::string_view d) {
    using namespace std::string_view_literals;
    if (d.size() >= 3 && d.substr(0, 3) == "\xFF\xD8\xFF"sv) return "image/jpeg";
    if (d.size() >= 8 && d.substr(0, 8) == "\x89PNG\r\n\x1A\n"sv) return "image/png";
    if (d.size() >= 6 && (d.substr(0, 6) == "GIF87a"sv || d.substr(0, 6) == "GIF89a"sv)) return "image/gif";
    if (d.size() >= 26 && d.substr(0, 2) == "BM"sv) return "image/bmp";
    if (d.size() >= 12 && d.substr(0, 4) == "RIFF"sv && d.substr(8, 4) == "WEBP"sv) return "image/webp";
    return nullptr;
}

constexpr int kFrontCover = 3;  // same numbering in ID3v2 APIC, FLAC and ASF pictures
constexpr int kOtherPicture = 0;

// Best embedded picture: front cover, then "other", then any type; the first
// one seen wins within a rank. ByteVector is implicitly shared, so holding
// one costs no copy of the image.
struct CoverPick {
    ByteVector data;
    std::string mime;
    int rank = INT_MAX;

    void offer(const ByteVector& d, int type, const TagLib::String& declared_mime) {
        if (d.isEmpty()) return;
        const int rk = type == kFrontCover ? 0 : type == kOtherPicture ? 1 : 2;
        if (rk >= rank) return;
        std::string m;
        if (const char* sniffed = sniff_image(view(d))) {
            m = sniffed;
        } else {
            // Unknown magic: trust an image/* type (WIC may still decode it);
            // anything else ("-->" = URL link, junk) is not a picture.
            m = lower_ascii(declared_mime.to8Bit(true));
            if (!starts_with(m, "image/") || m.size() <= 6) return;
        }
        data = d;
        mime = std::move(m);
        rank = rk;
    }
    bool take(std::string& bytes, std::string* out_mime) const {
        if (rank == INT_MAX) return false;
        bytes.assign(data.data(), data.size());
        if (out_mime) *out_mime = mime;
        return true;
    }
};

void offer_ape_cover(CoverPick& pick, const TagLib::APE::Tag& ape, const char* key, int type) {
    const TagLib::APE::ItemListMap& items = ape.itemListMap();
    const auto it = items.find(key);
    if (it == items.end() || it->second.type() != TagLib::APE::Item::Binary) return;
    // Binary cover items are "<file name>\0<image bytes>".
    const ByteVector v = it->second.binaryData();
    const int nul = v.find('\0');
    if (nul < 0) return;
    pick.offer(v.mid(static_cast<unsigned>(nul) + 1), type, TagLib::String());
}

bool embedded_cover(const std::string& utf8_path, std::string& bytes, std::string* mime) {
    Opened o;
    if (open_file(utf8_path, false, o) != OpenStatus::Ok) return false;
    const FormatTags t = format_tags(o.ref.file());
    CoverPick pick;
    if (t.id3v2) {
        for (TagLib::ID3v2::Frame* f : t.id3v2->frameList("APIC")) {
            if (auto* apic = dynamic_cast<TagLib::ID3v2::AttachedPictureFrame*>(f))
                pick.offer(apic->picture(), int(apic->type()), apic->mimeType());
        }
    }
    if (t.flac) {
        for (TagLib::FLAC::Picture* p : t.flac->pictureList())
            if (p) pick.offer(p->data(), int(p->type()), p->mimeType());
    }
    if (t.xiph) {
        for (TagLib::FLAC::Picture* p : t.xiph->pictureList())
            if (p) pick.offer(p->data(), int(p->type()), p->mimeType());
    }
    if (t.mp4 && t.mp4->contains("covr")) {
        const TagLib::MP4::CoverArtList covers = t.mp4->item("covr").toCoverArtList();
        for (const TagLib::MP4::CoverArt& c : covers) pick.offer(c.data(), kFrontCover, TagLib::String());
    }
    if (t.ape) {
        offer_ape_cover(pick, *t.ape, "COVER ART (FRONT)", kFrontCover);
        offer_ape_cover(pick, *t.ape, "COVER ART (OTHER)", kOtherPicture);
    }
    if (t.asf && t.asf->contains("WM/Picture")) {
        for (const TagLib::ASF::Attribute& a : t.asf->attribute("WM/Picture")) {
            if (a.type() != TagLib::ASF::Attribute::BytesType) continue;
            const TagLib::ASF::Picture p = a.toPicture();
            if (p.isValid()) pick.offer(p.picture(), int(p.type()), p.mimeType());
        }
    }
    return pick.take(bytes, mime);
}

int image_ext_rank(std::string_view ext_lower) {
    if (ext_lower == ".jpg") return 0;
    if (ext_lower == ".jpeg") return 1;
    if (ext_lower == ".png") return 2;
    if (ext_lower == ".bmp") return 3;
    return -1;
}

// Preference of a folder image by its lower-case stem; -1 = not a cover name.
int cover_name_rank(std::string_view stem) {
    if (stem == "cover") return 0;
    if (stem == "folder") return 1;
    if (stem == "front") return 2;
    if (stem == "album") return 3;
    if (starts_with(stem, "albumart")) {
        // Windows Media Player: AlbumArt_{GUID}_Large.jpg / AlbumArtSmall.jpg.
        if (stem.find("large") != std::string_view::npos) return 4;
        if (stem.find("small") != std::string_view::npos) return 6;
        return 5;
    }
    return -1;
}

bool folder_cover(const std::string& utf8_path, std::string& bytes, std::string* mime) {
    const std::string dir = paths::parent(utf8_path);
    if (dir.empty()) return false;
    const std::vector<std::string> images = paths::list_files(
        dir, false, [](std::string_view p) { return image_ext_rank(paths::extension_lower(p)) >= 0; });
    if (images.empty()) return false;

    struct Cand {
        int name_rank, ext_rank;
        size_t index;
    };
    std::vector<Cand> cands;
    for (size_t i = 0; i < images.size(); ++i) {
        const int nr = cover_name_rank(lower_ascii(paths::stem(images[i])));
        if (nr >= 0) cands.push_back({nr, image_ext_rank(paths::extension_lower(images[i])), i});
    }
    if (cands.empty() && images.size() == 1) cands.push_back({0, 0, 0});
    std::sort(cands.begin(), cands.end(), [](const Cand& a, const Cand& b) {
        if (a.name_rank != b.name_rank) return a.name_rank < b.name_rank;
        if (a.ext_rank != b.ext_rank) return a.ext_rank < b.ext_rank;
        return a.index < b.index;
    });
    for (const Cand& c : cands) {
        if (!paths::read_file(images[c.index], bytes, kMaxFolderImage)) continue;
        if (const char* m = sniff_image(bytes)) {
            if (mime) *mime = m;
            return true;
        }
    }
    bytes.clear();
    return false;
}

// ---------------------------------------------------------------------------
// Lyrics
// ---------------------------------------------------------------------------

bool is_digit(char c) { return c >= '0' && c <= '9'; }

// True if some "[m:ss" time tag occurs in `s`.
bool looks_like_lrc(std::string_view s) {
    for (size_t i = s.find('['); i != std::string_view::npos; i = s.find('[', i + 1)) {
        size_t j = i + 1;
        while (j < s.size() && is_digit(s[j])) ++j;
        if (j > i + 1 && j + 2 < s.size() && s[j] == ':' && is_digit(s[j + 1]) && is_digit(s[j + 2])) return true;
    }
    return false;
}

void append_time_tag(std::string& out, unsigned ms, char open, char close) {
    char buf[32];
    const int n = std::snprintf(buf, sizeof buf, "%c%02u:%02u.%02u%c", open, ms / 60000u, (ms / 1000u) % 60u,
                                (ms % 1000u) / 10u, close);
    if (n > 0) out.append(buf, size_t(n));
}

bool starts_line(const std::string& s) { return !s.empty() && (s[0] == '\n' || s[0] == '\r'); }

// SYLT → LRC. ID3v2 marks a new line with a leading "\n"; writers that time
// whole lines usually omit it. When only some entries start a line, the
// others are syllables and become enhanced-LRC word tags for karaoke.
std::string sylt_to_lrc(const TagLib::ID3v2::SynchronizedLyricsFrame::SynchedTextList& list) {
    std::vector<std::pair<unsigned, std::string>> entries;
    entries.reserve(list.size());
    size_t line_starts = 0;
    for (const auto& e : list) {
        entries.emplace_back(e.time, e.text.to8Bit(true));
        if (entries.size() > 1 && starts_line(entries.back().second)) ++line_starts;
    }
    const bool syllables = line_starts > 0 && line_starts + 1 < entries.size();

    std::string out;
    for (size_t i = 0; i < entries.size(); ++i) {
        std::string& t = entries[i].second;
        const bool new_line = !syllables || i == 0 || starts_line(t);
        size_t skip = 0;
        while (skip < t.size() && (t[skip] == '\n' || t[skip] == '\r')) ++skip;
        t.erase(0, skip);
        for (char& c : t)
            if (c == '\n' || c == '\r') c = ' ';
        if (new_line) {
            if (!out.empty()) out += '\n';
            append_time_tag(out, entries[i].first, '[', ']');
        }
        if (syllables) {
            append_time_tag(out, entries[i].first, '<', '>');
            out += t;
        } else {
            out += text::trim(t);
        }
    }
    return out;
}

std::string id3v2_lyrics(TagLib::ID3v2::Tag& tag) {
    std::string plain;
    for (TagLib::ID3v2::Frame* f : tag.frameList("USLT")) {
        auto* u = dynamic_cast<TagLib::ID3v2::UnsynchronizedLyricsFrame*>(f);
        if (!u || u->text().isEmpty()) continue;
        std::string s = u->text().to8Bit(true);
        if (looks_like_lrc(s)) return s;  // already synced: best possible
        if (plain.empty() && !text::trim(s).empty()) plain = std::move(s);
    }
    // Timed lyrics beat plain text; prefer the "lyrics" content type.
    const TagLib::ID3v2::SynchronizedLyricsFrame* best = nullptr;
    int best_rank = INT_MAX;
    for (TagLib::ID3v2::Frame* f : tag.frameList("SYLT")) {
        auto* s = dynamic_cast<TagLib::ID3v2::SynchronizedLyricsFrame*>(f);
        if (!s || s->timestampFormat() != TagLib::ID3v2::SynchronizedLyricsFrame::AbsoluteMilliseconds) continue;
        if (s->synchedText().isEmpty()) continue;
        int rank;
        switch (s->type()) {
        case TagLib::ID3v2::SynchronizedLyricsFrame::Lyrics: rank = 0; break;
        case TagLib::ID3v2::SynchronizedLyricsFrame::TextTranscription: rank = 1; break;
        case TagLib::ID3v2::SynchronizedLyricsFrame::Other: rank = 2; break;
        default: continue;  // chords, events, URLs, trivia
        }
        if (rank < best_rank) {
            best = s;
            best_rank = rank;
        }
    }
    if (best) {
        std::string lrc = sylt_to_lrc(best->synchedText());
        if (!text::trim(lrc).empty()) return lrc;
    }
    return plain;
}

std::string join_lines(const TagLib::StringList& l) {
    std::string out;
    for (const TagLib::String& s : l) {
        if (s.isEmpty()) continue;
        if (!out.empty()) out += '\n';
        out += s.to8Bit(true);
    }
    return out;
}

std::string xiph_lyrics(const TagLib::Ogg::XiphComment& x) {
    const TagLib::Ogg::FieldListMap& m = x.fieldListMap();
    for (const char* key : {"LYRICS", "UNSYNCEDLYRICS"}) {
        const auto it = m.find(key);
        if (it == m.end()) continue;
        std::string s = join_lines(it->second);
        if (!s.empty()) return s;
    }
    return {};
}

std::string ape_lyrics(const TagLib::APE::Tag& ape) {
    const TagLib::APE::ItemListMap& items = ape.itemListMap();
    const auto it = items.find("LYRICS");
    if (it == items.end() || it->second.type() != TagLib::APE::Item::Text) return {};
    return join_lines(it->second.values());
}

// CRLF / CR → LF, NULs dropped, mojibake repaired, outer whitespace trimmed.
std::string finish_lyrics(const std::string& s) {
    std::string out;
    out.reserve(s.size());
    for (size_t i = 0; i < s.size(); ++i) {
        const char c = s[i];
        if (c == '\r') {
            out += '\n';
            if (i + 1 < s.size() && s[i + 1] == '\n') ++i;
        } else if (c != '\0') {
            out += c;
        }
    }
    if (!text::is_ascii(out)) out = text::repair_latin1_mojibake(out);
    return text::trim(out);
}

// ---------------------------------------------------------------------------
// Cache serialisation
// ---------------------------------------------------------------------------

// Version 2 added album_artist, year and disc_no; version 1 files are ignored
// (their entries lack the album fields, so every file is read once again).
constexpr std::string_view kCacheHeader = "WPTAGCACHE 2";
constexpr size_t kCacheFields = 15;
// Entries for files not seen in this session (deleted, moved, in playlists
// that were removed) pile up as a library changes. Once a cache is this large
// and mostly such entries, save() drops them.
constexpr size_t kCachePruneMin = 20000;

void append_escaped(std::string& out, std::string_view s) {
    for (const char c : s) {
        switch (c) {
        case '\\': out += "\\\\"; break;
        case '\t': out += "\\t"; break;
        case '\n': out += "\\n"; break;
        case '\r': out += "\\r"; break;
        default: out += c; break;
        }
    }
}

bool unescape(std::string_view in, std::string& out) {
    if (in.find('\\') == std::string_view::npos) {
        out.assign(in.data(), in.size());
        return true;
    }
    out.clear();
    out.reserve(in.size());
    for (size_t i = 0; i < in.size(); ++i) {
        const char c = in[i];
        if (c != '\\') {
            out += c;
            continue;
        }
        if (++i >= in.size()) return false;
        switch (in[i]) {
        case '\\': out += '\\'; break;
        case 't': out += '\t'; break;
        case 'n': out += '\n'; break;
        case 'r': out += '\r'; break;
        default: return false;
        }
    }
    return true;
}

template <class T>
void append_int(std::string& out, T v) {
    char buf[24];
    const auto res = std::to_chars(buf, buf + sizeof buf, v);
    out.append(buf, size_t(res.ptr - buf));
}

template <class T>
bool parse_int(std::string_view s, T& v) {
    if (s.empty()) return false;
    const auto res = std::from_chars(s.data(), s.data() + s.size(), v);
    return res.ec == std::errc() && res.ptr == s.data() + s.size();
}

int64_t duration_ms(double seconds) {
    if (!(seconds > 0) || seconds > 1e9) return 0;  // also rejects NaN
    return int64_t(std::llround(seconds * 1000.0));
}

bool same_result(const TagResult& a, const TagResult& b) {
    return a.ok == b.ok && a.title == b.title && a.artist == b.artist && a.album == b.album &&
           a.track_no == b.track_no && duration_ms(a.duration) == duration_ms(b.duration) && a.bitrate == b.bitrate &&
           a.sample_rate == b.sample_rate && a.channels == b.channels && a.album_artist == b.album_artist &&
           a.year == b.year && a.disc_no == b.disc_no;
}

}  // namespace

// ---------------------------------------------------------------------------
// Public reading API
// ---------------------------------------------------------------------------

TagResult read(const std::string& utf8_path) {
    try {
        return read_impl(utf8_path, nullptr);
    } catch (...) {
        return TagResult{};
    }
}

bool read_cover(const std::string& utf8_path, std::string& bytes, std::string* mime) {
    bytes.clear();
    if (mime) mime->clear();
    try {
        if (embedded_cover(utf8_path, bytes, mime)) return true;
        bytes.clear();
        if (mime) mime->clear();
        return folder_cover(utf8_path, bytes, mime);
    } catch (...) {
        bytes.clear();
        if (mime) mime->clear();
        return false;
    }
}

std::string read_embedded_lyrics(const std::string& utf8_path) {
    try {
        Opened o;
        if (open_file(utf8_path, false, o) != OpenStatus::Ok) return {};
        const FormatTags t = format_tags(o.ref.file());
        std::string s;
        if (t.id3v2) s = id3v2_lyrics(*t.id3v2);
        if (s.empty() && t.xiph) s = xiph_lyrics(*t.xiph);
        if (s.empty() && t.mp4) {
            const TagLib::String key("\251lyr", TagLib::String::Latin1);
            if (t.mp4->contains(key)) s = join_lines(t.mp4->item(key).toStringList());
        }
        if (s.empty() && t.ape) s = ape_lyrics(*t.ape);
        if (s.empty() && t.asf && t.asf->contains("WM/Lyrics")) {
            for (const TagLib::ASF::Attribute& a : t.asf->attribute("WM/Lyrics")) {
                if (a.type() != TagLib::ASF::Attribute::UnicodeType) continue;
                s = a.toString().to8Bit(true);
                if (!s.empty()) break;
            }
        }
        return s.empty() ? std::string() : finish_lyrics(s);
    } catch (...) {
        return {};
    }
}

// ---------------------------------------------------------------------------
// TagCache
// ---------------------------------------------------------------------------

struct TagCache::Impl {
    struct Entry {
        int64_t size = 0;
        int64_t mtime = 0;
        TagResult r;
        mutable bool used = false;  // looked up or stored in this session
    };
    mutable std::mutex mu;
    std::unordered_map<std::string, Entry> map;
    std::string file;
    uint64_t gen = 0;        // bumped by every change
    uint64_t saved_gen = 0;  // `gen` as of the last successful load/save

    // One record: path size mtime ok title artist album track duration_ms
    // bitrate sample_rate channels album_artist year disc_no, tab-separated,
    // \-escaped.
    static bool parse_record(std::string_view line, std::string& path, Entry& e) {
        std::string_view f[kCacheFields];
        size_t n = 0, start = 0;
        for (;;) {
            const size_t tab = line.find('\t', start);
            if (n == kCacheFields) return false;
            f[n++] = line.substr(start, tab == std::string_view::npos ? std::string_view::npos : tab - start);
            if (tab == std::string_view::npos) break;
            start = tab + 1;
        }
        if (n != kCacheFields) return false;
        int ok = 0;
        int64_t dur = 0;
        if (!unescape(f[0], path) || path.empty() || !text::is_valid_utf8(path)) return false;
        if (!parse_int(f[1], e.size) || e.size < 0 || !parse_int(f[2], e.mtime)) return false;
        if (!parse_int(f[3], ok) || (ok != 0 && ok != 1)) return false;
        e.r.ok = ok == 1;
        if (!unescape(f[4], e.r.title) || !unescape(f[5], e.r.artist) || !unescape(f[6], e.r.album)) return false;
        if (!text::is_valid_utf8(e.r.title) || !text::is_valid_utf8(e.r.artist) || !text::is_valid_utf8(e.r.album))
            return false;
        if (!parse_int(f[7], e.r.track_no) || !parse_int(f[8], dur) || !parse_int(f[9], e.r.bitrate) ||
            !parse_int(f[10], e.r.sample_rate) || !parse_int(f[11], e.r.channels))
            return false;
        if (e.r.track_no < 0 || dur < 0 || e.r.bitrate < 0 || e.r.sample_rate < 0 || e.r.channels < 0) return false;
        if (!unescape(f[12], e.r.album_artist) || !text::is_valid_utf8(e.r.album_artist)) return false;
        if (!parse_int(f[13], e.r.year) || !parse_int(f[14], e.r.disc_no) || e.r.year < 0 || e.r.disc_no < 0)
            return false;
        e.r.duration = double(dur) / 1000.0;
        return true;
    }

    static void append_record(std::string& out, const std::string& path, const Entry& e) {
        append_escaped(out, path);
        out += '\t';
        append_int(out, e.size);
        out += '\t';
        append_int(out, e.mtime);
        out += '\t';
        out += e.r.ok ? '1' : '0';
        out += '\t';
        append_escaped(out, e.r.title);
        out += '\t';
        append_escaped(out, e.r.artist);
        out += '\t';
        append_escaped(out, e.r.album);
        out += '\t';
        append_int(out, std::max(0, e.r.track_no));
        out += '\t';
        append_int(out, duration_ms(e.r.duration));
        out += '\t';
        append_int(out, std::max(0, e.r.bitrate));
        out += '\t';
        append_int(out, std::max(0, e.r.sample_rate));
        out += '\t';
        append_int(out, std::max(0, e.r.channels));
        out += '\t';
        append_escaped(out, e.r.album_artist);
        out += '\t';
        append_int(out, std::max(0, e.r.year));
        out += '\t';
        append_int(out, std::max(0, e.r.disc_no));
        out += '\n';
    }
};

TagCache::TagCache() : impl_(new (std::nothrow) Impl) {}
TagCache::~TagCache() = default;

bool TagCache::load(const std::string& utf8_file) {
    if (!impl_) return false;
    try {
        {
            std::lock_guard<std::mutex> lk(impl_->mu);
            impl_->file = utf8_file;
        }
        std::string data;
        if (!paths::read_file(utf8_file, data)) return false;
        std::string_view all(data);
        size_t eol = all.find('\n');
        std::string_view header = all.substr(0, eol);
        if (!header.empty() && header.back() == '\r') header.remove_suffix(1);
        if (header != kCacheHeader) return false;  // other version or not ours: start over

        std::lock_guard<std::mutex> lk(impl_->mu);
        const bool was_clean = impl_->gen == impl_->saved_gen;
        std::string path;
        Impl::Entry e;
        while (eol != std::string_view::npos) {
            const size_t start = eol + 1;
            eol = all.find('\n', start);
            // A last line without '\n' was cut short by a crash: skip it.
            if (eol == std::string_view::npos) break;
            std::string_view line = all.substr(start, eol - start);
            if (!line.empty() && line.back() == '\r') line.remove_suffix(1);
            e = Impl::Entry{};
            if (!Impl::parse_record(line, path, e)) continue;
            // Entries stored before load() are newer than the file's.
            impl_->map.try_emplace(std::move(path), std::move(e));
            path.clear();
        }
        if (was_clean) impl_->saved_gen = impl_->gen;
        return true;
    } catch (...) {
        return false;
    }
}

bool TagCache::save() {
    if (!impl_) return false;
    try {
        std::string data, file;
        uint64_t gen;
        {
            std::lock_guard<std::mutex> lk(impl_->mu);
            if (impl_->file.empty()) return false;
            if (impl_->gen == impl_->saved_gen) return true;
            auto& map = impl_->map;
            if (map.size() > kCachePruneMin) {
                const auto is_used = [](const auto& kv) { return kv.second.used; };
                if (size_t(std::count_if(map.begin(), map.end(), is_used)) < map.size() / 2) {
                    for (auto it = map.begin(); it != map.end();) it = is_used(*it) ? std::next(it) : map.erase(it);
                }
            }
            gen = impl_->gen;
            file = impl_->file;
            data.reserve(kCacheHeader.size() + 1 + impl_->map.size() * 160);
            data.append(kCacheHeader.data(), kCacheHeader.size());
            data += '\n';
            for (const auto& kv : impl_->map) Impl::append_record(data, kv.first, kv.second);
        }
        if (!paths::write_file_atomic(file, data)) return false;
        std::lock_guard<std::mutex> lk(impl_->mu);
        if (impl_->file == file) impl_->saved_gen = gen;
        return true;
    } catch (...) {
        return false;
    }
}

bool TagCache::lookup(const std::string& path, int64_t size, int64_t mtime, TagResult& out) const {
    if (!impl_) return false;
    try {
        std::lock_guard<std::mutex> lk(impl_->mu);
        const auto it = impl_->map.find(path);
        if (it == impl_->map.end() || it->second.size != size || it->second.mtime != mtime) return false;
        it->second.used = true;
        out = it->second.r;
        return true;
    } catch (...) {
        return false;
    }
}

void TagCache::store(const std::string& path, int64_t size, int64_t mtime, const TagResult& r) {
    if (!impl_ || path.empty()) return;
    try {
        std::lock_guard<std::mutex> lk(impl_->mu);
        Impl::Entry& e = impl_->map[path];
        e.used = true;
        if (e.size == size && e.mtime == mtime && same_result(e.r, r)) return;
        e.size = size;
        e.mtime = mtime;
        e.r = r;
        ++impl_->gen;
    } catch (...) {
    }
}

size_t TagCache::size() const {
    if (!impl_) return 0;
    std::lock_guard<std::mutex> lk(impl_->mu);
    return impl_->map.size();
}

// ---------------------------------------------------------------------------
// TagLoader
// ---------------------------------------------------------------------------

struct TagLoader::Impl {
    struct Pending {
        std::string path;
        uint64_t seq = 0;
    };
    // Queue entries are invalidated lazily: an entry is live only while the
    // job map holds the same id with the same sequence number. prioritize()
    // and cancel() therefore never search the queue.
    struct QEntry {
        uint64_t id;
        uint64_t seq;
    };

    TagCache* cache = nullptr;
    mutable std::mutex mu;
    std::condition_variable cv;
    std::unordered_map<uint64_t, Pending> jobs;
    std::deque<QEntry> queue;
    uint64_t next_seq = 1;
    std::vector<Result> results;
    std::function<void()> notify;
    bool notified = false;  // notify fired, take_results() not called since
    bool stop = false;
    bool busy = false;  // a job is being processed outside the lock
    uint64_t busy_id = 0;
    bool busy_cancelled = false;
    std::thread worker;

    bool live(const QEntry& e) const {
        const auto it = jobs.find(e.id);
        return it != jobs.end() && it->second.seq == e.seq;
    }

    // Drops stale queue entries once they dominate (frequent prioritize()
    // while scrolling would otherwise grow the queue without bound).
    void compact_locked() {
        if (queue.size() <= 2 * jobs.size() + 1024) return;
        std::deque<QEntry> q;
        for (const QEntry& e : queue)
            if (live(e)) q.push_back(e);
        queue.swap(q);
    }

    void start_locked() {
        if (worker.joinable() || stop) return;
        try {
            worker = std::thread([this] { run(); });
        } catch (...) {
            // No thread now; the next enqueue() tries again.
        }
    }

    void process(Result& res) {
        try {
            int64_t size = 0, mtime = 0;
            if (!paths::file_stat(res.path, size, mtime)) {
                res.missing = true;
                return;
            }
            if (cache && cache->lookup(res.path, size, mtime, res.tags)) return;
            bool io_error = false;
            res.tags = read_impl(res.path, &io_error);
            // A file that could not be opened (locked, permissions) may work
            // next time; only remember files TagLib actually saw.
            if (cache && !io_error) cache->store(res.path, size, mtime, res.tags);
        } catch (...) {
            res.tags = TagResult{};
        }
    }

    void run() {
#ifdef _WIN32
        // Low CPU, I/O and memory priority for this thread.
        SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
#endif
        std::unique_lock<std::mutex> lk(mu);
        for (;;) {
            try {
                cv.wait(lk, [this] { return stop || !jobs.empty(); });
                if (stop) return;
                Result res{};
                bool found = false;
                while (!queue.empty()) {
                    const QEntry e = queue.front();
                    queue.pop_front();
                    const auto it = jobs.find(e.id);
                    if (it == jobs.end() || it->second.seq != e.seq) continue;
                    res.id = e.id;
                    res.path = std::move(it->second.path);
                    jobs.erase(it);
                    found = true;
                    break;
                }
                if (!found) {
                    // Cannot happen while the queue invariant holds; never spin.
                    jobs.clear();
                    continue;
                }
                busy = true;
                busy_id = res.id;
                busy_cancelled = false;
                lk.unlock();
                process(res);
                lk.lock();
                busy = false;
                if (stop) return;
                if (busy_cancelled) continue;
                results.push_back(std::move(res));
                if (!notified && notify) {
                    notified = true;
                    std::function<void()> fn = notify;
                    lk.unlock();
                    fn();
                    lk.lock();
                }
            } catch (...) {
                if (!lk.owns_lock()) lk.lock();
                busy = false;
            }
        }
    }
};

TagLoader::TagLoader(TagCache* cache) : impl_(new (std::nothrow) Impl) {
    if (impl_) impl_->cache = cache;
}

TagLoader::~TagLoader() {
    if (!impl_) return;
    {
        std::lock_guard<std::mutex> lk(impl_->mu);
        impl_->stop = true;
    }
    impl_->cv.notify_all();
    if (!impl_->worker.joinable()) return;
    if (impl_->worker.get_id() == std::this_thread::get_id()) {
        // Destroyed from inside the notify callback: the worker cannot join
        // itself. Let it finish on its own; it only touches Impl, which is
        // deliberately leaked for that reason.
        impl_->worker.detach();
        (void)impl_.release();
        return;
    }
    impl_->worker.join();
}

void TagLoader::set_notify(std::function<void()> fn) {
    if (!impl_) return;
    std::lock_guard<std::mutex> lk(impl_->mu);
    impl_->notify = std::move(fn);
}

void TagLoader::enqueue(std::vector<Job> jobs) {
    if (!impl_ || jobs.empty()) return;
    {
        std::lock_guard<std::mutex> lk(impl_->mu);
        try {
            impl_->jobs.reserve(impl_->jobs.size() + jobs.size());
            for (Job& j : jobs) {
                const auto [it, inserted] = impl_->jobs.try_emplace(j.id);
                if (inserted) {
                    try {
                        impl_->queue.push_back({j.id, impl_->next_seq});
                    } catch (...) {
                        impl_->jobs.erase(it);
                        throw;
                    }
                    it->second.seq = impl_->next_seq++;
                }
                // Re-enqueueing a pending id keeps its place, takes the new path.
                it->second.path = std::move(j.path);
            }
        } catch (...) {
        }
        impl_->start_locked();
    }
    impl_->cv.notify_one();
}

void TagLoader::prioritize(const std::vector<uint64_t>& ids) {
    if (!impl_ || ids.empty()) return;
    std::lock_guard<std::mutex> lk(impl_->mu);
    try {
        // Walk backwards so ids[0] ends up first.
        for (auto it = ids.rbegin(); it != ids.rend(); ++it) {
            const auto j = impl_->jobs.find(*it);
            if (j == impl_->jobs.end()) continue;
            impl_->queue.push_front({*it, impl_->next_seq});
            j->second.seq = impl_->next_seq++;
        }
        impl_->compact_locked();
    } catch (...) {
    }
}

void TagLoader::cancel(const std::vector<uint64_t>& ids) {
    if (!impl_ || ids.empty()) return;
    std::lock_guard<std::mutex> lk(impl_->mu);
    try {
        for (const uint64_t id : ids) {
            impl_->jobs.erase(id);
            if (impl_->busy && impl_->busy_id == id) impl_->busy_cancelled = true;
        }
        // Results not yet taken for these ids are dropped too, so after
        // cancel() returns no result for them is ever delivered.
        auto& res = impl_->results;
        if (!res.empty()) {
            if (ids.size() <= 16) {
                res.erase(std::remove_if(res.begin(), res.end(),
                                         [&](const Result& r) { return std::find(ids.begin(), ids.end(), r.id) != ids.end(); }),
                          res.end());
            } else {
                const std::unordered_set<uint64_t> set(ids.begin(), ids.end());
                res.erase(std::remove_if(res.begin(), res.end(), [&](const Result& r) { return set.count(r.id) != 0; }),
                          res.end());
            }
        }
        impl_->compact_locked();
    } catch (...) {
    }
}

void TagLoader::cancel_all() {
    if (!impl_) return;
    std::lock_guard<std::mutex> lk(impl_->mu);
    impl_->jobs.clear();
    impl_->queue.clear();
    impl_->results.clear();
    if (impl_->busy) impl_->busy_cancelled = true;
}

std::vector<TagLoader::Result> TagLoader::take_results() {
    std::vector<Result> out;
    if (!impl_) return out;
    std::lock_guard<std::mutex> lk(impl_->mu);
    out.swap(impl_->results);
    impl_->notified = false;
    return out;
}

size_t TagLoader::pending() const {
    if (!impl_) return 0;
    std::lock_guard<std::mutex> lk(impl_->mu);
    return impl_->jobs.size() + ((impl_->busy && !impl_->busy_cancelled) ? 1 : 0);
}

}  // namespace wp::tags
