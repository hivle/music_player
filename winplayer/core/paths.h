#pragma once
// UTF-8 path helpers. Never construct std::filesystem::path from a UTF-8
// std::string directly: on Windows that goes through the ANSI code page.

#include <cstdint>
#include <filesystem>
#include <functional>
#include <string>
#include <string_view>
#include <vector>

namespace wp::paths {

std::filesystem::path to_path(std::string_view utf8);
std::string to_utf8(const std::filesystem::path& p);

// Per-user data directory, created if missing.
// Windows: %APPDATA%\WinPlayer. Linux: $XDG_CONFIG_HOME/winplayer or
// ~/.config/winplayer. The environment variable WP_DATA_DIR overrides both
// (used by tests and portable mode).
std::string app_data_dir();
// Directory containing the running executable.
std::string exe_dir();

bool exists(std::string_view path);
bool is_dir(std::string_view path);
bool is_file(std::string_view path);
std::string parent(std::string_view path);
std::string filename(std::string_view path);        // "a/b/c.mp3" -> "c.mp3"
std::string stem(std::string_view path);            // -> "c"
std::string extension_lower(std::string_view path); // -> ".mp3" ("" if none)
std::string join(std::string_view dir, std::string_view name);
// Absolute + lexically normalised (does not resolve symlinks, never throws).
std::string absolute(std::string_view path);
// `path` relative to `base_dir` if it lies inside it (same drive on Windows),
// using the native separator; empty string otherwise.
std::string relative_to(std::string_view path, std::string_view base_dir);
// Case-insensitive (ASCII) path equality after normalisation on Windows,
// exact on Linux.
bool same_path(std::string_view a, std::string_view b);

bool read_file(std::string_view path, std::string& out, size_t max_bytes = 64u << 20);
// Write to "<path>.tmp" then atomically replace `path`.
bool write_file_atomic(std::string_view path, std::string_view data);
bool file_stat(std::string_view path, int64_t& size, int64_t& mtime);
bool create_dirs(std::string_view dir);

// Recursively list regular files under `dir` (symlink loops avoided,
// permission errors skipped), keeping those for which `keep(path)` is true.
// Results are UTF-8 absolute paths, naturally sorted per directory, with a
// directory's files before its sub-directories.
std::vector<std::string> list_files(std::string_view dir, bool recursive,
                                    const std::function<bool(std::string_view)>& keep);

}  // namespace wp::paths
