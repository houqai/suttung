#include <windows.h>
#include <dwrite.h>
#include <cstdio>
#include <cstdint>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d: %s\n", __LINE__, #x); return 1; } } while (0)

int main() {
    IDWriteFactory *factory, *again;
    CHECK(SUCCEEDED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown **)&factory)));
    CHECK(SUCCEEDED(DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED, __uuidof(IDWriteFactory), (IUnknown **)&again)));
    CHECK(factory == again);
    again->Release();
    IDWriteFontCollection *fonts;
    CHECK(factory->GetSystemFontCollection(&fonts) == S_OK && fonts->GetFontFamilyCount() > 1);
    UINT32 index;
    BOOL found;
    CHECK(fonts->FindFamilyName(L"No Such Family 12345", &index, &found) == S_OK && !found && index == UINT32_MAX);
    CHECK(fonts->FindFamilyName(L"aRiAl", &index, &found) == S_OK && found);
    IDWriteFontFamily *family;
    CHECK(fonts->GetFontFamily(index, &family) == S_OK && family->GetFontCount() > 0);
    IDWriteLocalizedStrings *names;
    CHECK(family->GetFamilyNames(&names) == S_OK && names->GetCount());
    WCHAR name[128];
    CHECK(names->FindLocaleName(L"en-us", &index, &found) == S_OK && found);
    CHECK(FAILED(names->GetString(index, name, 1)));
    CHECK(names->GetString(index, name, 128) == S_OK && !_wcsicmp(name, L"Arial"));
    names->Release();
    IDWriteFont *font;
    CHECK(family->GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL,
                                       DWRITE_FONT_STYLE_NORMAL, &font) == S_OK);
    CHECK(font->HasCharacter('A', &found) == S_OK && found);
    IDWriteFontFace *face;
    CHECK(font->CreateFontFace(&face) == S_OK);
    font->Release();
    family->Release();
    fonts->Release();
    DWRITE_FONT_METRICS fm;
    face->GetMetrics(&fm);
    CHECK(fm.designUnitsPerEm && fm.ascent > fm.descent && face->GetGlyphCount() > 100);
    UINT32 chars[] = {'i', 'W', 0x0410};
    UINT16 glyphs[3];
    CHECK(face->GetGlyphIndices(chars, 3, glyphs) == S_OK && glyphs[0] && glyphs[1] && glyphs[2]);
    DWRITE_GLYPH_METRICS gm[3];
    CHECK(face->GetDesignGlyphMetrics(glyphs, 3, gm) == S_OK && gm[1].advanceWidth > gm[0].advanceWidth);
    face->Release();
    IDWriteTextFormat *format;
    CHECK(factory->CreateTextFormat(name, NULL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL,
          DWRITE_FONT_STRETCH_NORMAL, 24, L"en-us", &format) == S_OK);
    CHECK(format->GetFontSize() == 24 && format->GetFontFamilyNameLength() == 5);
    IDWriteTextLayout *layout;
    const WCHAR text[] = L"Hello \u043c\u0438\u0440  ";
    CHECK(factory->CreateTextLayout(text, ARRAYSIZE(text)-1, format, 600, 300, &layout) == S_OK);
    format->Release();
    DWRITE_TEXT_METRICS wide, narrow;
    CHECK(layout->GetMetrics(&wide) == S_OK && wide.lineCount == 1 && wide.width > 40 && wide.height > 10);
    CHECK(wide.widthIncludingTrailingWhitespace > wide.width);
    CHECK(layout->SetMaxWidth(70) == S_OK && layout->GetMetrics(&narrow) == S_OK);
    CHECK(narrow.lineCount > 1 && narrow.height > wide.height);
    UINT32 count;
    DWRITE_LINE_METRICS lines[16];
    CHECK(layout->GetLineMetrics(lines, 16, &count) == S_OK && count == narrow.lineCount);
    UINT32 length = 0;
    for (UINT32 i = 0; i < count; ++i) length += lines[i].length;
    CHECK(length == ARRAYSIZE(text)-1);
    layout->Release();
    factory->Release();
    puts("done");
    return 42;
}
