#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objidl.h>
#include "privacy_appearance.h"

#include <cstdint>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <stdexcept>
#include <string_view>

static void Require(bool condition, const char* detail)
{
    if (!condition)
    {
        throw std::runtime_error(detail);
    }
}

static void WriteBundle(const std::filesystem::path& file, unsigned layout, unsigned tint,
    unsigned flags = 0, std::wstring_view title = {})
{
    const std::array<uint32_t, 16> fields{
        0x41504452, 1, 4, layout, tint, 0x0000ff, 0xffffff, 32,
        1, 1, flags, 8, 4, 0, 0, static_cast<uint32_t>(title.size()),
    };
    std::ofstream stream(file, std::ios::binary | std::ios::trunc);
    stream.write(reinterpret_cast<const char*>(fields.data()), sizeof(fields));
    if (!title.empty())
    {
        stream.write(reinterpret_cast<const char*>(title.data()), title.size() * sizeof(wchar_t));
    }
    const std::array<unsigned char, 4> red{255, 0, 0, 255};
    for (unsigned index = 0; index < 32; ++index)
    {
        stream.write(reinterpret_cast<const char*>(red.data()), red.size());
    }
    Require(bool(stream), "Cannot write smoke test wallpaper");
}

static bool HasLightText(HDC frame, int left, int top, int right, int bottom)
{
    for (int y = top; y < bottom; ++y)
    {
        for (int x = left; x < right; ++x)
        {
            const COLORREF color = GetPixel(frame, x, y);
            if (color != CLR_INVALID && GetGValue(color) > 160 && GetBValue(color) > 160)
            {
                return true;
            }
        }
    }
    return false;
}

static void TestText(PrivacyAppearance& appearance, const std::filesystem::path& file,
    HWND window, HDC frame, int width, int height)
{
    struct Case { unsigned flags; std::wstring_view title; bool visible; };
    const Case cases[]{
        {0, L"Visible status", true},
        {0, L"", false},
        {0, L" \u2003\u00a0 ", false},
        {4 | 8, L"Hidden status", false},
    };
    for (const auto& test : cases)
    {
        std::filesystem::remove(file);
        WriteBundle(file, 2, 0, test.flags, test.title);
        Require(appearance.Load(GetModuleHandleW(nullptr)), "Status fixture reload was missed");
        Require(appearance.Paint(window, frame), "Status fixture did not render");
        Require(HasLightText(frame, 0, 0, width, height) == test.visible,
            "Optional status text visibility is incorrect");
        appearance.PaintEmergencyInstructions(window, frame, true);
        Require(HasLightText(frame, 0, height * 2 / 3, width, height),
            "Emergency lock instruction did not render");
        if (width > 1000)
        {
            const int offset = MulDiv(40, (std::max)(96u, GetDpiForWindow(window)), 96);
            const COLORREF background = GetPixel(frame, 2, height - offset);
            Require(background == (test.flags & 8 ? RGB(255, 0, 0) : RGB(0, 0, 0)),
                "Emergency banner does not match its selected presentation");
        }
    }
}

static void TestDrawing(PrivacyAppearance& appearance, const std::filesystem::path& file,
    int width, int height)
{
    const HWND window = CreateWindowExW(0, L"STATIC", L"", WS_POPUP, 0, 0,
        width, height, nullptr, nullptr, GetModuleHandleW(nullptr), nullptr);
    Require(window != nullptr, "Cannot create the hidden test window");
    const HDC screen = GetDC(window);
    const HDC frame = CreateCompatibleDC(screen);
    const HBITMAP bitmap = CreateCompatibleBitmap(screen, width, height);
    Require(frame && bitmap, "Cannot create the test frame");
    const HGDIOBJ previous = SelectObject(frame, bitmap);

    WriteBundle(file, 0, 0);
    appearance.Load(GetModuleHandleW(nullptr));
    Require(!appearance.Paint(window, frame), "Wallpaper rendered without capture exclusion");
    Require(SetWindowDisplayAffinity(window, 0x11) != FALSE,
        "Windows could not set capture exclusion on the hidden test window");
    const struct
    {
        unsigned layout;
        unsigned tint;
        COLORREF center;
        COLORREF corner;
    } cases[] = {
        {0, 0, RGB(255, 0, 0), RGB(255, 0, 0)},
        {1, 0, RGB(255, 0, 0), RGB(0, 0, 255)},
        {2, 0, RGB(255, 0, 0), RGB(255, 0, 0)},
        {3, 0, RGB(255, 0, 0), RGB(0, 0, 255)},
        {2, 80, RGB(51, 0, 0), RGB(51, 0, 0)},
    };
    for (const auto& test : cases)
    {
        // Replace the file so the renderer sees a new file identity, even on coarse timestamp volumes.
        std::filesystem::remove(file);
        WriteBundle(file, test.layout, test.tint);
        Require(appearance.Load(GetModuleHandleW(nullptr)), "Wallpaper reload was missed");
        Require(!appearance.Load(GetModuleHandleW(nullptr)), "Unchanged wallpaper was reloaded");
        Require(appearance.Paint(window, frame), "Wallpaper did not render");
        const COLORREF center = GetPixel(frame, width / 2, height / 2);
        const COLORREF corner = GetPixel(frame, 2, 2);
        if (center != test.center || corner != test.corner)
        {
            std::fprintf(stderr, "Layout %u tint %u produced center 0x%08lx and corner 0x%08lx\n",
                test.layout, test.tint, center, corner);
        }
        Require(center == test.center, "Unexpected color at the center of the frame");
        Require(corner == test.corner, "Unexpected color at the corner of the frame");
    }
    TestText(appearance, file, window, frame, width, height);
    std::filesystem::remove(file);
    Require(appearance.Load(GetModuleHandleW(nullptr)), "Missing wallpaper was not detected");
    Require(!appearance.Paint(window, frame), "Missing wallpaper did not fall back");
    {
        std::ofstream corrupt(file, std::ios::binary);
        std::array<char, 64> invalid{};
        corrupt.write(invalid.data(), invalid.size());
    }
    appearance.Load(GetModuleHandleW(nullptr));
    Require(!appearance.Paint(window, frame), "Corrupt wallpaper did not fall back");
    std::filesystem::remove(file);

    SelectObject(frame, previous);
    DeleteObject(bitmap);
    DeleteDC(frame);
    ReleaseDC(window, screen);
    DestroyWindow(window);
    std::printf("Appearance smoke test passed at %d x %d\n", width, height);
}

int main(int argc, char** argv)
{
    if (argc != 2)
    {
        std::fprintf(stderr, "Provide the path of the generated fixture beside this test executable.\n");
        return 2;
    }
    Gdiplus::GdiplusStartupInput input;
    ULONG_PTR gdiplus = 0;
    if (Gdiplus::GdiplusStartup(&gdiplus, &input, nullptr) != Gdiplus::Ok)
    {
        return 2;
    }
    int result = 0;
    try
    {
        const std::filesystem::path file(argv[1]);
        Require(!std::filesystem::exists(file), "Smoke test requires a new fixture path");
        std::filesystem::create_directory(file.parent_path());
        PrivacyAppearance appearance;
        TestDrawing(appearance, file, 320, 180);
        TestDrawing(appearance, file, 1920, 1080);
        TestDrawing(appearance, file, 3440, 1440);
    }
    catch (const std::exception& error)
    {
        std::fprintf(stderr, "%s\n", error.what());
        result = 1;
    }
    Gdiplus::GdiplusShutdown(gdiplus);
    return result;
}
