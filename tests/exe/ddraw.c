// DirectDraw surfaces, the screen, and Direct3D of the versions 1, 2, 3 and 7.
#define COBJMACROS
#define DIRECTDRAW_VERSION 0x700
#define DIRECT3D_VERSION 0x700
#include "old3d.h"
#include <ddraw.h>
#include <d3d.h>

static IDirectDraw7* dd;
static IDirectDrawSurface7* look;
static unsigned raw(IDirectDrawSurface7* s, int x, int y) {
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); d.dwSize = sizeof d;
    OK(IDirectDrawSurface7_Lock(s, 0, &d, DDLOCK_WAIT | DDLOCK_READONLY, 0));
    char* p = (char*)d.lpSurface + y * d.lPitch;
    unsigned bits = d.ddpfPixelFormat.dwRGBBitCount, c = bits == 8 ? ((BYTE*)p)[x] : bits == 16 ? ((WORD*)p)[x] : ((DWORD*)p)[x];
    OK(IDirectDrawSurface7_Unlock(s, 0));
    return c;
}
static unsigned pixel(int x, int y) { return raw(look, x, y) & 0xffffff; }
static void put(IDirectDrawSurface7* s, int x, int y, unsigned c) {
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); d.dwSize = sizeof d; RECT r = {x, y, x + 1, y + 1};
    OK(IDirectDrawSurface7_Lock(s, &r, &d, DDLOCK_WAIT, 0));
    unsigned bits = d.ddpfPixelFormat.dwRGBBitCount;
    if (bits == 8) *(BYTE*)d.lpSurface = c; else if (bits == 16) *(WORD*)d.lpSurface = c; else *(DWORD*)d.lpSurface = c;
    OK(IDirectDrawSurface7_Unlock(s, &r));
}
static DDPIXELFORMAT rgb(int bits, unsigned r, unsigned g, unsigned b, unsigned a) {
    DDPIXELFORMAT f; memset(&f, 0, sizeof f);
    f.dwSize = sizeof f; f.dwFlags = DDPF_RGB | (a ? DDPF_ALPHAPIXELS : 0) | (bits == 8 ? DDPF_PALETTEINDEXED8 : 0);
    f.dwRGBBitCount = bits; f.dwRBitMask = r; f.dwGBitMask = g; f.dwBBitMask = b; f.dwRGBAlphaBitMask = a;
    return f;
}
static IDirectDrawSurface7* surface(int w, int h, DWORD caps, DDPIXELFORMAT f) {
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); IDirectDrawSurface7* s = 0;
    d.dwSize = sizeof d; d.dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT; d.dwWidth = w; d.dwHeight = h;
    d.ddsCaps.dwCaps = caps; d.ddpfPixelFormat = f;
    OK(IDirectDraw7_CreateSurface(dd, &d, &s, 0));
    return s;
}
#define RGB32 rgb(32, 0xff0000, 0xff00, 0xff, 0)
#define RGB16 rgb(16, 0xf800, 0x7e0, 0x1f, 0)
static void fill(IDirectDrawSurface7* s, RECT* r, unsigned c) {
    DDBLTFX fx; memset(&fx, 0, sizeof fx); fx.dwSize = sizeof fx; fx.dwFillColor = c;
    OK(IDirectDrawSurface7_Blt(s, r, 0, 0, DDBLT_COLORFILL | DDBLT_WAIT, &fx));
}

static void copies(void) {
    IDirectDrawSurface7 *a = surface(8, 8, DDSCAPS_OFFSCREENPLAIN, RGB16), *b = surface(16, 16, DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY, RGB16);
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); d.dwSize = sizeof d;
    OK(IDirectDrawSurface7_GetSurfaceDesc(a, &d));
    CHECK(d.dwWidth == 8 && d.dwHeight == 8 && d.lPitch >= 16 && d.ddpfPixelFormat.dwGBitMask == 0x7e0 && d.ddsCaps.dwCaps & DDSCAPS_VIDEOMEMORY);
    fill(a, 0, 0xf800); fill(b, 0, 0x1f); put(a, 0, 0, 0x7e0); put(a, 7, 0, 0xffff);
    DDCOLORKEY key = {0xf800, 0xf800}, read = {0, 0};
    OK(IDirectDrawSurface7_SetColorKey(a, DDCKEY_SRCBLT, &key)); OK(IDirectDrawSurface7_GetColorKey(a, DDCKEY_SRCBLT, &read)); CHECK(read.dwColorSpaceLowValue == 0xf800);
    OK(IDirectDrawSurface7_BltFast(b, 2, 2, a, 0, DDBLTFAST_SRCCOLORKEY | DDBLTFAST_WAIT));
    CHECK(raw(b, 2, 2) == 0x7e0 && raw(b, 3, 2) == 0x1f && raw(b, 9, 2) == 0xffff);
    CHECK(IDirectDrawSurface7_BltFast(b, 12, 2, a, 0, 0) == DDERR_INVALIDRECT);
    // Twice as large, and mirrored
    DDBLTFX fx; memset(&fx, 0, sizeof fx); fx.dwSize = sizeof fx; fx.dwDDFX = DDBLTFX_MIRRORLEFTRIGHT;
    OK(IDirectDrawSurface7_Blt(b, 0, a, 0, DDBLT_DDFX | DDBLT_WAIT, &fx));
    CHECK(raw(b, 15, 1) == 0x7e0 && raw(b, 0, 0) == 0xffff && raw(b, 5, 5) == 0xf800);
    // Turned: two pixels of the upper row go to the right side, or to the left one. Then only a part, and with a key.
    IDirectDrawSurface7 *c = surface(4, 2, DDSCAPS_OFFSCREENPLAIN, RGB16), *t = surface(2, 4, DDSCAPS_OFFSCREENPLAIN, RGB16);
    fill(c, 0, 1); put(c, 0, 0, 5); put(c, 3, 0, 6); fx.dwDDFX = DDBLTFX_ROTATE90;
    OK(IDirectDrawSurface7_Blt(t, 0, c, 0, DDBLT_DDFX | DDBLT_WAIT, &fx)); CHECK(raw(t, 1, 0) == 5 && raw(t, 1, 3) == 6 && raw(t, 0, 0) == 1 && raw(t, 0, 3) == 1);
    fx.dwDDFX = DDBLTFX_ROTATE270; OK(IDirectDrawSurface7_Blt(t, 0, c, 0, DDBLT_DDFX | DDBLT_WAIT, &fx)); CHECK(raw(t, 0, 3) == 5 && raw(t, 0, 0) == 6 && raw(t, 1, 0) == 1);
    RECT half = {2, 0, 4, 2}, two = {0, 0, 2, 2}; DDCOLORKEY one = {1, 1}; fill(t, 0, 9); OK(IDirectDrawSurface7_SetColorKey(c, DDCKEY_SRCBLT, &one));
    OK(IDirectDrawSurface7_Blt(t, &two, c, &half, DDBLT_DDFX | DDBLT_KEYSRC | DDBLT_WAIT, &fx)); CHECK(raw(t, 0, 0) == 6 && raw(t, 1, 0) == 9 && raw(t, 0, 1) == 9 && raw(t, 0, 3) == 9);
    IDirectDrawSurface7_Release(c); IDirectDrawSurface7_Release(t);
    // Packed textures: turned, unpacked, and in another size
    DDPIXELFORMAT five; memset(&five, 0, sizeof five); five.dwSize = sizeof five; five.dwFlags = DDPF_FOURCC; five.dwFourCC = MAKEFOURCC('D', 'X', 'T', '5');
    IDirectDrawSurface7 *small = surface(8, 4, DDSCAPS_TEXTURE, five), *turned = surface(4, 8, DDSCAPS_TEXTURE, five), *flat = surface(4, 8, DDSCAPS_OFFSCREENPLAIN, RGB32), *large = surface(16, 8, DDSCAPS_TEXTURE, five), *wide = surface(16, 8, DDSCAPS_OFFSCREENPLAIN, RGB32);
    // The left block is red with a green pixel in its upper left corner, and the right one is blue.
    static const BYTE blocks[32] = {255, 255, 0, 0, 0, 0, 0, 0, 0x00, 0xf8, 0xe0, 0x07, 1, 0, 0, 0, 255, 255, 0, 0, 0, 0, 0, 0, 0x1f, 0, 0x1f, 0, 0, 0, 0, 0};
    OK(IDirectDrawSurface7_Lock(small, 0, &d, DDLOCK_WAIT, 0)); memcpy(d.lpSurface, blocks, 32); OK(IDirectDrawSurface7_Unlock(small, 0));
    fx.dwDDFX = DDBLTFX_ROTATE90; OK(IDirectDrawSurface7_Blt(turned, 0, small, 0, DDBLT_DDFX | DDBLT_WAIT, &fx)); OK(IDirectDrawSurface7_Blt(flat, 0, turned, 0, DDBLT_WAIT, 0));
    #define RAW(s, x, y) (raw(s, x, y) & 0xffffff)
    CHECK(RAW(flat, 3, 0) == 0x00ff00 && RAW(flat, 0, 0) == 0xff0000 && RAW(flat, 3, 3) == 0xff0000 && RAW(flat, 2, 6) == 0x0000ff);
    OK(IDirectDrawSurface7_Blt(large, 0, small, 0, DDBLT_WAIT, 0)); OK(IDirectDrawSurface7_Blt(wide, 0, large, 0, DDBLT_WAIT, 0));
    CHECK(RAW(wide, 1, 1) == 0x00ff00 && RAW(wide, 2, 1) == 0xff0000 && RAW(wide, 9, 7) == 0x0000ff && RAW(wide, 5, 5) == 0xff0000);
    IDirectDrawSurface7_Release(small); IDirectDrawSurface7_Release(turned); IDirectDrawSurface7_Release(flat); IDirectDrawSurface7_Release(large); IDirectDrawSurface7_Release(wide);
    // Inside of the same surface
    RECT from = {0, 0, 7, 8}, to = {1, 0, 8, 8};
    OK(IDirectDrawSurface7_Blt(a, &to, a, &from, DDBLT_WAIT, 0)); CHECK(raw(a, 0, 0) == 0x7e0 && raw(a, 1, 0) == 0x7e0 && raw(a, 2, 0) == 0xf800);
    // A clipper with two rectangles
    IDirectDrawClipper* clipper; struct { RGNDATAHEADER h; RECT r[2]; } list = {{32, 1, 2, 32, {0, 0, 16, 16}}, {{0, 0, 4, 16}, {8, 0, 12, 16}}};
    OK(IDirectDraw7_CreateClipper(dd, 0, &clipper, 0)); OK(IDirectDrawClipper_SetClipList(clipper, (RGNDATA*)&list, 0));
    OK(IDirectDrawSurface7_SetClipper(b, clipper)); fill(b, 0, 0x1234);
    CHECK(raw(b, 3, 3) == 0x1234 && raw(b, 4, 3) != 0x1234 && raw(b, 11, 3) == 0x1234 && raw(b, 12, 3) != 0x1234);
    OK(IDirectDrawSurface7_SetClipper(b, 0)); IDirectDrawClipper_Release(clipper);
    // GDI draws to it
    HDC dc; OK(IDirectDrawSurface7_GetDC(b, &dc)); CHECK(GetPixel(dc, 11, 3) == RGB(0x10, 0x45, 0xa5)); SetPixel(dc, 5, 6, RGB(255, 0, 0)); OK(IDirectDrawSurface7_ReleaseDC(b, dc));
    CHECK(raw(b, 5, 6) == 0xf800 && raw(b, 11, 3) == 0x1234);
    // Colours with numbers
    IDirectDrawSurface7* p = surface(4, 4, DDSCAPS_OFFSCREENPLAIN, rgb(8, 0, 0, 0, 0)); IDirectDrawPalette* palette; PALETTEENTRY e[256];
    for (int i = 0; i < 256; i++) { e[i].peRed = i; e[i].peGreen = 255 - i; e[i].peBlue = 0; e[i].peFlags = 0; }
    OK(IDirectDraw7_CreatePalette(dd, DDPCAPS_8BIT | DDPCAPS_ALLOW256, e, &palette, 0)); OK(IDirectDrawSurface7_SetPalette(p, palette));
    fill(p, 0, 7); OK(IDirectDrawSurface7_GetDC(p, &dc)); CHECK(GetPixel(dc, 1, 1) == RGB(7, 248, 0)); SetPixel(dc, 2, 2, RGB(200, 55, 0)); OK(IDirectDrawSurface7_ReleaseDC(p, dc));
    CHECK(raw(p, 1, 1) == 7 && raw(p, 2, 2) == 200);
    IDirectDrawPalette_Release(palette); IDirectDrawSurface7_Release(p); IDirectDrawSurface7_Release(a); IDirectDrawSurface7_Release(b);
}

static int modes;
static HRESULT CALLBACK count(DDSURFACEDESC* d, void* context) {
    CHECK(d->dwSize == sizeof *d && context == &modes);
    if (d->dwWidth == 640 && d->dwHeight == 480 && d->ddpfPixelFormat.dwRGBBitCount == 8) modes |= 1;
    if (d->dwWidth == 320 && d->dwHeight == 240 && d->ddpfPixelFormat.dwRGBBitCount == 16) modes |= 2;
    return DDENUMRET_OK;
}
static void screen(HWND w) {
    IDirectDraw* old; IDirectDrawSurface *front, *back, *third, *first; DDSURFACEDESC d; DDCAPS caps; DDSCAPS want = {DDSCAPS_BACKBUFFER};
    OK(DirectDrawCreate(0, &old, 0)); OK(IDirectDraw_EnumDisplayModes(old, 0, 0, &modes, count)); CHECK(modes == 3);
    memset(&caps, 0, sizeof caps); caps.dwSize = sizeof caps; OK(IDirectDraw_GetCaps(old, &caps, 0)); CHECK(caps.dwCaps & DDCAPS_3D && caps.dwVidMemTotal > 1 << 20);
    OK(IDirectDraw_SetCooperativeLevel(old, w, DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN)); OK(IDirectDraw_SetDisplayMode(old, 640, 480, 8));
    CHECK(GetSystemMetrics(SM_CXSCREEN) == 640 && IDirectDraw_SetDisplayMode(old, 641, 480, 8) == DDERR_INVALIDMODE);
    memset(&d, 0, sizeof d); d.dwSize = sizeof d; OK(IDirectDraw_GetDisplayMode(old, &d)); CHECK(d.dwWidth == 640 && d.dwHeight == 480 && d.ddpfPixelFormat.dwRGBBitCount == 8);
    memset(&d, 0, sizeof d); d.dwSize = sizeof d; d.dwFlags = DDSD_CAPS | DDSD_BACKBUFFERCOUNT; d.dwBackBufferCount = 2;
    d.ddsCaps.dwCaps = DDSCAPS_PRIMARYSURFACE | DDSCAPS_FLIP | DDSCAPS_COMPLEX;
    OK(IDirectDraw_CreateSurface(old, &d, &front, 0)); CHECK(IDirectDraw_CreateSurface(old, &d, &first, 0) == DDERR_PRIMARYSURFACEALREADYEXISTS);
    OK(IDirectDrawSurface_GetAttachedSurface(front, &want, &back)); want.dwCaps = DDSCAPS_FLIP; OK(IDirectDrawSurface_GetAttachedSurface(back, &want, &third));
    OK(IDirectDrawSurface_GetAttachedSurface(third, &want, &first)); CHECK(first == front);
    PALETTEENTRY e[256]; for (int i = 0; i < 256; i++) e[i].peRed = e[i].peGreen = e[i].peBlue = i;
    IDirectDrawPalette* palette; OK(IDirectDraw_CreatePalette(old, DDPCAPS_8BIT, e, &palette, 0)); OK(IDirectDrawSurface_SetPalette(front, palette));
    DDBLTFX fx; memset(&fx, 0, sizeof fx); fx.dwSize = sizeof fx;
    IDirectDrawSurface* all[3] = {front, back, third};
    for (int i = 0; i < 3; i++) { fx.dwFillColor = i + 1; OK(IDirectDrawSurface_Blt(all[i], 0, 0, 0, DDBLT_COLORFILL, &fx)); }
    DWORD start = GetTickCount();
    for (int i = 0; i < 7; i++) OK(IDirectDrawSurface_Flip(front, 0, DDFLIP_WAIT));
    CHECK(GetTickCount() - start >= 30);
    for (int i = 0; i < 3; i++) {
        memset(&d, 0, sizeof d); d.dwSize = sizeof d; OK(IDirectDrawSurface_Lock(all[i], 0, &d, 0, 0)); CHECK(*(BYTE*)d.lpSurface == (i + 1) % 3 + 1); OK(IDirectDrawSurface_Unlock(all[i], 0));
    }
    OK(IDirectDrawPalette_SetEntries(palette, 0, 1, 1, e)); OK(IDirectDraw_WaitForVerticalBlank(old, DDWAITVB_BLOCKBEGIN, 0));
    IDirectDrawPalette_Release(palette); IDirectDrawSurface_Release(first); IDirectDrawSurface_Release(third); IDirectDrawSurface_Release(back);
    CHECK(IDirectDrawSurface_Release(front) == 0); CHECK(IDirectDraw_Release(old) == 0); CHECK(GetSystemMetrics(SM_CXSCREEN) != 640);
}

typedef struct { float x, y, z, w; DWORD color, specular; float u, v; } Flat;
static void corners(Flat* v, float l, float t, float r, float b, float z, DWORD c) {
    Flat f[4] = {{l, t, z, 1, c, 0, 0, 0}, {r, t, z, 1, c, 0, 1, 0}, {l, b, z, 1, c, 0, 0, 1}, {r, b, z, 1, c, 0, 1, 1}}; memcpy(v, f, sizeof f);
}
static D3DMATRIX scaled(float s) { D3DMATRIX m; memset(&m, 0, sizeof m); m._11 = m._22 = s; m._33 = m._44 = 1; return m; }
static int kinds;
static HRESULT CALLBACK formats(DDPIXELFORMAT* f, void* context) { (void)context; if (f->dwFlags & DDPF_RGB && f->dwGBitMask == 0x7e0) kinds |= 1; if (f->dwFourCC == MAKEFOURCC('D', 'X', 'T', '1')) kinds |= 2; return D3DENUMRET_OK; }
static HRESULT CALLBACK depths(DDPIXELFORMAT* f, void* context) { (void)context; if (f->dwFlags & DDPF_ZBUFFER && f->dwZBufferBitDepth == 16) kinds |= 4; return D3DENUMRET_OK; }
static HRESULT CALLBACK devices(char* text, char* name, D3DDEVICEDESC7* d, void* context) { (void)context; (void)name; if (text && IsEqualGUID(&d->deviceGUID, &IID_IDirect3DHALDevice) && d->dpcTriCaps.dwSize == 56) kinds |= 8; return D3DENUMRET_OK; }

static void seventh(void) {
    IDirect3D7* d3d; IDirect3DDevice7* d = 0; Flat v[4];
    OK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D7, (void**)&d3d));
    look = surface(64, 64, DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE, RGB32);
    DDPIXELFORMAT z; memset(&z, 0, sizeof z); z.dwSize = sizeof z; z.dwFlags = DDPF_ZBUFFER; z.dwZBufferBitDepth = 16; z.dwZBitMask = 0xffff;
    IDirectDrawSurface7* depth = surface(64, 64, DDSCAPS_ZBUFFER | DDSCAPS_VIDEOMEMORY, z); OK(IDirectDrawSurface7_AddAttachedSurface(look, depth));
    OK(IDirect3D7_EnumDevices(d3d, devices, 0)); OK(IDirect3D7_CreateDevice(d3d, &IID_IDirect3DHALDevice, look, &d)); if (!d) return;
    OK(IDirect3DDevice7_EnumTextureFormats(d, formats, 0)); OK(IDirect3D7_EnumZBufferFormats(d3d, &IID_IDirect3DHALDevice, depths, 0)); CHECK(kinds == 15);
    DWORD on; OK(IDirect3DDevice7_GetRenderState(d, D3DRENDERSTATE_ZENABLE, &on)); CHECK(on == 1);
    D3DDEVICEDESC7 caps; OK(IDirect3DDevice7_GetCaps(d, &caps)); CHECK(caps.dwMaxTextureWidth >= 2048 && caps.wMaxTextureBlendStages == 8);
    // Parts of depth buffers: on the graphics card, inside of one, and in another size
    IDirectDrawSurface7* deep = surface(64, 64, DDSCAPS_ZBUFFER | DDSCAPS_VIDEOMEMORY, z); DDBLTFX far_away; memset(&far_away, 0, sizeof far_away); far_away.dwSize = sizeof far_away;
    far_away.dwFillDepth = 0x8000; OK(IDirectDrawSurface7_Blt(deep, 0, 0, 0, DDBLT_DEPTHFILL | DDBLT_WAIT, &far_away)); far_away.dwFillDepth = 0x2000; OK(IDirectDrawSurface7_Blt(depth, 0, 0, 0, DDBLT_DEPTHFILL | DDBLT_WAIT, &far_away));
    RECT some = {8, 8, 16, 16}, there = {32, 32, 40, 40}, wide = {0, 0, 16, 16}, tiny = {0, 0, 4, 4}; OK(IDirectDrawSurface7_Blt(depth, &there, deep, &some, DDBLT_WAIT, 0));
    CHECK(raw(depth, 33, 33) == 0x8000 && raw(depth, 31, 33) == 0x2000 && raw(depth, 40, 39) == 0x2000); OK(IDirectDrawSurface7_Blt(depth, &some, depth, &there, DDBLT_WAIT, 0)); CHECK(raw(depth, 8, 15) == 0x8000 && raw(depth, 7, 8) == 0x2000);
    OK(IDirectDrawSurface7_Blt(deep, &wide, depth, &some, DDBLT_WAIT, 0)); OK(IDirectDrawSurface7_Blt(deep, &there, depth, &tiny, DDBLT_WAIT, 0)); CHECK(raw(deep, 15, 15) == 0x8000 && raw(deep, 39, 39) == 0x2000); IDirectDrawSurface7_Release(deep);
    // To other formats of depth and back
    DDPIXELFORMAT z24 = z, z32 = z; z24.dwZBufferBitDepth = z32.dwZBufferBitDepth = 32; z24.dwZBitMask = 0xffffff; z32.dwZBitMask = 0xffffffff;
    IDirectDrawSurface7 *d24 = surface(64, 64, DDSCAPS_ZBUFFER | DDSCAPS_VIDEOMEMORY, z24), *d32 = surface(64, 64, DDSCAPS_ZBUFFER | DDSCAPS_VIDEOMEMORY, z32);
    OK(IDirectDrawSurface7_Blt(d24, 0, depth, 0, DDBLT_WAIT, 0)); CHECK((raw(d24, 8, 15) & 0xffffff) == 0x800080 && (raw(d24, 1, 1) & 0xffffff) == 0x200020);
    OK(IDirectDrawSurface7_Blt(d32, 0, d24, 0, DDBLT_WAIT, 0)); CHECK(raw(d32, 8, 15) >> 12 == 0x80008 && raw(d32, 1, 1) >> 12 == 0x20002);
    far_away.dwFillDepth = 0xc0000000; OK(IDirectDrawSurface7_Blt(d32, 0, 0, 0, DDBLT_DEPTHFILL | DDBLT_WAIT, &far_away)); CHECK(raw(d32, 5, 5) - 0xbffffff0 < 0x20);
    OK(IDirectDrawSurface7_Blt(depth, &tiny, d32, &tiny, DDBLT_WAIT, 0)); CHECK(raw(depth, 1, 1) >= 0xbffe && raw(depth, 1, 1) <= 0xc000 && raw(depth, 5, 5) == 0x2000);
    IDirectDrawSurface7_Release(d24); IDirectDrawSurface7_Release(d32);
    OK(IDirect3DDevice7_BeginScene(d)); OK(IDirect3DDevice7_Clear(d, 0, 0, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER, 0x204060, 1, 0)); PIXEL(5, 5, 0x204060);
    // In front of each other
    corners(v, 10, 10, 30, 30, 0.5f, 0xffff0000); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0));
    corners(v, 20, 20, 40, 40, 0.7f, 0xff00ff00); WORD order[6] = {0, 1, 2, 2, 1, 3}; OK(IDirect3DDevice7_DrawIndexedPrimitive(d, D3DPT_TRIANGLELIST, D3DFVF_TLVERTEX, v, 4, order, 6, 0));
    PIXEL(10, 10, 0xff0000); PIXEL(25, 25, 0xff0000); PIXEL(35, 35, 0x00ff00); PIXEL(40, 40, 0x204060);
    // A texture whose green texels are left out
    IDirectDrawSurface7* t = surface(8, 8, DDSCAPS_TEXTURE, RGB16); RECT half = {4, 0, 8, 8}; DDCOLORKEY key = {0x7e0, 0x7e0};
    fill(t, 0, 0x1f); fill(t, &half, 0x7e0); OK(IDirectDrawSurface7_SetColorKey(t, DDCKEY_SRCBLT, &key)); OK(IDirect3DDevice7_SetTexture(d, 0, t));
    OK(IDirect3DDevice7_SetRenderState(d, D3DRENDERSTATE_COLORKEYENABLE, 1)); corners(v, 0, 40, 64, 64, 0, 0xffffffff);
    OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); PIXEL(5, 50, 0x0000ff); PIXEL(50, 50, 0x204060);
    OK(IDirect3DDevice7_SetRenderState(d, D3DRENDERSTATE_COLORKEYENABLE, 0)); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); PIXEL(50, 50, 0x00ff00);
    // The program changes the texture while it is in use
    fill(t, 0, 0xffff); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); PIXEL(50, 50, 0xffffff);
    // Copies on top of what has been drawn
    IDirectDrawSurface7* icon = surface(8, 8, DDSCAPS_OFFSCREENPLAIN, RGB32); RECT at = {0, 0, 16, 16}, corner = {60, 0, 64, 4}; fill(icon, 0, 0x123456); put(icon, 0, 0, 0xff00ff);
    OK(IDirectDrawSurface7_Blt(look, &at, icon, 0, DDBLT_WAIT, 0)); OK(IDirect3DDevice7_Clear(d, 1, (D3DRECT*)&corner, D3DCLEAR_TARGET, 0xffff00, 1, 0));
    PIXEL(1, 1, 0xff00ff); PIXEL(8, 8, 0x123456); PIXEL(62, 2, 0xffff00); PIXEL(59, 2, 0x204060);
    // Light from the front, in a block of settings
    OK(IDirect3DDevice7_SetTexture(d, 0, 0)); DWORD block;
    OK(IDirect3DDevice7_BeginStateBlock(d)); OK(IDirect3DDevice7_SetRenderState(d, D3DRENDERSTATE_ZENABLE, 0)); OK(IDirect3DDevice7_SetTexture(d, 0, t)); OK(IDirect3DDevice7_EndStateBlock(d, &block));
    IDirectDrawSurface7* now; OK(IDirect3DDevice7_GetTexture(d, 0, &now)); CHECK(!now); OK(IDirect3DDevice7_ApplyStateBlock(d, block)); OK(IDirect3DDevice7_GetTexture(d, 0, &now)); CHECK(now == t); IDirectDrawSurface7_Release(now);
    OK(IDirect3DDevice7_GetRenderState(d, D3DRENDERSTATE_ZENABLE, &on)); CHECK(on == 0); OK(IDirect3DDevice7_DeleteStateBlock(d, block)); OK(IDirect3DDevice7_SetTexture(d, 0, 0));
    D3DLIGHT7 light; memset(&light, 0, sizeof light); light.dltType = D3DLIGHT_DIRECTIONAL; light.dcvDiffuse.r = light.dcvDiffuse.g = 1; light.dvDirection.z = 1;
    D3DMATERIAL7 m; memset(&m, 0, sizeof m); m.diffuse.r = 1; m.diffuse.g = 0.5f; m.diffuse.b = 1;
    OK(IDirect3DDevice7_SetLight(d, 0, &light)); OK(IDirect3DDevice7_LightEnable(d, 0, 1)); OK(IDirect3DDevice7_SetMaterial(d, &m));
    D3DMATRIX small = scaled(0.5f); OK(IDirect3DDevice7_SetTransform(d, D3DTRANSFORMSTATE_WORLD, &small));
    D3DVERTEX solid[4]; memset(solid, 0, sizeof solid);
    for (int i = 0; i < 4; i++) { solid[i].x = i & 1 ? 1 : -1; solid[i].y = i & 2 ? -1 : 1; solid[i].z = 0.5f; solid[i].nz = -1; }
    // Through a buffer
    IDirect3DVertexBuffer7* vb; D3DVERTEXBUFFERDESC bd = {sizeof bd, 0, D3DFVF_VERTEX, 4}; void* to; DWORD size;
    OK(IDirect3D7_CreateVertexBuffer(d3d, &bd, &vb, 0)); OK(IDirect3DVertexBuffer7_Lock(vb, 0, &to, &size)); CHECK(size == sizeof solid); memcpy(to, solid, sizeof solid); OK(IDirect3DVertexBuffer7_Unlock(vb));
    OK(IDirect3DDevice7_DrawPrimitiveVB(d, D3DPT_TRIANGLESTRIP, vb, 0, 4, 0)); PIXEL(32, 32, 0xff8000); PIXEL(17, 17, 0xff8000); PIXEL(47, 47, 0xff8000); PIXEL(50, 50, 0xffffff);
    // The same vertices in memory, moved to their place and lit
    IDirect3DVertexBuffer7* moved; D3DTLVERTEX* tl; bd.dwFVF = D3DFVF_TLVERTEX; OK(IDirect3D7_CreateVertexBuffer(d3d, &bd, &moved, 0)); OK(IDirect3DVertexBuffer7_ProcessVertices(moved, D3DVOP_TRANSFORM | D3DVOP_LIGHT, 0, 4, vb, 0, d, 0));
    OK(IDirect3DVertexBuffer7_Lock(moved, 0, (void**)&tl, 0)); CHECK(CLOSE_TO(tl[0].sx, 16) && CLOSE_TO(tl[0].sy, 16) && CLOSE_TO(tl[3].sx, 48) && CLOSE_TO(tl[3].sy, 48) && CLOSE_TO(tl[3].sz, 0.5f) && CLOSE_TO(tl[3].rhw, 1) && (tl[0].color & 0xffffff) == 0xff8000); OK(IDirect3DVertexBuffer7_Unlock(moved));
    OK(IDirect3DVertexBuffer7_ProcessVertices(moved, D3DVOP_TRANSFORM, 0, 4, vb, 0, d, 0)); OK(IDirect3DVertexBuffer7_Lock(moved, 0, (void**)&tl, 0)); CHECK((tl[0].color & 0xffffff) == 0xffffff); OK(IDirect3DVertexBuffer7_Unlock(moved)); IDirect3DVertexBuffer7_Release(moved);
    // Parts of vertices in different places
    float places[4][3]; DWORD colors[4]; D3DDRAWPRIMITIVESTRIDEDDATA parts; memset(&parts, 0, sizeof parts);
    for (int i = 0; i < 4; i++) { places[i][0] = solid[i].x; places[i][1] = solid[i].y; places[i][2] = 0.5f; colors[i] = 0xff0080ff; }
    parts.position.lpvData = places; parts.position.dwStride = 12; parts.diffuse.lpvData = colors; parts.diffuse.dwStride = 4;
    OK(IDirect3DDevice7_SetRenderState(d, D3DRENDERSTATE_LIGHTING, 0)); OK(IDirect3DDevice7_DrawPrimitiveStrided(d, D3DPT_TRIANGLESTRIP, D3DFVF_XYZ | D3DFVF_DIFFUSE, &parts, 4, 0)); PIXEL(32, 32, 0x0080ff);
    OK(IDirect3DDevice7_EndScene(d));
    IDirect3DVertexBuffer7_Release(vb); IDirectDrawSurface7_Release(icon); IDirectDrawSurface7_Release(t); CHECK(IDirect3DDevice7_Release(d) == 0);
    OK(IDirectDrawSurface7_DeleteAttachedSurface(look, 0, depth)); IDirectDrawSurface7_Release(depth); IDirect3D7_Release(d3d); IDirectDrawSurface7_Release(look);
}

// A picture whose pixels are numbers of a palette
static void with_palette(void) {
    IDirect3D7* d3d; IDirect3DDevice7* d = 0; IDirectDrawPalette* palette; PALETTEENTRY e[256]; Flat v[4]; memset(e, 0, sizeof e); e[7].peRed = 255; e[9].peGreen = 200;
    OK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D7, (void**)&d3d)); IDirectDrawSurface7* s = surface(32, 32, DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE, rgb(8, 0, 0, 0, 0));
    OK(IDirectDraw7_CreatePalette(dd, DDPCAPS_8BIT | DDPCAPS_ALLOW256, e, &palette, 0)); OK(IDirectDrawSurface7_SetPalette(s, palette)); fill(s, 0, 9);
    OK(IDirect3D7_CreateDevice(d3d, &IID_IDirect3DRGBDevice, s, &d)); if (!d) return;
    OK(IDirect3DDevice7_BeginScene(d)); corners(v, 8, 8, 24, 24, 0, 0xfff00000); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); OK(IDirect3DDevice7_EndScene(d));
    CHECK(raw(s, 10, 10) == 7 && raw(s, 2, 2) == 9 && raw(s, 24, 24) == 9); fill(s, 0, 7); CHECK(raw(s, 2, 2) == 7);
    // What was drawn follows the palette, also when two entries trade their colours.
    fill(s, 0, 9); OK(IDirect3DDevice7_BeginScene(d)); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); OK(IDirect3DDevice7_EndScene(d));
    PALETTEENTRY swapped = e[7]; e[7] = e[9]; e[9] = swapped; OK(IDirectDrawPalette_SetEntries(palette, 0, 0, 256, e));
    IDirectDrawSurface7* shown = surface(32, 32, DDSCAPS_OFFSCREENPLAIN, RGB32); OK(IDirectDrawSurface7_Blt(shown, 0, s, 0, DDBLT_WAIT, 0));
    CHECK((raw(shown, 10, 10) & 0xffffff) == 0x00c800 && (raw(shown, 2, 2) & 0xffffff) == 0xff0000); CHECK(raw(s, 10, 10) == 7 && raw(s, 2, 2) == 9); IDirectDrawSurface7_Release(shown);
    RECT small = {0, 0, 4, 4}; OK(IDirect3DDevice7_BeginScene(d)); corners(v, 20, 20, 30, 30, 0, 0xfff00000); OK(IDirect3DDevice7_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_TLVERTEX, v, 4, 0)); OK(IDirect3DDevice7_EndScene(d));
    fill(s, &small, 3); CHECK(raw(s, 1, 1) != 9 && raw(s, 10, 10) == 7 && raw(s, 27, 27) == 9 && raw(s, 5, 5) == 9);
    IDirect3DDevice7_Release(d); IDirectDrawPalette_Release(palette); IDirectDrawSurface7_Release(s); IDirect3D7_Release(d3d);
}

// The versions before: viewports, lights and materials are objects.
static void third(void) {
    IDirect3D3* d3d; IDirect3DDevice3* d = 0; IDirect3DViewport3* view; IDirect3DMaterial3* m; IDirect3DLight* light; IDirectDrawSurface4* target; D3DMATERIALHANDLE number;
    OK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D3, (void**)&d3d)); look = surface(64, 64, DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE, RGB32);
    OK(IDirectDrawSurface7_QueryInterface(look, &IID_IDirectDrawSurface4, (void**)&target));
    OK(IDirect3D3_CreateDevice(d3d, &IID_IDirect3DHALDevice, target, &d, 0)); if (!d) return;
    OK(IDirect3D3_CreateViewport(d3d, &view, 0)); OK(IDirect3DDevice3_AddViewport(d, view));
    D3DVIEWPORT2 v = {sizeof v, 0, 0, 64, 64, -2, 2, 4, 4, 0, 1}; OK(IDirect3DViewport3_SetViewport2(view, &v)); OK(IDirect3DDevice3_SetCurrentViewport(d, view));
    RECT whole = {0, 0, 64, 64}; OK(IDirect3DViewport3_Clear2(view, 1, (D3DRECT*)&whole, D3DCLEAR_TARGET, 0x102030, 1, 0)); PIXEL(5, 5, 0x102030);
    OK(IDirect3D3_CreateMaterial(d3d, &m, 0)); D3DMATERIAL data; memset(&data, 0, sizeof data); data.dwSize = sizeof data; data.diffuse.r = 1; data.ambient.b = 1;
    OK(IDirect3DMaterial3_SetMaterial(m, &data)); OK(IDirect3DMaterial3_GetHandle(m, d, &number)); OK(IDirect3DDevice3_SetLightState(d, D3DLIGHTSTATE_MATERIAL, number)); OK(IDirect3DDevice3_SetLightState(d, D3DLIGHTSTATE_AMBIENT, 0x808080));
    OK(IDirect3D3_CreateLight(d3d, &light, 0)); D3DLIGHT l; memset(&l, 0, sizeof l); l.dwSize = sizeof l; l.dltType = D3DLIGHT_DIRECTIONAL; l.dcvColor.r = 1; l.dvDirection.z = 1;
    OK(IDirect3DLight_SetLight(light, &l)); OK(IDirect3DViewport3_AddLight(view, light));
    D3DVERTEX solid[4]; memset(solid, 0, sizeof solid);
    for (int i = 0; i < 4; i++) { solid[i].x = i & 1 ? 1 : -1; solid[i].y = i & 2 ? -1 : 1; solid[i].z = 0.5f; solid[i].nz = -1; }
    OK(IDirect3DDevice3_BeginScene(d)); OK(IDirect3DDevice3_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, D3DFVF_VERTEX, solid, 4, 0)); OK(IDirect3DDevice3_EndScene(d));
    PIXEL(32, 32, 0xff0080); PIXEL(17, 17, 0xff0080); PIXEL(14, 14, 0x102030); PIXEL(50, 50, 0x102030);
    D3DLIGHTINGELEMENT in[2] = {{{{0}, {0}, {0.5f}}, {{0}, {0}, {-1}}}, {{{0}, {0}, {0.5f}}, {{0}, {0}, {1}}}}; D3DTLVERTEX out[2]; memset(out, 0, sizeof out); D3DLIGHTDATA lights = {sizeof lights, in, sizeof *in, out, sizeof *out};
    OK(IDirect3DViewport3_LightElements(view, 2, &lights)); CHECK((out[0].color & 0xffffff) == 0xff0080 && (out[1].color & 0xffffff) == 0x000080 && out[0].sx == 0);
    OK(IDirect3DDevice3_Begin(d, D3DPT_TRIANGLEFAN, D3DFVF_TLVERTEX, 0)); Flat f[4]; corners(f, 0, 0, 8, 8, 0, 0xffffff00);
    OK(IDirect3DDevice3_Vertex(d, &f[0])); OK(IDirect3DDevice3_Vertex(d, &f[1])); OK(IDirect3DDevice3_Vertex(d, &f[3])); OK(IDirect3DDevice3_Vertex(d, &f[2])); OK(IDirect3DDevice3_End(d, 0)); PIXEL(4, 4, 0xffff00);
    IDirect3DLight_Release(light); IDirect3DMaterial3_Release(m); IDirect3DDevice3_Release(d); IDirect3DViewport3_Release(view); IDirectDrawSurface4_Release(target); IDirectDrawSurface7_Release(look); IDirect3D3_Release(d3d);
}
static void first(void) {
    IDirect3D* d3d; IDirect3DDevice* d = 0; IDirectDrawSurface* target; IDirect3DViewport* view; IDirect3DExecuteBuffer* b; IDirect3DTexture* texture; D3DTEXTUREHANDLE number; D3DMATRIXHANDLE world;
    OK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D, (void**)&d3d)); look = surface(64, 64, DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE, RGB32); fill(look, 0, 0x404040);
    OK(IDirectDrawSurface7_QueryInterface(look, &IID_IDirectDrawSurface, (void**)&target)); OK(IDirectDrawSurface_QueryInterface(target, &IID_IDirect3DHALDevice, (void**)&d)); if (!d) return;
    OK(IDirect3D_CreateViewport(d3d, &view, 0)); OK(IDirect3DDevice_AddViewport(d, view)); D3DVIEWPORT v = {sizeof v, 0, 0, 64, 64, 32, 32, 1, 1, 0, 1}; OK(IDirect3DViewport_SetViewport(view, &v));
    IDirectDrawSurface7* t = surface(8, 8, DDSCAPS_TEXTURE, RGB16); fill(t, 0, 0x7e0); OK(IDirectDrawSurface7_QueryInterface(t, &IID_IDirect3DTexture, (void**)&texture)); OK(IDirect3DTexture_GetHandle(texture, d, &number));
    D3DMATRIX half = scaled(0.5f); OK(IDirect3DDevice_CreateMatrix(d, &world)); OK(IDirect3DDevice_SetMatrix(d, world, &half));
    D3DEXECUTEBUFFERDESC desc; memset(&desc, 0, sizeof desc); desc.dwSize = sizeof desc; desc.dwFlags = D3DDEB_BUFSIZE; desc.dwBufferSize = 1024;
    OK(IDirect3DDevice_CreateExecuteBuffer(d, &desc, &b, 0)); OK(IDirect3DExecuteBuffer_Lock(b, &desc)); CHECK(desc.lpData && desc.dwBufferSize == 1024);
    D3DLVERTEX* lit = desc.lpData; memset(lit, 0, 1024);
    for (int i = 0; i < 4; i++) { lit[i].x = i & 1 ? 1 : -1; lit[i].y = i & 2 ? -1 : 1; lit[i].z = 0.5f; lit[i].color = 0xffffffff; }
    char* p = (char*)(lit + 4); char* start = p;
#define COMMAND(op, size, n) do { D3DINSTRUCTION i = {op, size, n}; memcpy(p, &i, 4); p += 4; } while (0)
#define PAIR(a, c) do { DWORD x_[2] = {a, c}; memcpy(p, x_, 8); p += 8; } while (0)
    COMMAND(D3DOP_STATETRANSFORM, 8, 1); PAIR(D3DTRANSFORMSTATE_WORLD, world);
    COMMAND(D3DOP_STATERENDER, 8, 2); PAIR(D3DRENDERSTATE_TEXTUREHANDLE, number); PAIR(D3DRENDERSTATE_CULLMODE, D3DCULL_NONE);
    COMMAND(D3DOP_PROCESSVERTICES, sizeof(D3DPROCESSVERTICES), 1); D3DPROCESSVERTICES pv = {D3DPROCESSVERTICES_TRANSFORM, 0, 0, 4, 0}; memcpy(p, &pv, sizeof pv); p += sizeof pv;
    COMMAND(D3DOP_TRIANGLE, sizeof(D3DTRIANGLE), 2); WORD triangles[8] = {0, 1, 2, 0, 2, 1, 3, 0}; memcpy(p, triangles, 16); p += 16;
    COMMAND(D3DOP_EXIT, 0, 0); OK(IDirect3DExecuteBuffer_Unlock(b));
    D3DEXECUTEDATA data; memset(&data, 0, sizeof data); data.dwSize = sizeof data; data.dwVertexCount = 4; data.dwInstructionOffset = start - (char*)lit; data.dwInstructionLength = p - start; OK(IDirect3DExecuteBuffer_SetExecuteData(b, &data));
    OK(IDirect3DDevice_BeginScene(d)); OK(IDirect3DDevice_Execute(d, b, view, D3DEXECUTE_CLIPPED)); OK(IDirect3DDevice_EndScene(d));
    PIXEL(32, 32, 0x00ff00); PIXEL(17, 17, 0x00ff00); PIXEL(47, 47, 0x00ff00); PIXEL(10, 10, 0x404040);
    // Which triangles are at a place, without drawing
    D3DRECT place = {{20}, {20}, {0}, {0}}; D3DPICKRECORD found[2]; DWORD picks = 2; fill(look, 0, 0x404040); OK(IDirect3DDevice_Pick(d, b, view, 0, &place)); PIXEL(32, 32, 0x404040);
    OK(IDirect3DDevice_GetPickRecords(d, &picks, found)); CHECK(picks == 1 && found[0].bOpcode == D3DOP_TRIANGLE && found[0].dwOffset == (char*)p - 4 - 16 - (char*)lit && CLOSE_TO(found[0].dvZ, 0.5f));
    place.x1 = 5; OK(IDirect3DDevice_Pick(d, b, view, 0, &place)); OK(IDirect3DDevice_GetPickRecords(d, &picks, 0)); CHECK(picks == 0);
    IDirect3DExecuteBuffer_Release(b); IDirect3DTexture_Release(texture); IDirectDrawSurface7_Release(t); IDirect3DDevice_Release(d); IDirect3DViewport_Release(view);
    IDirectDrawSurface_Release(target); IDirectDrawSurface7_Release(look); IDirect3D_Release(d3d);
}

static IDirectDrawSurface7* found[16]; static int listed;
static HRESULT WINAPI note(IDirectDrawSurface7* s, DDSURFACEDESC2* d, void* context) { if (listed < 16) found[listed++] = s; if (s) IDirectDrawSurface7_Release(s); CHECK(d->dwSize == sizeof *d && context == &listed); return DDENUMRET_OK; }
// Lists of surfaces, two surfaces with the same pixels, and pictures over the screen.
static void overlays(HWND w) {
    IDirectDrawSurface7 *a = surface(16, 8, DDSCAPS_OFFSCREENPLAIN, RGB32), *b = surface(20, 8, DDSCAPS_OFFSCREENPLAIN, RGB16), *twin;
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); d.dwSize = sizeof d; d.dwFlags = DDSD_WIDTH; d.dwWidth = 20;
    listed = 0; OK(IDirectDraw7_EnumSurfaces(dd, DDENUMSURFACES_DOESEXIST | DDENUMSURFACES_ALL, 0, &listed, note)); CHECK(listed == 2);
    listed = 0; OK(IDirectDraw7_EnumSurfaces(dd, DDENUMSURFACES_DOESEXIST | DDENUMSURFACES_MATCH, &d, &listed, note)); CHECK(listed == 1 && found[0] == b);
    listed = 0; OK(IDirectDraw7_EnumSurfaces(dd, DDENUMSURFACES_DOESEXIST | DDENUMSURFACES_NOMATCH, &d, &listed, note)); CHECK(listed == 1 && found[0] == a);
    DDCOLORKEY key = {0x123456, 0x123456}, other; fill(a, 0, 0); OK(IDirectDraw7_DuplicateSurface(dd, a, &twin)); put(a, 3, 3, 0xabcdef); CHECK((raw(twin, 3, 3) & 0xffffff) == 0xabcdef);
    OK(IDirectDrawSurface7_SetColorKey(twin, DDCKEY_SRCBLT, &key)); CHECK(IDirectDrawSurface7_GetColorKey(a, DDCKEY_SRCBLT, &other) == DDERR_NOCOLORKEY);
    IDirectDrawSurface7_Release(a); CHECK((raw(twin, 3, 3) & 0xffffff) == 0xabcdef); IDirectDrawSurface7_Release(twin);

    DDCAPS caps; memset(&caps, 0, sizeof caps); caps.dwSize = sizeof caps; OK(IDirectDraw7_GetCaps(dd, &caps, 0)); CHECK(caps.dwCaps & DDCAPS_OVERLAY && caps.dwMaxVisibleOverlays > 1);
    IDirectDrawSurface7 *front, *over, *film, *back; DDSCAPS2 wanted = {DDSCAPS_BACKBUFFER}; LONG x, y;
    memset(&d, 0, sizeof d); d.dwSize = sizeof d; d.dwFlags = DDSD_CAPS; d.ddsCaps.dwCaps = DDSCAPS_PRIMARYSURFACE; OK(IDirectDraw7_CreateSurface(dd, &d, &front, 0));
    DDPIXELFORMAT yuv; memset(&yuv, 0, sizeof yuv); yuv.dwSize = sizeof yuv; yuv.dwFlags = DDPF_FOURCC; yuv.dwFourCC = MAKEFOURCC('Y', 'U', 'Y', '2'); film = surface(32, 16, DDSCAPS_OVERLAY, yuv);
    d.dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT | DDSD_BACKBUFFERCOUNT; d.dwWidth = d.dwHeight = 16; d.dwBackBufferCount = 1; d.ddsCaps.dwCaps = DDSCAPS_OVERLAY | DDSCAPS_FLIP | DDSCAPS_COMPLEX; d.ddpfPixelFormat = RGB16;
    OK(IDirectDraw7_CreateSurface(dd, &d, &over, 0)); OK(IDirectDrawSurface7_GetAttachedSurface(over, &wanted, &back)); fill(over, 0, 0xf800); fill(back, 0, 0x7e0); OK(IDirectDrawSurface7_Flip(over, 0, DDFLIP_WAIT)); CHECK(raw(over, 1, 1) == 0x7e0);
    RECT to = {100, 50, 132, 82}, wide = {0, 0, 1 << 20, 10}; DDOVERLAYFX fx; memset(&fx, 0, sizeof fx); fx.dwSize = sizeof fx; fx.dckDestColorkey = key;
    CHECK(IDirectDrawSurface7_UpdateOverlay(b, 0, front, &to, DDOVER_SHOW, 0) == DDERR_NOTAOVERLAYSURFACE && IDirectDrawSurface7_GetOverlayPosition(over, &x, &y) == DDERR_OVERLAYNOTVISIBLE);
    CHECK(IDirectDrawSurface7_UpdateOverlay(over, 0, front, &wide, DDOVER_SHOW, 0) == DDERR_INVALIDRECT && IDirectDrawSurface7_UpdateOverlay(over, 0, front, &to, DDOVER_SHOW | DDOVER_KEYDEST, 0) == DDERR_NOCOLORKEY);
    OK(IDirectDrawSurface7_UpdateOverlay(over, 0, front, &to, DDOVER_SHOW | DDOVER_KEYDESTOVERRIDE, &fx)); OK(IDirectDrawSurface7_UpdateOverlay(film, 0, front, &to, DDOVER_SHOW, 0));
    OK(IDirectDrawSurface7_SetOverlayPosition(over, 10, 20)); OK(IDirectDrawSurface7_GetOverlayPosition(over, &x, &y)); CHECK(x == 10 && y == 20 && IDirectDrawSurface7_SetOverlayPosition(over, -1, 0) == DDERR_INVALIDPOSITION);
    listed = 0; OK(IDirectDrawSurface7_EnumOverlayZOrders(front, 0, &listed, note)); CHECK(listed == 2 && found[0] == over && found[1] == film);
    OK(IDirectDrawSurface7_UpdateOverlayZOrder(over, 4, film)); listed = 0; OK(IDirectDrawSurface7_EnumOverlayZOrders(front, 1, &listed, note)); CHECK(listed == 2 && found[0] == over);
    Sleep(50); OK(IDirectDrawSurface7_UpdateOverlay(over, 0, front, 0, DDOVER_HIDE, 0)); CHECK(IDirectDrawSurface7_GetOverlayPosition(over, &x, &y) == DDERR_OVERLAYNOTVISIBLE);
    IDirectDrawSurface7_Release(back); IDirectDrawSurface7_Release(over); IDirectDrawSurface7_Release(film); IDirectDrawSurface7_Release(b); IDirectDrawSurface7_Release(front);
}

// What programs of that time used next to DirectDraw: small modes without it, files with sounds, and shapes of fonts.
static void others(void) {
    DEVMODEA m; memset(&m, 0, sizeof m); m.dmSize = sizeof m; m.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL; m.dmPelsWidth = 640; m.dmPelsHeight = 480; m.dmBitsPerPel = 16;
    CHECK(ChangeDisplaySettingsA(&m, CDS_FULLSCREEN) == DISP_CHANGE_SUCCESSFUL && GetSystemMetrics(SM_CYSCREEN) == 480); ChangeDisplaySettingsA(0, 0); CHECK(GetSystemMetrics(SM_CYSCREEN) != 480);
    char name[MAX_PATH], data[6]; GetTempPathA(sizeof name, name); lstrcatA(name, "suttung_mmio_test.wav");
    HMMIO f = mmioOpenA(name, 0, MMIO_CREATE | MMIO_READWRITE); MMCKINFO riff, part; CHECK(f != 0);
    memset(&riff, 0, sizeof riff); memset(&part, 0, sizeof part); riff.fccType = mmioFOURCC('W', 'A', 'V', 'E');
    OK(mmioCreateChunk(f, &riff, MMIO_CREATERIFF)); part.ckid = mmioFOURCC('f', 'm', 't', ' '); OK(mmioCreateChunk(f, &part, 0)); CHECK(mmioWrite(f, "abc", 3) == 3); OK(mmioAscend(f, &part, 0));
    memset(&part, 0, sizeof part); part.ckid = mmioStringToFOURCCA("DATA", 0); OK(mmioCreateChunk(f, &part, 0)); CHECK(mmioWrite(f, "hello!", 6) == 6); OK(mmioAscend(f, &part, 0)); OK(mmioAscend(f, &riff, 0)); OK(mmioClose(f, 0));
    f = mmioOpenA(name, 0, MMIO_READ | MMIO_ALLOCBUF); memset(&riff, 0, sizeof riff); riff.fccType = mmioFOURCC('W', 'A', 'V', 'E'); OK(mmioDescend(f, &riff, 0, MMIO_FINDRIFF)); CHECK(riff.cksize == 4 + 8 + 4 + 8 + 6);
    part.ckid = mmioFOURCC('D', 'A', 'T', 'A'); OK(mmioDescend(f, &part, &riff, MMIO_FINDCHUNK)); CHECK(part.cksize == 6 && part.dwDataOffset == 32);
    MMIOINFO info; memset(&info, 0, sizeof info); OK(mmioGetInfo(f, &info, 0)); CHECK(info.pchEndRead - info.pchNext == 6 && info.pchNext[1] == 'e'); info.pchNext += 2; OK(mmioSetInfo(f, &info, 0));
    CHECK(mmioRead(f, data, 6) == 4 && data[0] == 'l' && data[3] == '!'); OK(mmioAscend(f, &part, 0)); CHECK(mmioDescend(f, &part, &riff, 0) == MMIOERR_CHUNKNOTFOUND && mmioSeek(f, 0, SEEK_END) == 38); OK(mmioClose(f, 0)); DeleteFileA(name);
    HDC dc = CreateCompatibleDC(0); static char room[1024]; OUTLINETEXTMETRICA* o = (void*)room; TEXTMETRICA t; SelectObject(dc, GetStockObject(DEFAULT_GUI_FONT)); GetTextMetricsA(dc, &t);
    UINT size = GetOutlineTextMetricsA(dc, 0, 0); CHECK(size > sizeof *o && size < sizeof room && GetOutlineTextMetricsA(dc, size, o) == size && o->otmSize == size);
    CHECK(o->otmTextMetrics.tmHeight == t.tmHeight && o->otmEMSquare == 2048 && o->otmAscent == t.tmAscent && o->otmDescent == -t.tmDescent && o->otmsUnderscoreSize >= 1); char face[64]; GetTextFaceA(dc, 64, face); CHECK(!lstrcmpA(room + (size_t)o->otmpFaceName, face)); DeleteDC(dc);
}

static void run(void) {
    HWND w = window(64, 64);
    others();
    screen(w);
    OK(DirectDrawCreateEx(0, (void**)&dd, &IID_IDirectDraw7, 0)); OK(IDirectDraw7_SetCooperativeLevel(dd, w, DDSCL_NORMAL));
    copies();
    // A frame for a part of the screen
    DDSURFACEDESC2 d; memset(&d, 0, sizeof d); d.dwSize = sizeof d; d.dwFlags = DDSD_CAPS; d.ddsCaps.dwCaps = DDSCAPS_PRIMARYSURFACE; IDirectDrawSurface7* front; IDirectDrawClipper* clipper; RECT r;
    OK(IDirectDraw7_CreateSurface(dd, &d, &front, 0)); OK(IDirectDraw7_CreateClipper(dd, 0, &clipper, 0)); OK(IDirectDrawClipper_SetHWnd(clipper, 0, w)); OK(IDirectDrawSurface7_SetClipper(front, clipper));
    POINT origin = {0, 0}; ClientToScreen(w, &origin); SetRect(&r, origin.x - 10, origin.y, origin.x + 64, origin.y + 64); fill(front, &r, 0x336699); CHECK((raw(front, origin.x + 5, origin.y + 5) & 0xffffff) == 0x336699);
    IDirectDrawClipper_Release(clipper); IDirectDrawSurface7_Release(front);
    overlays(w);
    seventh(); with_palette(); third(); first();
    CHECK(IDirectDraw7_Release(dd) == 0);
}
