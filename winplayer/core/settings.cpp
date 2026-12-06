#include "settings.h"

#include "paths.h"

#include <cerrno>
#include <charconv>
#include <climits>
#include <cstdio>
#include <cstdlib>

namespace wp {
namespace {

bool is_space(char c) { return c == ' ' || c == '\t' || c == '\v' || c == '\f'; }

std::string_view trim_view(std::string_view s) {
    while (!s.empty() && is_space(s.front())) s.remove_prefix(1);
    while (!s.empty() && is_space(s.back())) s.remove_suffix(1);
    return s;
}

// Keys are stored trimmed and must survive a save/load round trip.
bool valid_key(std::string_view k) {
    if (k.empty() || k.front() == '#' || is_space(k.front()) || is_space(k.back())) return false;
    for (const char c : k)
        if (c == '=' || c == '\n' || c == '\r' || c == '\0') return false;
    return true;
}

void unescape_into(std::string_view v, std::string& out) {
    out.clear();
    out.reserve(v.size());
    for (size_t i = 0; i < v.size(); ++i) {
        const char c = v[i];
        if (c != '\\' || i + 1 == v.size()) {
            out.push_back(c);
            continue;
        }
        const char e = v[i + 1];
        if (e == '\\') out.push_back('\\');
        else if (e == 'n') out.push_back('\n');
        else if (e == 'r') out.push_back('\r');
        else {
            out.push_back(c);  // unknown escape: keep both characters
            continue;
        }
        ++i;
    }
}

void append_escaped(std::string& out, std::string_view v) {
    for (const char c : v) {
        if (c == '\\') out += "\\\\";
        else if (c == '\n') out += "\\n";
        else if (c == '\r') out += "\\r";
        else out.push_back(c);
    }
}

bool ieq(std::string_view a, const char* b) {
    size_t i = 0;
    for (; i < a.size() && b[i]; ++i) {
        char c = a[i];
        if (c >= 'A' && c <= 'Z') c = char(c + 32);
        if (c != b[i]) return false;
    }
    return i == a.size() && !b[i];
}

}  // namespace

bool Settings::load(const std::string& utf8_file) {
    file_ = utf8_file;
    values_.clear();
    dirty_ = false;

    std::string data;
    if (!paths::read_file(utf8_file, data)) return !paths::exists(utf8_file);

    std::string_view rest(data);
    if (rest.size() >= 3 && rest.compare(0, 3, "\xEF\xBB\xBF") == 0) rest.remove_prefix(3);
    std::string value;
    while (!rest.empty()) {
        const size_t nl = rest.find('\n');
        std::string_view line = rest.substr(0, nl);
        rest.remove_prefix(nl == std::string_view::npos ? rest.size() : nl + 1);
        if (!line.empty() && line.back() == '\r') line.remove_suffix(1);

        const std::string_view t = trim_view(line);
        if (t.empty() || t.front() == '#') continue;
        const size_t eq = line.find('=');
        if (eq == std::string_view::npos) continue;
        const std::string_view key = trim_view(line.substr(0, eq));
        if (!valid_key(key)) continue;
        unescape_into(line.substr(eq + 1), value);
        values_.insert_or_assign(std::string(key), value);
    }
    return true;
}

bool Settings::save() {
    if (!dirty_) return true;
    if (file_.empty()) return false;
    return save_as(file_);
}

bool Settings::save_as(const std::string& utf8_file) {
    if (utf8_file.empty()) return false;
    std::string out;
    size_t size = 0;
    for (const auto& [k, v] : values_) size += k.size() + v.size() + 2;
    out.reserve(size + size / 16);
    for (const auto& [k, v] : values_) {
        out += k;
        out.push_back('=');
        append_escaped(out, v);
        out.push_back('\n');
    }
    if (!paths::write_file_atomic(utf8_file, out)) return false;
    file_ = utf8_file;
    dirty_ = false;
    return true;
}

bool Settings::has(std::string_view key) const { return values_.find(key) != values_.end(); }

std::string Settings::get(std::string_view key, std::string_view def) const {
    const auto it = values_.find(key);
    return it != values_.end() ? it->second : std::string(def);
}

int Settings::get_int(std::string_view key, int def) const {
    const auto it = values_.find(key);
    if (it == values_.end()) return def;
    std::string_view s = trim_view(it->second);
    if (!s.empty() && s.front() == '+') s.remove_prefix(1);
    long long v = 0;
    const auto r = std::from_chars(s.data(), s.data() + s.size(), v);
    if (r.ec != std::errc() || r.ptr != s.data() + s.size() || s.empty() || v < INT_MIN || v > INT_MAX) return def;
    return int(v);
}

double Settings::get_double(std::string_view key, double def) const {
    const auto it = values_.find(key);
    if (it == values_.end()) return def;
    std::string_view s = trim_view(it->second);
    if (!s.empty() && s.front() == '+') s.remove_prefix(1);
    if (s.empty()) return def;
    double v = 0;
    const auto r = std::from_chars(s.data(), s.data() + s.size(), v);
    if (r.ec != std::errc() || r.ptr != s.data() + s.size()) return def;
    return v;
}

bool Settings::get_bool(std::string_view key, bool def) const {
    const auto it = values_.find(key);
    if (it == values_.end()) return def;
    const std::string_view s = trim_view(it->second);
    if (s == "1" || ieq(s, "true") || ieq(s, "yes") || ieq(s, "on")) return true;
    if (s == "0" || ieq(s, "false") || ieq(s, "no") || ieq(s, "off")) return false;
    return def;
}

void Settings::set(std::string_view key, std::string_view value) {
    if (!valid_key(key)) return;
    const auto it = values_.find(key);
    if (it != values_.end()) {
        if (it->second == value) return;
        it->second.assign(value.data(), value.size());
    } else {
        values_.emplace(std::string(key), std::string(value));
    }
    dirty_ = true;
}

void Settings::set_int(std::string_view key, int v) {
    char buf[16];
    const auto r = std::to_chars(buf, buf + sizeof buf, v);
    set(key, std::string_view(buf, size_t(r.ptr - buf)));
}

void Settings::set_double(std::string_view key, double v) {
    // Shortest representation that reads back to the same double, independent
    // of the C locale's decimal separator.
    char buf[32];
    const auto r = std::to_chars(buf, buf + sizeof buf, v);
    if (r.ec != std::errc()) return;
    set(key, std::string_view(buf, size_t(r.ptr - buf)));
}

void Settings::set_bool(std::string_view key, bool v) { set(key, v ? "1" : "0"); }

void Settings::remove(std::string_view key) {
    const auto it = values_.find(key);
    if (it == values_.end()) return;
    values_.erase(it);
    dirty_ = true;
}

void Settings::remove_prefix(std::string_view prefix) {
    auto it = values_.lower_bound(prefix);
    while (it != values_.end() && std::string_view(it->first).substr(0, prefix.size()) == prefix) {
        it = values_.erase(it);
        dirty_ = true;
    }
}

std::vector<std::string> Settings::keys_with_prefix(std::string_view prefix) const {
    std::vector<std::string> out;
    for (auto it = values_.lower_bound(prefix);
         it != values_.end() && std::string_view(it->first).substr(0, prefix.size()) == prefix; ++it)
        out.push_back(it->first);
    return out;
}

}  // namespace wp
