#pragma once
// Tiny persistent key/value store. File format: UTF-8 text, one `key=value`
// per line, keys sorted on save, `#` comments ignored. Values escape `\`,
// newline and CR as `\\`, `\n`, `\r`. Keys use dotted names, e.g.
// "window.main.x", "eq.gain.3", "lyrics.offset.<hash>".

#include <string>
#include <string_view>
#include <vector>
#include <map>

namespace wp {

class Settings {
public:
    bool load(const std::string& utf8_file);  // missing file = empty store, returns true
    bool save();                              // atomic write to the loaded file; no-op if not dirty
    bool save_as(const std::string& utf8_file);
    const std::string& file() const { return file_; }

    bool has(std::string_view key) const;
    std::string get(std::string_view key, std::string_view def = {}) const;
    int get_int(std::string_view key, int def = 0) const;
    double get_double(std::string_view key, double def = 0) const;
    bool get_bool(std::string_view key, bool def = false) const;

    void set(std::string_view key, std::string_view value);
    void set_int(std::string_view key, int v);
    void set_double(std::string_view key, double v);
    void set_bool(std::string_view key, bool v);
    void remove(std::string_view key);
    void remove_prefix(std::string_view prefix);
    std::vector<std::string> keys_with_prefix(std::string_view prefix) const;

    bool dirty() const { return dirty_; }

private:
    std::string file_;
    std::map<std::string, std::string, std::less<>> values_;
    bool dirty_ = false;
};

}  // namespace wp
