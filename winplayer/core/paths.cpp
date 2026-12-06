#include "paths.h"

#include "text.h"

#include <algorithm>
#include <climits>
#include <cstdlib>
#include <system_error>

#ifdef _WIN32
#include <windows.h>
#include <shlobj.h>
#else
#include <cerrno>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>
#endif

namespace fs = std::filesystem;

namespace wp::paths {
namespace {

#ifdef _WIN32

// FOLDERID_RoamingAppData, defined locally so the core library does not need
// uuid.lib for one GUID.
constexpr GUID kFolderRoamingAppData = {0x3EB685DB, 0x65F9, 0x4CF6, {0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D}};

std::wstring wide_path(std::string_view utf8) { return to_path(utf8).native(); }

DWORD attributes(std::string_view path) {
    if (path.empty()) return INVALID_FILE_ATTRIBUTES;
    return GetFileAttributesW(wide_path(path).c_str());
}

// Unix time (seconds) from a FILETIME (100 ns ticks since 1601).
int64_t unix_seconds(const FILETIME& ft) {
    const int64_t ticks = (int64_t(ft.dwHighDateTime) << 32) | ft.dwLowDateTime;
    const int64_t secs = ticks / 10000000;
    return secs - 11644473600LL;
}

// NTFS compares names with an ordinal, case-insensitive (upcase table) rule.
bool equal_ignore_case(const std::wstring& a, const std::wstring& b) {
    if (a.size() > INT_MAX || b.size() > INT_MAX) return false;
    return CompareStringOrdinal(a.data(), int(a.size()), b.data(), int(b.size()), TRUE) == CSTR_EQUAL;
}

#endif

bool component_equal(const fs::path& a, const fs::path& b) {
#ifdef _WIN32
    return equal_ignore_case(a.native(), b.native());
#else
    return a.native() == b.native();
#endif
}

// Natural order for names within one directory; byte order breaks ties so the
// result is deterministic ("a.mp3" vs "A.mp3" on case-sensitive systems).
bool name_less(const std::string& a, const std::string& b) {
    const int c = text::natural_compare(a, b);
    return c != 0 ? c < 0 : a < b;
}

struct Entry {
    std::string name;  // UTF-8
    fs::path path;     // only filled for sub-directories
};

void sort_entries(std::vector<Entry>& v) {
    std::sort(v.begin(), v.end(), [](const Entry& a, const Entry& b) { return name_less(a.name, b.name); });
}

// Lists one directory: regular files (symlinks to files included) and, if
// wanted, real sub-directories (symlinks / junctions to directories skipped so
// a link back up the tree cannot loop).
void scan_dir(const fs::path& dir, bool want_dirs, std::vector<Entry>& files, std::vector<Entry>& dirs) {
#ifdef _WIN32
    std::wstring pattern = dir.native();
    if (!pattern.empty() && pattern.back() != L'\\' && pattern.back() != L'/') pattern += L'\\';
    pattern += L'*';
    WIN32_FIND_DATAW fd;
    HANDLE h = FindFirstFileExW(pattern.c_str(), FindExInfoBasic, &fd, FindExSearchNameMatch, nullptr,
                                FIND_FIRST_EX_LARGE_FETCH);
    if (h == INVALID_HANDLE_VALUE) return;
    do {
        const wchar_t* n = fd.cFileName;
        if (n[0] == L'.' && (n[1] == 0 || (n[1] == L'.' && n[2] == 0))) continue;
        const DWORD a = fd.dwFileAttributes;
        if (a & FILE_ATTRIBUTE_DIRECTORY) {
            if (want_dirs && !(a & FILE_ATTRIBUTE_REPARSE_POINT)) dirs.push_back({text::narrow(n), dir / n});
        } else if (!(a & FILE_ATTRIBUTE_DEVICE)) {
            files.push_back({text::narrow(n), {}});
        }
    } while (FindNextFileW(h, &fd));
    FindClose(h);
#else
    std::error_code ec;
    fs::directory_iterator it(dir, fs::directory_options::skip_permission_denied, ec);
    const fs::directory_iterator end;
    for (; !ec && it != end; it.increment(ec)) {
        const fs::directory_entry& e = *it;
        std::error_code ec2;
        fs::file_type t = e.symlink_status(ec2).type();  // usually cached from readdir
        if (ec2) continue;
        if (t == fs::file_type::symlink) {
            t = e.status(ec2).type();
            if (ec2 || t != fs::file_type::regular) continue;  // dangling, or a link to a directory
        }
        if (t == fs::file_type::regular) files.push_back({e.path().filename().native(), {}});
        else if (t == fs::file_type::directory && want_dirs) dirs.push_back({e.path().filename().native(), e.path()});
    }
#endif
}

}  // namespace

fs::path to_path(std::string_view utf8) {
#ifdef _WIN32
    // Same result as fs::u8path for valid UTF-8, but never throws on invalid
    // input (ill-formed sequences become U+FFFD).
    return fs::path(text::widen(utf8));
#else
    return fs::path(std::string(utf8));
#endif
}

std::string to_utf8(const fs::path& p) {
#ifdef _WIN32
    return text::narrow(p.native());
#else
    return p.native();
#endif
}

std::string app_data_dir() {
    try {
        fs::path dir;
#ifdef _WIN32
        if (const wchar_t* env = _wgetenv(L"WP_DATA_DIR"); env && *env) {
            dir = fs::path(env);
        } else {
            PWSTR known = nullptr;
            if (SUCCEEDED(SHGetKnownFolderPath(kFolderRoamingAppData, KF_FLAG_CREATE, nullptr, &known)) && known)
                dir = fs::path(known) / L"WinPlayer";
            CoTaskMemFree(known);
            if (dir.empty()) {
                if (const wchar_t* ad = _wgetenv(L"APPDATA"); ad && *ad) dir = fs::path(ad) / L"WinPlayer";
            }
            if (dir.empty()) dir = to_path(exe_dir()) / L"WinPlayerData";
        }
        dir.make_preferred();
#else
        if (const char* env = std::getenv("WP_DATA_DIR"); env && *env) {
            dir = env;
        } else if (const char* xdg = std::getenv("XDG_CONFIG_HOME"); xdg && *xdg == '/') {
            dir = fs::path(xdg) / "winplayer";
        } else if (const char* home = std::getenv("HOME"); home && *home) {
            dir = fs::path(home) / ".config" / "winplayer";
        } else {
            std::error_code ec;
            dir = fs::temp_directory_path(ec) / "winplayer";
        }
#endif
        const std::string out = absolute(to_utf8(dir));
        create_dirs(out);
        return out;
    } catch (...) {
        return {};
    }
}

std::string exe_dir() {
    try {
#ifdef _WIN32
        std::wstring buf(MAX_PATH, L'\0');
        for (;;) {
            const DWORD n = GetModuleFileNameW(nullptr, buf.data(), DWORD(buf.size()));
            if (n == 0) return {};
            if (n < buf.size()) {
                buf.resize(n);
                break;
            }
            if (buf.size() >= 32768) return {};  // longest possible Win32 path
            buf.resize(buf.size() * 2);
        }
        return to_utf8(fs::path(buf).parent_path());
#else
        std::string buf(256, '\0');
        for (;;) {
            const ssize_t n = ::readlink("/proc/self/exe", buf.data(), buf.size());
            if (n < 0) return {};
            if (size_t(n) < buf.size()) {
                buf.resize(size_t(n));
                break;
            }
            if (buf.size() >= 65536) return {};
            buf.resize(buf.size() * 2);
        }
        return fs::path(buf).parent_path().native();
#endif
    } catch (...) {
        return {};
    }
}

bool exists(std::string_view path) {
    try {
#ifdef _WIN32
        return attributes(path) != INVALID_FILE_ATTRIBUTES;
#else
        if (path.empty()) return false;
        std::error_code ec;
        return fs::exists(to_path(path), ec);
#endif
    } catch (...) {
        return false;
    }
}

bool is_dir(std::string_view path) {
    try {
#ifdef _WIN32
        const DWORD a = attributes(path);
        return a != INVALID_FILE_ATTRIBUTES && (a & FILE_ATTRIBUTE_DIRECTORY);
#else
        if (path.empty()) return false;
        std::error_code ec;
        return fs::is_directory(to_path(path), ec);
#endif
    } catch (...) {
        return false;
    }
}

bool is_file(std::string_view path) {
    try {
#ifdef _WIN32
        const DWORD a = attributes(path);
        return a != INVALID_FILE_ATTRIBUTES && !(a & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_DEVICE));
#else
        if (path.empty()) return false;
        std::error_code ec;
        return fs::is_regular_file(to_path(path), ec);
#endif
    } catch (...) {
        return false;
    }
}

std::string parent(std::string_view path) {
    try {
        return to_utf8(to_path(path).parent_path());
    } catch (...) {
        return {};
    }
}

std::string filename(std::string_view path) {
    try {
        return to_utf8(to_path(path).filename());
    } catch (...) {
        return {};
    }
}

std::string stem(std::string_view path) {
    try {
        return to_utf8(to_path(path).stem());
    } catch (...) {
        return {};
    }
}

std::string extension_lower(std::string_view path) {
    try {
        std::string ext = to_utf8(to_path(path).extension());
        for (char& c : ext)
            if (c >= 'A' && c <= 'Z') c = char(c + 32);
        return ext;
    } catch (...) {
        return {};
    }
}

std::string join(std::string_view dir, std::string_view name) {
    if (dir.empty()) return std::string(name);
    if (name.empty()) return std::string(dir);
    try {
        return to_utf8(to_path(dir) / to_path(name));
    } catch (...) {
        return {};
    }
}

std::string absolute(std::string_view path) {
    if (path.empty()) return {};
    try {
        const fs::path p = to_path(path);
        std::error_code ec;
        fs::path a = fs::absolute(p, ec);
        if (ec || a.empty()) a = p;
        a = a.lexically_normal();
        // "dir/" → "dir", but keep a bare root ("/", "C:\").
        if (a.has_relative_path() && !a.has_filename()) a = a.parent_path();
        return to_utf8(a);
    } catch (...) {
        return {};
    }
}

std::string relative_to(std::string_view path, std::string_view base_dir) {
    try {
        const fs::path p = to_path(absolute(path));
        const fs::path b = to_path(absolute(base_dir));
        if (p.empty() || b.empty()) return {};
        auto pi = p.begin();
        for (auto bi = b.begin(); bi != b.end(); ++bi, ++pi) {
            if (bi->empty()) continue;  // never produced after normalisation, but harmless
            if (pi == p.end() || !component_equal(*pi, *bi)) return {};
        }
        if (pi == p.end()) return {};  // path == base_dir
        fs::path rel;
        for (; pi != p.end(); ++pi) rel /= *pi;
        return to_utf8(rel);
    } catch (...) {
        return {};
    }
}

bool same_path(std::string_view a, std::string_view b) {
    if (a.empty() || b.empty()) return a.empty() && b.empty();
    try {
        const std::string na = absolute(a), nb = absolute(b);
#ifdef _WIN32
        return equal_ignore_case(text::widen(na), text::widen(nb));
#else
        return na == nb;
#endif
    } catch (...) {
        return false;
    }
}

bool read_file(std::string_view path, std::string& out, size_t max_bytes) {
    out.clear();
    if (path.empty()) return false;
    try {
#ifdef _WIN32
        HANDLE h = CreateFileW(wide_path(path).c_str(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                               nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_SEQUENTIAL_SCAN, nullptr);
        if (h == INVALID_HANDLE_VALUE) return false;
        bool ok = false;
        LARGE_INTEGER size;
        if (GetFileSizeEx(h, &size) && size.QuadPart >= 0 && uint64_t(size.QuadPart) <= max_bytes) {
            out.resize(size_t(size.QuadPart));
            size_t got = 0;
            ok = true;
            while (got < out.size()) {
                const DWORD want = DWORD(std::min<size_t>(out.size() - got, 1u << 30));
                DWORD n = 0;
                if (!ReadFile(h, out.data() + got, want, &n, nullptr)) {
                    ok = false;
                    break;
                }
                if (n == 0) break;  // file shrank
                got += n;
            }
            out.resize(got);
        }
        CloseHandle(h);
        if (!ok) out.clear();
        return ok;
#else
        const int fd = ::open(std::string(path).c_str(), O_RDONLY | O_CLOEXEC);
        if (fd < 0) return false;
        struct stat st;
        bool ok = ::fstat(fd, &st) == 0 && !S_ISDIR(st.st_mode);
        if (ok && st.st_size > 0) {
            if (uint64_t(st.st_size) > max_bytes) ok = false;
            else out.reserve(size_t(st.st_size));
        }
        // Read to EOF rather than trusting st_size (pipes, /proc, growing files).
        char buf[65536];
        while (ok) {
            const ssize_t n = ::read(fd, buf, sizeof buf);
            if (n < 0) {
                if (errno == EINTR) continue;
                ok = false;
            } else if (n == 0) {
                break;
            } else if (out.size() + size_t(n) > max_bytes) {
                ok = false;
            } else {
                out.append(buf, size_t(n));
            }
        }
        ::close(fd);
        if (!ok) out.clear();
        return ok;
#endif
    } catch (...) {
        out.clear();
        return false;
    }
}

bool write_file_atomic(std::string_view path, std::string_view data) {
    if (path.empty()) return false;
    try {
#ifdef _WIN32
        const std::wstring target = wide_path(path);
        const std::wstring tmp = target + L".tmp";
        HANDLE h = CreateFileW(tmp.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
        if (h == INVALID_HANDLE_VALUE) return false;
        bool ok = true;
        size_t done = 0;
        while (ok && done < data.size()) {
            const DWORD want = DWORD(std::min<size_t>(data.size() - done, 1u << 30));
            DWORD n = 0;
            ok = WriteFile(h, data.data() + done, want, &n, nullptr) && n > 0;
            done += n;
        }
        ok = ok && FlushFileBuffers(h);
        ok = CloseHandle(h) && ok;
        ok = ok && MoveFileExW(tmp.c_str(), target.c_str(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH);
        if (!ok) DeleteFileW(tmp.c_str());
        return ok;
#else
        const std::string target(path);
        const std::string tmp = target + ".tmp";
        const int fd = ::open(tmp.c_str(), O_WRONLY | O_CREAT | O_TRUNC | O_CLOEXEC, 0666);
        if (fd < 0) return false;
        bool ok = true;
        size_t done = 0;
        while (ok && done < data.size()) {
            const ssize_t n = ::write(fd, data.data() + done, data.size() - done);
            if (n < 0) {
                if (errno != EINTR) ok = false;
            } else {
                done += size_t(n);
            }
        }
        ok = ok && ::fsync(fd) == 0;
        ok = ::close(fd) == 0 && ok;
        ok = ok && ::rename(tmp.c_str(), target.c_str()) == 0;
        if (!ok) {
            ::unlink(tmp.c_str());
            return false;
        }
        // Make the rename itself durable; failure here does not undo the write.
        std::string dir = fs::path(target).parent_path().native();
        if (dir.empty()) dir = ".";
        const int dfd = ::open(dir.c_str(), O_RDONLY | O_DIRECTORY | O_CLOEXEC);
        if (dfd >= 0) {
            ::fsync(dfd);
            ::close(dfd);
        }
        return true;
#endif
    } catch (...) {
        return false;
    }
}

bool file_stat(std::string_view path, int64_t& size, int64_t& mtime) {
    if (path.empty()) return false;
    try {
#ifdef _WIN32
        WIN32_FILE_ATTRIBUTE_DATA d;
        if (!GetFileAttributesExW(wide_path(path).c_str(), GetFileExInfoStandard, &d)) return false;
        if (d.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_DEVICE)) return false;
        size = (int64_t(d.nFileSizeHigh) << 32) | d.nFileSizeLow;
        mtime = unix_seconds(d.ftLastWriteTime);
        return true;
#else
        struct stat st;
        if (::stat(std::string(path).c_str(), &st) != 0 || !S_ISREG(st.st_mode)) return false;
        size = int64_t(st.st_size);
        mtime = int64_t(st.st_mtime);
        return true;
#endif
    } catch (...) {
        return false;
    }
}

bool create_dirs(std::string_view dir) {
    if (dir.empty()) return false;
    try {
        const fs::path p = to_path(dir);
        std::error_code ec;
        fs::create_directories(p, ec);
        // Check the outcome instead of ec: some library versions report an
        // error for a trailing separator even though the directory was made.
        return fs::is_directory(p, ec);
    } catch (...) {
        return false;
    }
}

std::vector<std::string> list_files(std::string_view dir, bool recursive,
                                    const std::function<bool(std::string_view)>& keep) {
    std::vector<std::string> result;
    try {
        const std::string root = absolute(dir);
        if (root.empty()) return result;

        struct Pending {
            fs::path path;
            std::string utf8;
        };
        std::vector<Pending> stack;
        stack.push_back({to_path(root), root});
        std::vector<Entry> files, dirs;
        while (!stack.empty()) {
            Pending cur = std::move(stack.back());
            stack.pop_back();
            files.clear();
            dirs.clear();
            scan_dir(cur.path, recursive, files, dirs);
            sort_entries(files);
            for (const Entry& f : files) {
                std::string full = join(cur.utf8, f.name);
                if (!keep || keep(full)) result.push_back(std::move(full));
            }
            // Depth-first, sub-directories in natural order: push in reverse.
            sort_entries(dirs);
            for (auto it = dirs.rbegin(); it != dirs.rend(); ++it)
                stack.push_back({std::move(it->path), join(cur.utf8, it->name)});
        }
    } catch (...) {
        // Out of memory: return what was gathered.
    }
    return result;
}

}  // namespace wp::paths
