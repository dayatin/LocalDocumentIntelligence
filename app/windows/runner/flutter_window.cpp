#include "flutter_window.h"

#include <flutter/standard_method_codec.h>

#include <optional>
#include <string>
#include <vector>

#include "flutter/generated_plugin_registrant.h"

namespace {

constexpr wchar_t kDropSelfProp[] = L"DocIntelFlutterWindowSelf";
constexpr wchar_t kDropPrevProcProp[] = L"DocIntelPrevChildWndProc";

std::string WideToUtf8(const std::wstring& wide) {
  if (wide.empty()) {
    return std::string();
  }
  const int required = WideCharToMultiByte(
      CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), nullptr, 0,
      nullptr, nullptr);
  if (required <= 0) {
    return std::string();
  }
  std::string out(static_cast<size_t>(required), '\0');
  WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()),
                      out.data(), required, nullptr, nullptr);
  return out;
}

}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

LRESULT CALLBACK FlutterWindow::ChildDropWindowProc(HWND hwnd, UINT message,
                                                      WPARAM wparam,
                                                      LPARAM lparam) noexcept {
  auto* self =
      reinterpret_cast<FlutterWindow*>(GetPropW(hwnd, kDropSelfProp));
  auto prev_proc =
      reinterpret_cast<WNDPROC>(GetPropW(hwnd, kDropPrevProcProp));

  if (message == WM_DROPFILES && self != nullptr) {
    self->DispatchDroppedFiles(reinterpret_cast<HDROP>(wparam));
    return 0;
  }
  if (message == WM_NCDESTROY) {
    RemovePropW(hwnd, kDropSelfProp);
    RemovePropW(hwnd, kDropPrevProcProp);
    if (prev_proc != nullptr) {
      SetWindowLongPtrW(hwnd, GWLP_WNDPROC,
                        reinterpret_cast<LONG_PTR>(prev_proc));
    }
  }
  if (prev_proc != nullptr) {
    return CallWindowProcW(prev_proc, hwnd, message, wparam, lparam);
  }
  return DefWindowProcW(hwnd, message, wparam, lparam);
}

void FlutterWindow::DispatchDroppedFiles(HDROP drop_handle) noexcept {
  if (drop_handle == nullptr) {
    return;
  }
  flutter::EncodableList dropped_paths;
  const UINT count = DragQueryFileW(drop_handle, 0xFFFFFFFFu, nullptr, 0);
  for (UINT i = 0; i < count; ++i) {
    const UINT chars = DragQueryFileW(drop_handle, i, nullptr, 0);
    if (chars == 0) {
      continue;
    }
    std::wstring buffer(static_cast<size_t>(chars) + 1, L'\0');
    const UINT copied = DragQueryFileW(drop_handle, i, buffer.data(), chars + 1);
    if (copied == 0) {
      continue;
    }
    buffer.resize(static_cast<size_t>(copied));
    const std::string utf8 = WideToUtf8(buffer);
    if (!utf8.empty()) {
      dropped_paths.emplace_back(utf8);
    }
  }
  DragFinish(drop_handle);

  if (!dropped_paths.empty() && file_drop_channel_) {
    file_drop_channel_->InvokeMethod(
        "dropFiles",
        std::make_unique<flutter::EncodableValue>(std::move(dropped_paths)));
  }
}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());

  file_drop_channel_ =
      std::make_unique<flutter::MethodChannel<flutter::EncodableValue>>(
          flutter_controller_->engine()->messenger(), "dev.docintel/file_drop",
          &flutter::StandardMethodCodec::GetInstance());

  const HWND child_hwnd = flutter_controller_->view()->GetNativeWindow();
  SetChildContent(child_hwnd);

  // Accept Explorer drops on both top-level frame and child Flutter view HWND.
  DragAcceptFiles(GetHandle(), TRUE);
  if (child_hwnd != nullptr) {
    DragAcceptFiles(child_hwnd, TRUE);
    const LONG_PTR prev_proc = SetWindowLongPtrW(
        child_hwnd, GWLP_WNDPROC,
        reinterpret_cast<LONG_PTR>(&FlutterWindow::ChildDropWindowProc));
    if (prev_proc != 0) {
      SetPropW(child_hwnd, kDropSelfProp, reinterpret_cast<HANDLE>(this));
      SetPropW(child_hwnd, kDropPrevProcProp,
               reinterpret_cast<HANDLE>(prev_proc));
      child_drop_hwnd_ = child_hwnd;
    }
  }

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  if (child_drop_hwnd_ != nullptr && IsWindow(child_drop_hwnd_)) {
    auto prev_proc = reinterpret_cast<WNDPROC>(
        GetPropW(child_drop_hwnd_, kDropPrevProcProp));
    RemovePropW(child_drop_hwnd_, kDropSelfProp);
    RemovePropW(child_drop_hwnd_, kDropPrevProcProp);
    if (prev_proc != nullptr) {
      SetWindowLongPtrW(child_drop_hwnd_, GWLP_WNDPROC,
                        reinterpret_cast<LONG_PTR>(prev_proc));
    }
    child_drop_hwnd_ = nullptr;
  }
  file_drop_channel_.reset();
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_DROPFILES:
      DispatchDroppedFiles(reinterpret_cast<HDROP>(wparam));
      return 0;
    case WM_FONTCHANGE:
      if (flutter_controller_ && flutter_controller_->engine()) {
        flutter_controller_->engine()->ReloadSystemFonts();
      }
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
