#include <windows.h>
#include <d2d1.h>
#include <dwrite.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cstdint>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d: %s\n", __LINE__, #x); return 1; } } while (0)

// A font in memory, as browsers bring them along. Nothing is freed, as all of these are static.
static BYTE *font_data;
static DWORD font_size;
static int fragments;
template <class T> struct Static : T {
    ULONG STDMETHODCALLTYPE AddRef() override { return 2; }
    ULONG STDMETHODCALLTYPE Release() override { return 1; }
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID, void **out) override { *out = NULL; return E_NOINTERFACE; }
};
struct Stream : Static<IDWriteFontFileStream> {
    HRESULT STDMETHODCALLTYPE ReadFileFragment(void const **start, UINT64 at, UINT64 size, void **context) override {
        if (at + size > font_size) return E_FAIL;
        fragments++;
        *start = font_data + at, *context = this;
        return S_OK;
    }
    void STDMETHODCALLTYPE ReleaseFileFragment(void *context) override { if (context == this) fragments--; }
    HRESULT STDMETHODCALLTYPE GetFileSize(UINT64 *size) override { *size = font_size; return S_OK; }
    HRESULT STDMETHODCALLTYPE GetLastWriteTime(UINT64 *) override { return E_NOTIMPL; }
} stream;
struct FileLoader : Static<IDWriteFontFileLoader> {
    HRESULT STDMETHODCALLTYPE CreateStreamFromKey(void const *key, UINT32 size, IDWriteFontFileStream **out) override {
        if (size != 4 || *(const int *)key != 77) return E_FAIL;
        *out = &stream;
        return S_OK;
    }
} file_loader;
struct Files : Static<IDWriteFontFileEnumerator> {
    IDWriteFactory *factory;
    int at = 0;
    HRESULT STDMETHODCALLTYPE MoveNext(BOOL *has_one) override { *has_one = at++ == 0; return S_OK; }
    HRESULT STDMETHODCALLTYPE GetCurrentFontFile(IDWriteFontFile **out) override {
        int key = 77;
        return factory->CreateCustomFontFileReference(&key, sizeof key, &file_loader, out);
    }
} files;
struct CollectionLoader : Static<IDWriteFontCollectionLoader> {
    HRESULT STDMETHODCALLTYPE CreateEnumeratorFromKey(
        IDWriteFactory *factory, void const *, UINT32, IDWriteFontFileEnumerator **out) override {
        files.factory = factory, files.at = 0;
        *out = &files;
        return S_OK;
    }
} collection_loader;
struct Sink : Static<IDWriteGeometrySink> {
    int figures = 0, ends = 0, lines = 0, curves = 0;
    float top = 1e9f, bottom = -1e9f;
    void add(D2D1_POINT_2F p) { top = p.y < top ? p.y : top, bottom = p.y > bottom ? p.y : bottom; }
    void STDMETHODCALLTYPE SetFillMode(D2D1_FILL_MODE) override {}
    void STDMETHODCALLTYPE SetSegmentFlags(D2D1_PATH_SEGMENT) override {}
    void STDMETHODCALLTYPE BeginFigure(D2D1_POINT_2F p, D2D1_FIGURE_BEGIN) override { figures++, add(p); }
    void STDMETHODCALLTYPE AddLines(const D2D1_POINT_2F *p, UINT32 n) override { while (n--) lines++, add(*p++); }
    void STDMETHODCALLTYPE AddBeziers(const D2D1_BEZIER_SEGMENT *p, UINT32 n) override { while (n--) curves++, add(p++->point3); }
    void STDMETHODCALLTYPE EndFigure(D2D1_FIGURE_END) override { ends++; }
    HRESULT STDMETHODCALLTYPE Close() override { return S_OK; }
};

static int brought_along(IDWriteFactory *factory) {
    HANDLE f = CreateFileW(L"Z:\\System\\Library\\Fonts\\Supplemental\\Arial.ttf", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    font_size = GetFileSize(f, NULL);
    font_data = (BYTE *)malloc(font_size);
    DWORD done;
    CHECK(ReadFile(f, font_data, font_size, &done, NULL) && done == font_size && CloseHandle(f));
    CHECK(factory->RegisterFontFileLoader(&file_loader) == S_OK);
    CHECK(factory->RegisterFontCollectionLoader(&collection_loader) == S_OK);
    IDWriteFontCollection *fonts, *of_family;
    IDWriteFontFamily *family;
    IDWriteFont *font, *same;
    IDWriteFontFace *face, *second;
    CHECK(factory->CreateCustomFontCollection(&collection_loader, "", 0, &fonts) == S_OK && fonts->GetFontFamilyCount() == 1);
    CHECK(fragments == 0 && fonts->GetFontFamily(0, &family) == S_OK && family->GetFontCount() == 1);
    CHECK(family->GetFontCollection(&of_family) == S_OK && of_family->GetFontFamilyCount() == 1);
    CHECK(family->GetFont(0, &font) == S_OK && font->CreateFontFace(&face) == S_OK);
    CHECK(fonts->GetFontFromFontFace(face, &same) == S_OK && same->GetWeight() == DWRITE_FONT_WEIGHT_NORMAL);
    IDWriteFontFile *file;
    UINT32 count = 1;
    BOOL is_font;
    DWRITE_FONT_FILE_TYPE of_file;
    DWRITE_FONT_FACE_TYPE of_face;
    CHECK(face->GetFiles(&count, &file) == S_OK && count == 1 && face->GetIndex() == 0);
    CHECK(file->Analyze(&is_font, &of_file, &of_face, &count) == S_OK && is_font && count == 1);
    CHECK(of_file == DWRITE_FONT_FILE_TYPE_TRUETYPE && of_face == DWRITE_FONT_FACE_TYPE_TRUETYPE);
    CHECK(factory->CreateFontFace(of_face, 1, &file, 0, DWRITE_FONT_SIMULATIONS_NONE, &second) == S_OK);
    CHECK(second->GetGlyphCount() == face->GetGlyphCount());
    CHECK(FAILED(factory->CreateFontFace(of_face, 1, &file, 5, DWRITE_FONT_SIMULATIONS_NONE, &second)));

    // A letter as a picture. Its middle is full, and it is as high as the metrics say.
    UINT32 letter = 'I', round = 'O';
    UINT16 glyph, ring;
    CHECK(face->GetGlyphIndices(&letter, 1, &glyph) == S_OK && glyph && face->GetGlyphIndices(&round, 1, &ring) == S_OK);
    DWRITE_FONT_METRICS fm;
    face->GetMetrics(&fm);
    DWRITE_GLYPH_RUN run = {face, 100, 1, &glyph, NULL, NULL, FALSE, 0};
    DWRITE_MATRIX moved = {1, 0, 0, 1, 10, 200};
    IDWriteGlyphRunAnalysis *analysis;
    CHECK(factory->CreateGlyphRunAnalysis(&run, 2, &moved, DWRITE_RENDERING_MODE_CLEARTYPE_NATURAL_SYMMETRIC,
                                          DWRITE_MEASURING_MODE_NATURAL, 0, 0, &analysis) == S_OK);
    RECT box, none;
    CHECK(analysis->GetAlphaTextureBounds(DWRITE_TEXTURE_CLEARTYPE_3x1, &box) == S_OK);
    CHECK(analysis->GetAlphaTextureBounds(DWRITE_TEXTURE_ALIASED_1x1, &none) == S_OK && none.right == none.left);
    int height = box.bottom - box.top, width = box.right - box.left, expected = 200 * fm.capHeight / fm.designUnitsPerEm;
    CHECK(box.bottom == 200 && box.left > 10 && width > 5 && width < height && abs(height - expected) <= 1);
    static BYTE pixels[200 * 200 * 3];
    CHECK(FAILED(analysis->CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &box, pixels, width * height * 3 - 1)));
    CHECK(analysis->CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &box, pixels, width * height * 3) == S_OK);
    BYTE *middle = pixels + (height / 2 * width + width / 2) * 3;
    CHECK(middle[0] == 255 && middle[1] == 255 && middle[2] == 255);
    // The row above the letter is empty.
    RECT above = {box.left, box.top - 1, box.right, box.bottom};
    CHECK(analysis->CreateAlphaTexture(DWRITE_TEXTURE_CLEARTYPE_3x1, &above, pixels, sizeof pixels) == S_OK);
    CHECK(pixels[width / 2 * 3] == 0 && pixels[(2 * width + width / 2) * 3] == 255);

    Sink sink;
    CHECK(face->GetGlyphRunOutline(100, &ring, NULL, NULL, 1, FALSE, FALSE, &sink) == S_OK);
    CHECK(sink.figures == 2 && sink.ends == 2 && sink.curves > 7 && sink.top < -60 && sink.bottom > 0 && sink.bottom < 5);
    IDWriteRenderingParams *params;
    CHECK(factory->CreateCustomRenderingParams(2, 0.25f, 1, DWRITE_PIXEL_GEOMETRY_BGR, DWRITE_RENDERING_MODE_ALIASED, &params) == S_OK);
    CHECK(params->GetGamma() == 2 && params->GetEnhancedContrast() == 0.25f && params->GetPixelGeometry() == DWRITE_PIXEL_GEOMETRY_BGR);

    // What is no font gives an empty collection.
    memset(font_data, 1, font_size);
    CHECK(factory->CreateCustomFontCollection(&collection_loader, "", 0, &fonts) == S_OK && fonts->GetFontFamilyCount() == 0);
    CHECK(factory->UnregisterFontCollectionLoader(&collection_loader) == S_OK);
    CHECK(factory->UnregisterFontFileLoader(&file_loader) == S_OK);
    return 0;
}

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
    if (brought_along(factory)) return 1;
    factory->Release();
    puts("done");
    return 42;
}
