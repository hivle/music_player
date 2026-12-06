#pragma once
// Minimal test harness. Each tests/test_*.cpp is its own executable:
//
//   #include "test.h"
//   TEST(parses_simple_lrc) { CHECK(x == 1); CHECK_EQ(a, b); CHECK_NEAR(t, 1.5, 1e-6); }
//   TEST_MAIN()
//
// Exit code 0 = all passed.

#include <cmath>
#include <cstdio>
#include <functional>
#include <sstream>
#include <string>
#include <vector>

namespace wptest {
struct Case { const char* name; std::function<void()> fn; };
inline std::vector<Case>& cases() { static std::vector<Case> c; return c; }
inline int& failures() { static int f = 0; return f; }
inline bool& current_failed() { static bool b = false; return b; }
struct Reg { Reg(const char* n, std::function<void()> f) { cases().push_back({n, std::move(f)}); } };
template <class T> std::string show(const T& v) { std::ostringstream o; o << v; return o.str(); }
inline std::string show(const std::string& v) { return "\"" + v + "\""; }
inline std::string show(const char* v) { return v ? "\"" + std::string(v) + "\"" : "null"; }
inline void fail(const char* file, int line, const std::string& msg) {
    std::printf("    FAIL %s:%d: %s\n", file, line, msg.c_str());
    current_failed() = true;
}
inline int run_all() {
    int passed = 0;
    for (auto& c : cases()) {
        current_failed() = false;
        try { c.fn(); } catch (const std::exception& e) { fail("?", 0, std::string("exception: ") + e.what()); }
        catch (...) { fail("?", 0, "unknown exception"); }
        std::printf("%s %s\n", current_failed() ? "[FAIL]" : "[ ok ]", c.name);
        if (current_failed()) ++failures(); else ++passed;
    }
    std::printf("\n%d passed, %d failed\n", passed, failures());
    return failures() ? 1 : 0;
}
}  // namespace wptest

#define TEST(name) static void name(); static wptest::Reg reg_##name(#name, name); static void name()
#define CHECK(cond) do { if (!(cond)) wptest::fail(__FILE__, __LINE__, "CHECK(" #cond ")"); } while (0)
#define CHECK_EQ(a, b) do { auto _a = (a); auto _b = (b); if (!(_a == _b)) \
    wptest::fail(__FILE__, __LINE__, std::string(#a " == " #b "  →  ") + wptest::show(_a) + " vs " + wptest::show(_b)); } while (0)
#define CHECK_NEAR(a, b, eps) do { double _a = (a), _b = (b); if (!(std::fabs(_a - _b) <= (eps))) \
    wptest::fail(__FILE__, __LINE__, std::string(#a " ≈ " #b "  →  ") + wptest::show(_a) + " vs " + wptest::show(_b)); } while (0)
#define TEST_MAIN() int main() { return wptest::run_all(); }
