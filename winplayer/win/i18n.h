#pragma once
// UI language. Every user-visible string is written inline with both
// languages: T(L"Add", L"添加"). The language follows the Windows display
// language (Chinese → Simplified Chinese, otherwise English) unless the
// setting "ui.language" is "en" or "zh".

namespace wp {

enum class Lang { En, Zh };

Lang ui_lang();
void set_ui_lang(Lang l);
// Pick from settings value ("en", "zh", "" = auto) + the OS UI language.
void init_ui_lang(const char* setting_value);

inline const wchar_t* T(const wchar_t* en, const wchar_t* zh) {
    return ui_lang() == Lang::Zh ? zh : en;
}

}  // namespace wp
