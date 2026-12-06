#include "i18n.h"

#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>

#include <cstring>

namespace wp {

namespace {
Lang g_lang = Lang::En;
}

Lang ui_lang() { return g_lang; }
void set_ui_lang(Lang l) { g_lang = l; }

void init_ui_lang(const char* setting_value) {
    if (setting_value && std::strcmp(setting_value, "zh") == 0) { g_lang = Lang::Zh; return; }
    if (setting_value && std::strcmp(setting_value, "en") == 0) { g_lang = Lang::En; return; }
    LANGID id = GetUserDefaultUILanguage();
    g_lang = (PRIMARYLANGID(id) == LANG_CHINESE) ? Lang::Zh : Lang::En;
}

}  // namespace wp
