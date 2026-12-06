// SMTC via ISystemMediaTransportControlsInterop. The Windows.Media
// interfaces below are hand-declared with the exact ABI (IIDs and vtable
// order) of windows.media.idl, because MinGW-w64 ships no C++ projection of
// them. Only the members we call are named; the rest are placeholders that
// keep the vtable slots in order.

#include "smtc.h"

#include "app.h"
#include "../core/paths.h"
#include "../core/text.h"

#include <inspectable.h>
#include <roapi.h>
#include <winstring.h>
#include <eventtoken.h>
#include <systemmediatransportcontrolsinterop.h>
#include <wrl/client.h>

#include <atomic>
#include <cstdio>
#include <string_view>

namespace wp {

namespace {

using Microsoft::WRL::ComPtr;

// ---- Windows.Media ABI --------------------------------------------------------
constexpr GUID kIID_Interop = {0xddb0472d, 0xc911, 0x4a1f, {0x86, 0xd9, 0xdc, 0x3d, 0x71, 0xa9, 0x5f, 0x5a}};
constexpr GUID kIID_Smtc = {0x99fa3ff4, 0x1742, 0x42a6, {0x90, 0x2e, 0x08, 0x7d, 0x41, 0xf9, 0x65, 0xec}};
constexpr GUID kIID_MusicProps2 = {0x00368462, 0x97d3, 0x44b9, {0xb0, 0x0f, 0x00, 0x8a, 0xfc, 0xef, 0xaf, 0x18}};
// TypedEventHandler<SystemMediaTransportControls*, SystemMediaTransportControlsButtonPressedEventArgs*>
constexpr GUID kIID_ButtonHandler = {0x0557e996, 0x7b23, 0x5bae, {0xaa, 0x81, 0xea, 0x0d, 0x67, 0x11, 0x43, 0xa4}};
constexpr GUID kIID_Agile = {0x94ea2b94, 0xe9cc, 0x49e0, {0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90}};

// Windows.Media.MediaPlaybackStatus / MediaPlaybackType /
// SystemMediaTransportControlsButton (32-bit enums).
enum : int { kStatusClosed = 0, kStatusStopped = 2, kStatusPlaying = 3, kStatusPaused = 4 };
enum : int { kTypeMusic = 1 };
enum : int { kBtnPlay = 0, kBtnPause = 1, kBtnStop = 2, kBtnNext = 6, kBtnPrevious = 7 };


}  // namespace

// The interfaces must NOT live in an anonymous namespace: GCC then "knows"
// no class implements them (nothing in this TU derives from them) and
// devirtualises calls into __cxa_pure_virtual, which crashes at runtime.
namespace smtc_abi {

struct IMusicDisplayProperties : IInspectable {   // 6bbf0c59-d0a0-4d26-92a0-f978e1d18e7b
    virtual HRESULT STDMETHODCALLTYPE get_Title(HSTRING* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Title(HSTRING value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_AlbumArtist(HSTRING* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_AlbumArtist(HSTRING value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Artist(HSTRING* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Artist(HSTRING value) = 0;
};

struct IMusicDisplayProperties2 : IInspectable {   // 00368462-97d3-44b9-b00f-008afcefaf18
    virtual HRESULT STDMETHODCALLTYPE get_AlbumTitle(HSTRING* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_AlbumTitle(HSTRING value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_TrackNumber(UINT32* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_TrackNumber(UINT32 value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Genres(void** value) = 0;
};

struct IDisplayUpdater : IInspectable {   // 8abbc53e-fa55-4ecf-ad8e-c984e5dd1550
    virtual HRESULT STDMETHODCALLTYPE get_Type(int* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Type(int value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_AppMediaId(HSTRING* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_AppMediaId(HSTRING value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_Thumbnail(void** value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_Thumbnail(void* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_MusicProperties(IMusicDisplayProperties** value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_VideoProperties(void** value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_ImageProperties(void** value) = 0;
    virtual HRESULT STDMETHODCALLTYPE CopyFromFileAsync(int type, void* source, void** operation) = 0;
    virtual HRESULT STDMETHODCALLTYPE ClearAll() = 0;
    virtual HRESULT STDMETHODCALLTYPE Update() = 0;
};

struct IButtonPressedEventArgs : IInspectable {   // b7f47116-a56f-4dc8-9e11-92031f4a87c2
    virtual HRESULT STDMETHODCALLTYPE get_Button(int* value) = 0;
};

struct ISmtc;
struct IButtonPressedHandler : IUnknown {   // delegate: IUnknown + Invoke
    virtual HRESULT STDMETHODCALLTYPE Invoke(ISmtc* sender, IButtonPressedEventArgs* args) = 0;
};

struct ISmtc : IInspectable {   // 99fa3ff4-1742-42a6-902e-087d41f965ec
    virtual HRESULT STDMETHODCALLTYPE get_PlaybackStatus(int* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_PlaybackStatus(int value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_DisplayUpdater(IDisplayUpdater** value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_SoundLevel(int* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsPlayEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsPlayEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsStopEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsStopEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsPauseEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsPauseEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsRecordEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsRecordEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsFastForwardEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsFastForwardEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsRewindEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsRewindEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsPreviousEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsPreviousEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsNextEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsNextEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsChannelUpEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsChannelUpEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE get_IsChannelDownEnabled(boolean* value) = 0;
    virtual HRESULT STDMETHODCALLTYPE put_IsChannelDownEnabled(boolean value) = 0;
    virtual HRESULT STDMETHODCALLTYPE add_ButtonPressed(IButtonPressedHandler* handler,
                                                        EventRegistrationToken* token) = 0;
    virtual HRESULT STDMETHODCALLTYPE remove_ButtonPressed(EventRegistrationToken token) = 0;
    virtual HRESULT STDMETHODCALLTYPE add_PropertyChanged(IUnknown* handler, EventRegistrationToken* token) = 0;
    virtual HRESULT STDMETHODCALLTYPE remove_PropertyChanged(EventRegistrationToken token) = 0;
};

}  // namespace smtc_abi

namespace {

using namespace smtc_abi;

// ---- helpers ------------------------------------------------------------------------
void log_hr(const char* what, HRESULT hr) {
    char buf[160];
    std::snprintf(buf, sizeof(buf), "[smtc] %s: hr=0x%08lX\n", what, static_cast<unsigned long>(hr));
    OutputDebugStringA(buf);
}

// Logs failures only; returns success.
bool ok(const char* what, HRESULT hr) {
    if (FAILED(hr)) log_hr(what, hr);
    return SUCCEEDED(hr);
}

class HStr {
public:
    explicit HStr(std::wstring_view s) {
        if (FAILED(WindowsCreateString(s.data(), static_cast<UINT32>(s.size()), &h_))) h_ = nullptr;
    }
    ~HStr() {
        if (h_) WindowsDeleteString(h_);
    }
    HStr(const HStr&) = delete;
    HStr& operator=(const HStr&) = delete;
    HSTRING get() const { return h_; }

private:
    HSTRING h_ = nullptr;
};

// ButtonPressed delegate. Invoked on a system thread: it only posts the
// command to the window. Agile (no marshalling needed).
class ButtonHandler final : public IButtonPressedHandler {
public:
    explicit ButtonHandler(HWND hwnd) : hwnd_(hwnd) {}

    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        if (IsEqualIID(iid, IID_IUnknown) || IsEqualIID(iid, kIID_ButtonHandler) || IsEqualIID(iid, kIID_Agile)) {
            *out = static_cast<IButtonPressedHandler*>(this);
            AddRef();
            return S_OK;
        }
        *out = nullptr;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++refs_; }
    ULONG STDMETHODCALLTYPE Release() override {
        const ULONG n = --refs_;
        if (n == 0) delete this;
        return n;
    }
    HRESULT STDMETHODCALLTYPE Invoke(ISmtc*, IButtonPressedEventArgs* args) override {
        int button = -1;
        if (!args || FAILED(args->get_Button(&button))) return S_OK;
        AppCommand cmd;
        switch (button) {
            case kBtnPlay: cmd = AppCommand::Play; break;
            case kBtnPause: cmd = AppCommand::Pause; break;
            case kBtnStop: cmd = AppCommand::Stop; break;
            case kBtnNext: cmd = AppCommand::Next; break;
            case kBtnPrevious: cmd = AppCommand::Prev; break;
            default: return S_OK;
        }
        PostMessageW(hwnd_, WM_APP_SMTC, static_cast<WPARAM>(cmd), 0);
        return S_OK;
    }

private:
    ~ButtonHandler() = default;
    std::atomic<ULONG> refs_{1};
    const HWND hwnd_;
};

}  // namespace

// -----------------------------------------------------------------------------------
struct Smtc::Impl {
    ComPtr<ISmtc> smtc;
    ComPtr<IDisplayUpdater> updater;
    ComPtr<IButtonPressedHandler> handler;
    EventRegistrationToken token{};
    bool subscribed = false;

    // Last state pushed to the system.
    bool enabled = false;
    int status = -1;
    bool has_meta = false;
    std::wstring title, artist, album;

    ~Impl() {
        if (subscribed && smtc) smtc->remove_ButtonPressed(token);
    }
};

Smtc::Smtc() = default;
Smtc::~Smtc() { shutdown(); }

bool Smtc::active() const { return d_ != nullptr; }

bool Smtc::init(HWND hwnd) {
    shutdown();
    auto d = std::make_unique<Impl>();

    ComPtr<ISystemMediaTransportControlsInterop> interop;
    {
        HStr cls(L"Windows.Media.SystemMediaTransportControls");
        const HRESULT hr = RoGetActivationFactory(cls.get(), kIID_Interop,
                                                  reinterpret_cast<void**>(interop.GetAddressOf()));
        log_hr("RoGetActivationFactory", hr);
        if (FAILED(hr) || !interop) return false;
    }
    HRESULT hr = interop->GetForWindow(hwnd, kIID_Smtc, reinterpret_cast<void**>(d->smtc.GetAddressOf()));
    log_hr("GetForWindow", hr);
    if (FAILED(hr) || !d->smtc) return false;

    ISmtc* s = d->smtc.Get();
    if (!ok("put_IsPlayEnabled", s->put_IsPlayEnabled(true)) ||
        !ok("put_IsPauseEnabled", s->put_IsPauseEnabled(true)) ||
        !ok("put_IsNextEnabled", s->put_IsNextEnabled(true)) ||
        !ok("put_IsPreviousEnabled", s->put_IsPreviousEnabled(true)) ||
        !ok("put_IsEnabled", s->put_IsEnabled(false)) ||   // until a track is loaded
        !ok("put_PlaybackStatus", s->put_PlaybackStatus(kStatusClosed)))
        return false;
    d->status = kStatusClosed;

    hr = s->get_DisplayUpdater(d->updater.GetAddressOf());
    log_hr("get_DisplayUpdater", hr);
    if (FAILED(hr) || !d->updater) return false;
    if (!ok("put_Type", d->updater->put_Type(kTypeMusic))) return false;

    d->handler.Attach(new ButtonHandler(hwnd));
    hr = s->add_ButtonPressed(d->handler.Get(), &d->token);
    log_hr("add_ButtonPressed", hr);
    if (FAILED(hr)) return false;
    d->subscribed = true;

    d_ = std::move(d);
    return true;
}

void Smtc::shutdown() {
    if (!d_) return;
    if (d_->smtc) {
        d_->smtc->put_PlaybackStatus(kStatusClosed);
        d_->smtc->put_IsEnabled(false);
    }
    d_.reset();
}

void Smtc::update(const TrackInfo* t, PlayState state) {
    if (!d_) return;
    Impl& d = *d_;

    const bool enabled = t != nullptr;
    if (enabled != d.enabled) {
        ok("put_IsEnabled", d.smtc->put_IsEnabled(enabled));
        d.enabled = enabled;
    }

    if (t) {
        std::wstring title = text::widen(t->title.empty() ? paths::stem(t->path) : t->title);
        std::wstring artist = text::widen(t->artist.empty() ? t->album_artist : t->artist);
        std::wstring album = text::widen(t->album);
        if (!d.has_meta || title != d.title || artist != d.artist || album != d.album) {
            ok("put_Type", d.updater->put_Type(kTypeMusic));
            ComPtr<IMusicDisplayProperties> music;
            if (ok("get_MusicProperties", d.updater->get_MusicProperties(music.GetAddressOf())) && music) {
                ok("put_Title", music->put_Title(HStr(title).get()));
                ok("put_Artist", music->put_Artist(HStr(artist).get()));
                ComPtr<IMusicDisplayProperties2> music2;
                if (SUCCEEDED(music->QueryInterface(kIID_MusicProps2, reinterpret_cast<void**>(music2.GetAddressOf()))))
                    ok("put_AlbumTitle", music2->put_AlbumTitle(HStr(album).get()));
            }
            ok("Update", d.updater->Update());
            d.has_meta = true;
            d.title = std::move(title);
            d.artist = std::move(artist);
            d.album = std::move(album);
        }
    } else if (d.has_meta) {
        ok("ClearAll", d.updater->ClearAll());
        ok("Update", d.updater->Update());
        d.has_meta = false;
        d.title.clear();
        d.artist.clear();
        d.album.clear();
    }

    const int status = !t ? kStatusClosed
                          : state == PlayState::Playing ? kStatusPlaying
                          : state == PlayState::Paused  ? kStatusPaused
                                                        : kStatusStopped;
    if (status != d.status) {
        ok("put_PlaybackStatus", d.smtc->put_PlaybackStatus(status));
        d.status = status;
    }
}

}  // namespace wp
