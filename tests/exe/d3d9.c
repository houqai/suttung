// Draws with Direct3D 9 and looks at the pixels.
#define COBJMACROS
#include "old3d.h"
#include <d3d9.h>

static IDirect3DDevice9* d;
static IDirect3DSurface9* copy;

static unsigned pixel_of(IDirect3DSurface9* target, int x, int y) {
    OK(IDirect3DDevice9_GetRenderTargetData(d, target, copy));
    D3DLOCKED_RECT r;
    OK(IDirect3DSurface9_LockRect(copy, &r, 0, D3DLOCK_READONLY));
    unsigned c = *(unsigned*)((char*)r.pBits + y * r.Pitch + x * 4);
    IDirect3DSurface9_UnlockRect(copy);
    return c;
}
static unsigned pixel(int x, int y) {
    IDirect3DSurface9* back;
    OK(IDirect3DDevice9_GetRenderTarget(d, 0, &back));
    unsigned c = pixel_of(back, x, y);
    IDirect3DSurface9_Release(back);
    return c;
}
typedef struct { float x, y, z, w; DWORD color; float u, v; } Flat;
#define FLAT (D3DFVF_XYZRHW | D3DFVF_DIFFUSE | D3DFVF_TEX1)
static void rect(float l, float t, float r, float b, float z, DWORD color) {
    Flat v[4] = {{l, t, z, 1, color, 0, 0}, {r, t, z, 1, color, 1, 0}, {l, b, z, 1, color, 0, 1}, {r, b, z, 1, color, 1, 1}};
    OK(IDirect3DDevice9_SetFVF(d, FLAT));
    OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLESTRIP, 2, v, sizeof *v));
}
static void clear(DWORD color) { OK(IDirect3DDevice9_Clear(d, 0, 0, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER | D3DCLEAR_STENCIL, color, 1, 0)); }
static void state(D3DRENDERSTATETYPE s, DWORD v) { OK(IDirect3DDevice9_SetRenderState(d, s, v)); }
static void stage(DWORD i, D3DTEXTURESTAGESTATETYPE s, DWORD v) { OK(IDirect3DDevice9_SetTextureStageState(d, i, s, v)); }

static void textures(void) {
    IDirect3DTexture9* t; D3DLOCKED_RECT r;
    OK(IDirect3DDevice9_CreateTexture(d, 2, 2, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &t, 0));
    OK(IDirect3DTexture9_LockRect(t, 0, &r, 0, 0));
    unsigned* p = r.pBits; unsigned* q = (void*)((char*)r.pBits + r.Pitch);
    p[0] = 0xffff0000; p[1] = 0xff00ff00; q[0] = 0xff0000ff; q[1] = 0xffffffff;
    OK(IDirect3DTexture9_UnlockRect(t, 0));
    OK(IDirect3DDevice9_SetTexture(d, 0, (void*)t));
    clear(0);
    rect(0, 0, 64, 64, 0, 0xffffffff);
    PIXEL(1, 1, 0xff0000); PIXEL(31, 31, 0xff0000); PIXEL(32, 31, 0x00ff00); PIXEL(31, 32, 0x0000ff); PIXEL(63, 63, 0xffffff);
    rect(0, 0, 64, 64, 0, 0xff808080); PIXEL(60, 60, 0x808080);
    // A part that is written later
    RECT part = {1, 1, 2, 2};
    OK(IDirect3DTexture9_LockRect(t, 0, &r, &part, 0)); *(unsigned*)r.pBits = 0xff102030; IDirect3DTexture9_UnlockRect(t, 0);
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(40, 40, 0x102030); PIXEL(40, 10, 0x00ff00);
    // Two stages: the factor is added.
    state(D3DRS_TEXTUREFACTOR, 0xff000040);
    stage(1, D3DTSS_COLOROP, D3DTOP_ADD); stage(1, D3DTSS_COLORARG1, D3DTA_CURRENT); stage(1, D3DTSS_COLORARG2, D3DTA_TFACTOR);
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(40, 40, 0x102070); PIXEL(40, 10, 0x00ff40);
    stage(1, D3DTSS_COLOROP, D3DTOP_DISABLE);
    OK(IDirect3DDevice9_SetTexture(d, 0, 0));
    CHECK(IDirect3DTexture9_Release(t) == 0);

    unsigned short dxt[4] = {0xf800, 0x001f, 0, 0x5555}; // the first two rows are red, the others blue
    OK(IDirect3DDevice9_CreateTexture(d, 4, 4, 1, 0, D3DFMT_DXT1, D3DPOOL_MANAGED, &t, 0));
    OK(IDirect3DTexture9_LockRect(t, 0, &r, 0, 0)); CHECK(r.Pitch == 8); memcpy(r.pBits, dxt, 8); IDirect3DTexture9_UnlockRect(t, 0);
    OK(IDirect3DDevice9_SetTexture(d, 0, (void*)t));
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(10, 10, 0xff0000); PIXEL(10, 50, 0x0000ff);
    OK(IDirect3DDevice9_SetTexture(d, 0, 0)); IDirect3DTexture9_Release(t);
    // Brightness only, with a pool that needs a copy
    IDirect3DTexture9* source;
    OK(IDirect3DDevice9_CreateTexture(d, 4, 4, 0, 0, D3DFMT_L8, D3DPOOL_SYSTEMMEM, &source, 0));
    OK(IDirect3DDevice9_CreateTexture(d, 4, 4, 0, 0, D3DFMT_L8, D3DPOOL_DEFAULT, &t, 0));
    CHECK(IDirect3DTexture9_GetLevelCount(t) == 3);
    OK(IDirect3DTexture9_LockRect(source, 0, &r, 0, 0)); memset(r.pBits, 0x66, r.Pitch * 4); IDirect3DTexture9_UnlockRect(source, 0);
    OK(IDirect3DDevice9_UpdateTexture(d, (void*)source, (void*)t));
    OK(IDirect3DDevice9_SetTexture(d, 0, (void*)t));
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(5, 5, 0x666666);
    OK(IDirect3DDevice9_SetTexture(d, 0, 0)); IDirect3DTexture9_Release(t); IDirect3DTexture9_Release(source);
}
static void blending(void) {
    clear(0x000000ff);
    state(D3DRS_ALPHABLENDENABLE, 1); state(D3DRS_SRCBLEND, D3DBLEND_SRCALPHA); state(D3DRS_DESTBLEND, D3DBLEND_INVSRCALPHA);
    rect(0, 0, 32, 64, 0, 0x80ff0000); PIXEL(5, 5, 0x80007f); PIXEL(40, 5, 0x0000ff);
    state(D3DRS_ALPHABLENDENABLE, 0);
    state(D3DRS_ALPHATESTENABLE, 1); state(D3DRS_ALPHAREF, 0x80); state(D3DRS_ALPHAFUNC, D3DCMP_GREATEREQUAL);
    rect(32, 0, 48, 64, 0, 0x7f00ff00); rect(48, 0, 64, 64, 0, 0x8000ff00); PIXEL(40, 5, 0x0000ff); PIXEL(50, 5, 0x00ff00);
    state(D3DRS_ALPHATESTENABLE, 0);
    // Depth, the stencil, and the parts that are written
    clear(0);
    rect(0, 0, 64, 64, 0.5f, 0xff00ff00); rect(0, 0, 64, 32, 0.6f, 0xffff0000); rect(0, 32, 64, 64, 0.4f, 0xffff0000);
    PIXEL(5, 5, 0x00ff00); PIXEL(5, 40, 0xff0000);
    state(D3DRS_ZENABLE, 0);
    state(D3DRS_STENCILENABLE, 1); state(D3DRS_STENCILPASS, D3DSTENCILOP_REPLACE); state(D3DRS_STENCILREF, 3);
    rect(0, 0, 16, 16, 0, 0xff0000ff);
    state(D3DRS_STENCILFUNC, D3DCMP_EQUAL); state(D3DRS_STENCILPASS, D3DSTENCILOP_KEEP);
    state(D3DRS_COLORWRITEENABLE, D3DCOLORWRITEENABLE_RED);
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(5, 5, 0xff00ff); PIXEL(20, 5, 0x00ff00);
    state(D3DRS_STENCILENABLE, 0); state(D3DRS_STENCILFUNC, D3DCMP_ALWAYS); state(D3DRS_COLORWRITEENABLE, 15); state(D3DRS_ZENABLE, 1);
}
static void clearing(void) {
    clear(0x123456); PIXEL(63, 63, 0x123456);
    D3DRECT parts[2] = {{0, 0, 8, 8}, {20, 20, 30, 30}};
    OK(IDirect3DDevice9_Clear(d, 2, parts, D3DCLEAR_TARGET, 0xffffff, 1, 0));
    PIXEL(7, 7, 0xffffff); PIXEL(8, 8, 0x123456); PIXEL(20, 20, 0xffffff); PIXEL(29, 29, 0xffffff); PIXEL(30, 30, 0x123456);
    D3DVIEWPORT9 v = {32, 0, 32, 32, 0, 1}, all = {0, 0, 64, 64, 0, 1};
    OK(IDirect3DDevice9_SetViewport(d, &v));
    OK(IDirect3DDevice9_Clear(d, 0, 0, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER, 0xff00ff, 0.5f, 0));
    OK(IDirect3DDevice9_SetViewport(d, &all));
    PIXEL(31, 5, 0x123456); PIXEL(32, 5, 0xff00ff); PIXEL(40, 40, 0x123456);
    rect(0, 0, 64, 64, 0.7f, 0xff00ff00); PIXEL(31, 5, 0x00ff00); PIXEL(40, 5, 0xff00ff);
    RECT s = {0, 0, 4, 64};
    OK(IDirect3DDevice9_SetScissorRect(d, &s)); state(D3DRS_SCISSORTESTENABLE, 1);
    rect(0, 0, 64, 64, 0, 0xff0000ff); PIXEL(3, 40, 0x0000ff); PIXEL(4, 40, 0x00ff00);
    state(D3DRS_SCISSORTESTENABLE, 0);
    // The edges of a rectangle lie between pixels
    clear(0); rect(10, 10, 20, 20, 0, 0xffffffff); PIXEL(9, 15, 0); PIXEL(10, 10, 0xffffff); PIXEL(19, 19, 0xffffff); PIXEL(20, 15, 0);
}
static void transforms(void) {
    struct { float x, y, z, nx, ny, nz; } v[3] = {{-1, 1, 0, 0, 0, -1}, {3, 1, 0, 0, 0, -1}, {-1, -3, 0, 0, 0, -1}};
    D3DLIGHT9 light = {D3DLIGHT_DIRECTIONAL, {1, 0.5f, 0, 1}}; light.Direction.z = 1;
    D3DMATERIAL9 m = {{1, 1, 1, 1}}; m.Ambient.b = 1;
    D3DMATRIX world = {{{0.5f, 0, 0, 0, 0, 0.5f, 0, 0, 0, 0, 1, 0, 0, 0, 0.5f, 1}}}, back;
    clear(0);
    OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ | D3DFVF_NORMAL));
    OK(IDirect3DDevice9_SetLight(d, 0, &light)); OK(IDirect3DDevice9_LightEnable(d, 0, TRUE)); OK(IDirect3DDevice9_SetMaterial(d, &m));
    state(D3DRS_AMBIENT, 0x000080);
    OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, v, 24)); PIXEL(5, 5, 0xff8080); PIXEL(60, 5, 0xff8080);
    OK(IDirect3DDevice9_SetTransform(d, D3DTS_WORLD, &world)); OK(IDirect3DDevice9_GetTransform(d, D3DTS_WORLD, &back)); CHECK(back._43 == 0.5f);
    clear(0); OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, v, 24)); PIXEL(5, 5, 0); PIXEL(20, 20, 0xff8080); PIXEL(15, 20, 0);
    // Fog from the depth
    float start = 0, end = 1;
    state(D3DRS_FOGENABLE, 1); state(D3DRS_FOGCOLOR, 0x0000ff); state(D3DRS_FOGTABLEMODE, D3DFOG_LINEAR);
    state(D3DRS_FOGSTART, *(DWORD*)&start); state(D3DRS_FOGEND, *(DWORD*)&end); state(D3DRS_AMBIENT, 0);
    clear(0); OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, v, 24)); PIXEL(20, 20, 0x804080);
    state(D3DRS_FOGENABLE, 0);
    // A plane keeps the left part
    float plane[4] = {-1, 0, 0, 0};
    OK(IDirect3DDevice9_SetClipPlane(d, 0, plane)); state(D3DRS_CLIPPLANEENABLE, 1);
    clear(0); OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, v, 24)); PIXEL(20, 20, 0xff8000); PIXEL(40, 20, 0);
    state(D3DRS_CLIPPLANEENABLE, 0);
    world._11 = world._22 = 1; world._43 = 0; OK(IDirect3DDevice9_SetTransform(d, D3DTS_WORLD, &world));
    OK(IDirect3DDevice9_LightEnable(d, 0, FALSE)); state(D3DRS_LIGHTING, 0);
}
static void buffers(void) {
    IDirect3DVertexBuffer9* vb; IDirect3DIndexBuffer9* ib; void* p;
    struct { float x, y, z; DWORD color; } v[5] = {{0, 0, 0, 0xffff00ff}, {-1, 1, 0, 0xffff00ff}, {1, 1, 0, 0xffff00ff}, {1, -1, 0, 0xffff00ff}, {-1, -1, 0, 0xffff00ff}};
    WORD indices[6] = {9, 0, 1, 2, 3, 4};
    OK(IDirect3DDevice9_CreateVertexBuffer(d, sizeof v, D3DUSAGE_WRITEONLY, 0, D3DPOOL_MANAGED, &vb, 0));
    OK(IDirect3DVertexBuffer9_Lock(vb, 0, 0, &p, 0)); memcpy(p, v, sizeof v); OK(IDirect3DVertexBuffer9_Unlock(vb));
    OK(IDirect3DDevice9_CreateIndexBuffer(d, 12, D3DUSAGE_WRITEONLY | D3DUSAGE_DYNAMIC, D3DFMT_INDEX16, D3DPOOL_DEFAULT, &ib, 0));
    OK(IDirect3DIndexBuffer9_Lock(ib, 0, 0, &p, D3DLOCK_DISCARD)); memcpy(p, indices, 12); OK(IDirect3DIndexBuffer9_Unlock(ib));
    OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ | D3DFVF_DIFFUSE));
    OK(IDirect3DDevice9_SetStreamSource(d, 0, vb, 0, 16)); OK(IDirect3DDevice9_SetIndices(d, ib));
    // The upper, the right and the lower quarter
    clear(0); OK(IDirect3DDevice9_DrawIndexedPrimitive(d, D3DPT_TRIANGLEFAN, 0, 0, 5, 1, 3));
    PIXEL(32, 5, 0xff00ff); PIXEL(60, 32, 0xff00ff); PIXEL(32, 60, 0xff00ff); PIXEL(4, 32, 0);
    clear(0); OK(IDirect3DDevice9_DrawIndexedPrimitive(d, D3DPT_TRIANGLELIST, 0, 0, 5, 1, 1)); PIXEL(32, 5, 0xff00ff); PIXEL(60, 32, 0);
    IDirect3DQuery9* q; DWORD count = 0;
    OK(IDirect3DDevice9_CreateQuery(d, D3DQUERYTYPE_OCCLUSION, &q)); OK(IDirect3DQuery9_Issue(q, D3DISSUE_BEGIN));
    rect(0, 0, 10, 10, 0, 0xffffffff); OK(IDirect3DQuery9_Issue(q, D3DISSUE_END));
    while (IDirect3DQuery9_GetData(q, &count, 4, D3DGETDATA_FLUSH) == S_FALSE) Sleep(1);
    CHECK(count == 100); IDirect3DQuery9_Release(q);
    // Points
    float size = 4; state(D3DRS_POINTSIZE, *(DWORD*)&size);
    OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ | D3DFVF_DIFFUSE)); OK(IDirect3DDevice9_SetStreamSource(d, 0, vb, 0, 16));
    clear(0); OK(IDirect3DDevice9_DrawPrimitive(d, D3DPT_POINTLIST, 0, 1)); PIXEL(31, 31, 0xff00ff); PIXEL(28, 31, 0); PIXEL(36, 31, 0);
    OK(IDirect3DDevice9_SetStreamSource(d, 0, 0, 0, 0)); OK(IDirect3DDevice9_SetIndices(d, 0));
    CHECK(IDirect3DVertexBuffer9_Release(vb) == 0); CHECK(IDirect3DIndexBuffer9_Release(ib) == 0);
}
static void shaders(void) {
    // vs_1_1: dcl_position v0; dcl_texcoord v1; mov oPos, v0; mul oD0, v1, c[a0.x + 1] with a0.x from c0.x
    DWORD vs[] = {0xfffe0101, 0x1f, 0x80000000, 0x900f0000, 0x1f, 0x80000005, 0x900f0001, 1, 0xb0010000, 0xa0000000,
        1, 0xc00f0000, 0x90e40000, 5, 0xd00f0000, 0x90e40001, 0xa0e42001, 0xffff};
    // ps_2_0: dcl v0; def c1, 0, 0, 0.5, 0; add r0, v0, c0; add r0, r0, c1; mov oC0, r0
    DWORD ps[] = {0xffff0200, 0x0200001f, 0x80000000, 0x900f0000, 0x05000051, 0xa00f0001, 0, 0, 0x3f000000, 0,
        0x03000002, 0x800f0000, 0x90e40000, 0xa0e40000, 0x03000002, 0x800f0000, 0x80e40000, 0xa0e40001,
        0x02000001, 0x800f0800, 0x80e40000, 0xffff};
    // ps_1_1: tex t0; mul r0, t0, c0
    DWORD old[] = {0xffff0101, 0x42, 0xb00f0000, 5, 0x800f0000, 0xb0e40000, 0xa0e40000, 0xffff};
    D3DVERTEXELEMENT9 list[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0}, {0, 12, D3DDECLTYPE_D3DCOLOR, 0, D3DDECLUSAGE_TEXCOORD, 0}, D3DDECL_END()};
    struct { float x, y, z; DWORD c; } v[3] = {{-1, 1, 0, 0xffffffff}, {3, 1, 0, 0xffffffff}, {-1, -3, 0, 0xffffffff}};
    float c[3][4] = {{1, 0, 0, 0}, {0, 0, 0, 0}, {1, 0.25f, 0, 1}}, add[4] = {0, 0.25f, 0, 0};
    IDirect3DVertexShader9* a; IDirect3DPixelShader9 *b, *e; IDirect3DVertexDeclaration9* l; UINT size = 0;
    OK(IDirect3DDevice9_CreateVertexShader(d, vs, &a)); OK(IDirect3DDevice9_CreatePixelShader(d, ps, &b));
    OK(IDirect3DDevice9_CreatePixelShader(d, old, &e)); OK(IDirect3DDevice9_CreateVertexDeclaration(d, list, &l));
    OK(IDirect3DVertexShader9_GetFunction(a, 0, &size)); CHECK(size == sizeof vs);
    OK(IDirect3DDevice9_SetVertexDeclaration(d, l)); OK(IDirect3DDevice9_SetVertexShader(d, a)); OK(IDirect3DDevice9_SetPixelShader(d, b));
    OK(IDirect3DDevice9_SetVertexShaderConstantF(d, 0, c[0], 3)); OK(IDirect3DDevice9_SetPixelShaderConstantF(d, 0, add, 1));
    clear(0); OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, v, 16)); PIXEL(30, 30, 0xff8080);
    // Without the vertex shader, but with a texture and an older pixel shader
    OK(IDirect3DDevice9_SetVertexShader(d, 0)); OK(IDirect3DDevice9_SetPixelShader(d, e));
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(5, 5, 0); // no texture is black
    IDirect3DTexture9* t; IDirect3DSurface9 *s, *back;
    OK(IDirect3DDevice9_CreateTexture(d, 64, 64, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &t, 0));
    OK(IDirect3DTexture9_GetSurfaceLevel(t, 0, &s)); OK(IDirect3DDevice9_GetRenderTarget(d, 0, &back));
    OK(IDirect3DDevice9_SetPixelShader(d, 0));
    OK(IDirect3DDevice9_SetRenderTarget(d, 0, s)); clear(0xff00ffff); rect(0, 0, 32, 32, 0, 0xffffffff);
    OK(IDirect3DDevice9_SetRenderTarget(d, 0, back)); OK(IDirect3DDevice9_SetTexture(d, 0, (void*)t)); OK(IDirect3DDevice9_SetPixelShader(d, e));
    float half[4] = {0.5f, 0.5f, 0.5f, 1}; OK(IDirect3DDevice9_SetPixelShaderConstantF(d, 0, half, 1));
    rect(0, 0, 64, 64, 0, 0xffffffff); PIXEL(5, 5, 0x808080); PIXEL(40, 40, 0x008080); PIXEL(31, 31, 0x808080); PIXEL(32, 32, 0x008080);
    OK(IDirect3DDevice9_SetPixelShader(d, 0)); OK(IDirect3DDevice9_SetTexture(d, 0, 0));
    // Copies of parts
    RECT from = {0, 0, 32, 32}, to = {0, 0, 16, 16}, fill = {50, 50, 60, 60};
    clear(0); OK(IDirect3DDevice9_StretchRect(d, s, &from, back, &to, D3DTEXF_POINT)); PIXEL(15, 15, 0xffffff); PIXEL(16, 16, 0);
    OK(IDirect3DDevice9_StretchRect(d, s, 0, back, 0, D3DTEXF_LINEAR)); PIXEL(40, 40, 0x00ffff);
    OK(IDirect3DDevice9_ColorFill(d, back, &fill, 0xffff0000)); PIXEL(50, 50, 0xff0000); PIXEL(60, 60, 0x00ffff);
    IDirect3DSurface9_Release(s); IDirect3DTexture9_Release(t); IDirect3DSurface9_Release(back);
    IDirect3DVertexShader9_Release(a); IDirect3DPixelShader9_Release(b); IDirect3DPixelShader9_Release(e); IDirect3DVertexDeclaration9_Release(l);
}
// Vertices that are moved and lit, but not drawn
static void processing(void) {
    IDirect3DVertexBuffer9 *from, *to; void* p; struct { float x, y, z; DWORD color; float u, v; } v[3] = {{0, 0, 0.5f, 0xff112233, 3, 4}, {-1, 1, 0, 0xff445566, 5, 6}, {1, -1, 1, 0x80778899, 7, 8}};
    struct Moved { float x, y, z, w; DWORD color; float u, v; }* m;
    OK(IDirect3DDevice9_CreateVertexBuffer(d, sizeof v, 0, D3DFVF_XYZ | D3DFVF_DIFFUSE | D3DFVF_TEX1, D3DPOOL_MANAGED, &from, 0)); OK(IDirect3DVertexBuffer9_Lock(from, 0, 0, &p, 0)); memcpy(p, v, sizeof v); OK(IDirect3DVertexBuffer9_Unlock(from));
    OK(IDirect3DDevice9_CreateVertexBuffer(d, 4 * sizeof *m, 0, FLAT, D3DPOOL_SYSTEMMEM, &to, 0)); OK(IDirect3DVertexBuffer9_Lock(to, 0, 0, &p, 0)); memset(p, 0x11, 4 * sizeof *m); OK(IDirect3DVertexBuffer9_Unlock(to));
    OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ | D3DFVF_DIFFUSE | D3DFVF_TEX1)); OK(IDirect3DDevice9_SetStreamSource(d, 0, from, 0, sizeof *v)); state(D3DRS_LIGHTING, 0);
    OK(IDirect3DDevice9_ProcessVertices(d, 1, 2, 2, to, 0, 0)); OK(IDirect3DVertexBuffer9_Lock(to, 0, 0, (void**)&m, D3DLOCK_READONLY));
    CHECK(CLOSE_TO(m[2].x, 0) && CLOSE_TO(m[2].y, 0) && CLOSE_TO(m[2].z, 0) && CLOSE_TO(m[2].w, 1) && m[2].color == 0xff445566 && m[2].u == 5 && m[2].v == 6);
    CHECK(CLOSE_TO(m[3].x, 64) && CLOSE_TO(m[3].y, 64) && CLOSE_TO(m[3].z, 1) && m[3].color == 0x80778899 && m[3].v == 8 && *(DWORD*)&m[1].x == 0x11111111); OK(IDirect3DVertexBuffer9_Unlock(to));
    CHECK(IDirect3DDevice9_ProcessVertices(d, 0, 2, 3, to, 0, 0) == D3DERR_INVALIDCALL);
    // vs_1_1: dcl_position v0; dcl_color v1; mul oPos, v0, c0; mov oD0, c1; add oT0, v0, c1
    DWORD vs[] = {0xfffe0101, 0x1f, 0x80000000, 0x900f0000, 0x1f, 0x8000000a, 0x900f0001, 5, 0xc00f0000, 0x90e40000, 0xa0e40000, 1, 0xd00f0000, 0xa0e40001, 2, 0xe00f0000, 0x90e40000, 0xa0e40001, 0xffff};
    float c[2][4] = {{0.5f, 0.5f, 1, 2}, {1, 0.2f, 0, 1}}; IDirect3DVertexShader9* s; OK(IDirect3DDevice9_CreateVertexShader(d, vs, &s)); OK(IDirect3DDevice9_SetVertexShader(d, s)); OK(IDirect3DDevice9_SetVertexShaderConstantF(d, 0, c[0], 2));
    OK(IDirect3DDevice9_ProcessVertices(d, 1, 0, 1, to, 0, D3DPV_DONOTCOPYDATA)); OK(IDirect3DVertexBuffer9_Lock(to, 0, 0, (void**)&m, D3DLOCK_READONLY));
    CHECK(CLOSE_TO(m[0].x, 24) && CLOSE_TO(m[0].y, 24) && CLOSE_TO(m[0].w, 0.5f) && m[0].color == 0xffff3300 && CLOSE_TO(m[0].u, 0) && CLOSE_TO(m[0].v, 1.2f)); OK(IDirect3DVertexBuffer9_Unlock(to));
    OK(IDirect3DDevice9_SetVertexShader(d, 0)); IDirect3DVertexShader9_Release(s);
    // Drawing goes on as before, here with what has been moved
    clear(0); OK(IDirect3DVertexBuffer9_Lock(to, 0, 0, (void**)&m, 0)); for (int i = 0; i < 3; i++) { m[i].x = i == 1 ? 128 : 0; m[i].y = i == 2 ? 128 : 0; m[i].z = 0; m[i].w = 1; m[i].color = 0xff00ff00; } OK(IDirect3DVertexBuffer9_Unlock(to));
    OK(IDirect3DDevice9_SetFVF(d, FLAT)); OK(IDirect3DDevice9_SetStreamSource(d, 0, to, 0, sizeof *m)); OK(IDirect3DDevice9_DrawPrimitive(d, D3DPT_TRIANGLELIST, 0, 1)); PIXEL(32, 32, 0x00ff00);
    OK(IDirect3DDevice9_SetStreamSource(d, 0, 0, 0, 0)); IDirect3DVertexBuffer9_Release(from); IDirect3DVertexBuffer9_Release(to);
}
// Curved surfaces
static void patches(void) {
    IDirect3DVertexBuffer9* vb; IDirect3DVertexDeclaration9* l; struct { float x, y, z; DWORD color; } *v; D3DCAPS9 caps; OK(IDirect3DDevice9_GetDeviceCaps(d, &caps)); CHECK(caps.DevCaps & D3DDEVCAPS_RTPATCHES);
    OK(IDirect3DDevice9_CreateVertexBuffer(d, 26 * sizeof *v, D3DUSAGE_RTPATCHES, 0, D3DPOOL_MANAGED, &vb, 0)); OK(IDirect3DVertexBuffer9_Lock(vb, 0, 0, (void**)&v, 0));
    for (int i = 0; i < 16; i++) { v[i].x = (i % 4) / 3.f - 0.5f; v[i].y = 0.5f - (i / 4) / 3.f; v[i].z = 0.5f; v[i].color = i % 4 < 2 ? 0xffff0000 : 0xff0000ff; }
    v[1].y = v[2].y = 0.9f; // pulls the upper edge to 0.8
    for (int row = 0, i = 16; row < 4; row++) for (int c = 0; c <= row; c++, i++) { v[i].x = c / 3.f - 0.5f; v[i].y = 0.5f - row / 3.f; v[i].z = 0.5f; v[i].color = 0xff00ff00; }
    OK(IDirect3DVertexBuffer9_Unlock(vb)); OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ | D3DFVF_DIFFUSE)); OK(IDirect3DDevice9_SetStreamSource(d, 0, vb, 0, sizeof *v)); state(D3DRS_LIGHTING, 0);
    float few[4] = {1, 1, 1, 1}, many[4] = {16, 16, 16, 16}; D3DRECTPATCH_INFO r = {0, 0, 4, 4, 4, D3DBASIS_BEZIER, D3DDEGREE_CUBIC}; D3DTRIPATCH_INFO t = {16, 10, D3DBASIS_BEZIER, D3DDEGREE_CUBIC};
    clear(0); OK(IDirect3DDevice9_DrawRectPatch(d, 0, few, &r)); PIXEL(32, 10, 0); CHECK((pixel(18, 30) & 0xff0000) > 0xc00000); PIXEL(50, 30, 0);
    clear(0); OK(IDirect3DDevice9_DrawRectPatch(d, 7, many, &r)); CHECK(pixel(32, 10) & 0xff00ff); PIXEL(18, 10, 0); PIXEL(32, 4, 0); CHECK((pixel(46, 30) & 0xff) > 0xc0);
    clear(0); OK(IDirect3DDevice9_DrawTriPatch(d, 0, many, &t)); PIXEL(20, 40, 0x00ff00); PIXEL(44, 20, 0);
    OK(IDirect3DDevice9_DrawRectPatch(d, 7, 0, 0)); CHECK(pixel(32, 10) & 0xff00ff); OK(IDirect3DDevice9_DeletePatch(d, 7)); CHECK(IDirect3DDevice9_DrawRectPatch(d, 7, 0, 0) == D3DERR_INVALIDCALL && IDirect3DDevice9_DeletePatch(d, 7) == D3DERR_INVALIDCALL);
    r.Width = 5; CHECK(IDirect3DDevice9_DrawRectPatch(d, 0, many, &r) == D3DERR_INVALIDCALL); r.Width = 4;
    // A spline lies inside of its points, and only the inner ninth is a surface. The normal comes from the positions.
    D3DVERTEXELEMENT9 list[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0}, {0, 0, D3DDECLTYPE_FLOAT3, D3DDECLMETHOD_CROSSUV, D3DDECLUSAGE_NORMAL, 0}, D3DDECL_END()};
    D3DLIGHT9 light; memset(&light, 0, sizeof light); light.Type = D3DLIGHT_DIRECTIONAL; light.Direction.z = 1; light.Diffuse.g = 1; D3DMATERIAL9 m; memset(&m, 0, sizeof m); m.Diffuse.g = 1;
    OK(IDirect3DDevice9_CreateVertexDeclaration(d, list, &l)); OK(IDirect3DDevice9_SetVertexDeclaration(d, l)); OK(IDirect3DDevice9_SetLight(d, 0, &light)); OK(IDirect3DDevice9_LightEnable(d, 0, 1)); OK(IDirect3DDevice9_SetMaterial(d, &m)); state(D3DRS_LIGHTING, 1);
    r.Basis = D3DBASIS_BSPLINE; clear(0); OK(IDirect3DDevice9_DrawRectPatch(d, 0, many, &r)); PIXEL(32, 32, 0x00ff00); PIXEL(22, 32, 0); PIXEL(42, 32, 0);
    OK(IDirect3DDevice9_LightEnable(d, 0, 0)); state(D3DRS_LIGHTING, 0); OK(IDirect3DDevice9_SetFVF(d, FLAT)); OK(IDirect3DDevice9_SetStreamSource(d, 0, 0, 0, 0)); IDirect3DVertexDeclaration9_Release(l); CHECK(IDirect3DVertexBuffer9_Release(vb) == 0);
}
// Triangles become round if they have normals. Those here lean outwards, so that the left edge swells to the left.
typedef struct { float x, y, z, nx, ny, nz; DWORD color; } Leaning;
static void round_triangles(void) {
    const DWORD code = D3DFVF_XYZ | D3DFVF_NORMAL | D3DFVF_DIFFUSE; D3DCAPS9 caps; OK(IDirect3DDevice9_GetDeviceCaps(d, &caps)); CHECK(caps.DevCaps & D3DDEVCAPS_NPATCHES && caps.MaxNpatchTessellationLevel >= 1);
    Leaning v[4] = {{0, 0.8f, 0.5f, -0.6f, 0.8f, 0, 0xffff0000}, {0, -0.8f, 0.5f, -0.6f, -0.8f, 0, 0xffff0000}, {0.5f, 0.8f, 0.5f, 0, 0, -1, 0xffff0000}, {0.5f, -0.8f, 0.5f, 0, 0, -1, 0xffff0000}};
    WORD list[6] = {0, 2, 1, 1, 2, 3}; IDirect3DVertexBuffer9* vb; IDirect3DIndexBuffer9* ib; void* to;
    OK(IDirect3DDevice9_CreateVertexBuffer(d, sizeof v, D3DUSAGE_NPATCHES, 0, D3DPOOL_MANAGED, &vb, 0)); OK(IDirect3DVertexBuffer9_Lock(vb, 0, 0, &to, 0)); memcpy(to, v, sizeof v); OK(IDirect3DVertexBuffer9_Unlock(vb));
    OK(IDirect3DDevice9_CreateIndexBuffer(d, sizeof list, 0, D3DFMT_INDEX16, D3DPOOL_MANAGED, &ib, 0)); OK(IDirect3DIndexBuffer9_Lock(ib, 0, 0, &to, 0)); memcpy(to, list, sizeof list); OK(IDirect3DIndexBuffer9_Unlock(ib));
    OK(IDirect3DDevice9_SetFVF(d, code)); OK(IDirect3DDevice9_SetStreamSource(d, 0, vb, 0, sizeof *v)); OK(IDirect3DDevice9_SetIndices(d, ib)); state(D3DRS_LIGHTING, 0); state(D3DRS_CULLMODE, D3DCULL_NONE);
    for (int how = 0; how < 4; how++) for (int is_round = 0; is_round < 2; is_round++) {
        OK(IDirect3DDevice9_SetNPatchMode(d, is_round ? 6 : 0)); CHECK(IDirect3DDevice9_GetNPatchMode(d) == (is_round ? 6 : 0)); clear(0);
        if (how == 0) OK(IDirect3DDevice9_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, 0, 2));
        if (how == 1) OK(IDirect3DDevice9_DrawIndexedPrimitive(d, D3DPT_TRIANGLELIST, 0, 0, 4, 0, 2));
        if (how == 2) { OK(IDirect3DDevice9_DrawPrimitiveUP(d, D3DPT_TRIANGLESTRIP, 2, v, sizeof *v)); OK(IDirect3DDevice9_SetStreamSource(d, 0, vb, 0, sizeof *v)); }
        if (how == 3) { state(172, 1); OK(IDirect3DDevice9_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, 0, 2)); state(172, 3); }
        PIXEL(40, 32, 0xff0000); PIXEL(26, 32, is_round && how != 3 ? 0xff0000 : 0); PIXEL(4, 32, 0);
    }
    // Without normals nothing changes.
    OK(IDirect3DDevice9_SetNPatchMode(d, 6)); OK(IDirect3DDevice9_SetFVF(d, D3DFVF_XYZ)); clear(0); OK(IDirect3DDevice9_DrawPrimitive(d, D3DPT_TRIANGLESTRIP, 0, 2)); CHECK(pixel(40, 32)); PIXEL(26, 32, 0);
    OK(IDirect3DDevice9_SetNPatchMode(d, 0)); OK(IDirect3DDevice9_SetFVF(d, FLAT)); OK(IDirect3DDevice9_SetStreamSource(d, 0, 0, 0, 0)); OK(IDirect3DDevice9_SetIndices(d, 0)); CHECK(IDirect3DVertexBuffer9_Release(vb) == 0 && IDirect3DIndexBuffer9_Release(ib) == 0);
}
static void blocks(void) {
    IDirect3DStateBlock9* b; DWORD v;
    OK(IDirect3DDevice9_BeginStateBlock(d)); state(D3DRS_ALPHAREF, 77); OK(IDirect3DDevice9_EndStateBlock(d, &b));
    OK(IDirect3DDevice9_GetRenderState(d, D3DRS_ALPHAREF, &v)); CHECK(v != 77);
    OK(IDirect3DStateBlock9_Apply(b)); OK(IDirect3DDevice9_GetRenderState(d, D3DRS_ALPHAREF, &v)); CHECK(v == 77);
    IDirect3DStateBlock9_Release(b);
    OK(IDirect3DDevice9_CreateStateBlock(d, D3DSBT_ALL, &b)); state(D3DRS_ALPHAREF, 5); state(D3DRS_LIGHTING, 1);
    OK(IDirect3DStateBlock9_Apply(b)); OK(IDirect3DDevice9_GetRenderState(d, D3DRS_ALPHAREF, &v)); CHECK(v == 77);
    OK(IDirect3DDevice9_GetRenderState(d, D3DRS_LIGHTING, &v)); CHECK(v == 0); IDirect3DStateBlock9_Release(b);
}
static void gdi(void) {
    IDirect3DSurface9* s; IDirect3DSurface9* back; HDC dc; RECT r = {0, 0, 8, 8};
    OK(IDirect3DDevice9_CreateOffscreenPlainSurface(d, 16, 16, D3DFMT_X8R8G8B8, D3DPOOL_SYSTEMMEM, &s, 0));
    OK(IDirect3DSurface9_GetDC(s, &dc)); HBRUSH b = CreateSolidBrush(0x0000ff); FillRect(dc, &r, b); DeleteObject(b);
    OK(IDirect3DSurface9_ReleaseDC(s, dc));
    OK(IDirect3DDevice9_GetBackBuffer(d, 0, 0, 0, &back)); POINT at = {40, 40};
    clear(0x00ff00); OK(IDirect3DDevice9_UpdateSurface(d, s, 0, back, &at)); PIXEL(41, 41, 0xff0000); PIXEL(50, 50, 0); PIXEL(39, 39, 0x00ff00);
    IDirect3DSurface9_Release(back); IDirect3DSurface9_Release(s);
}
static void run(void) {
    IDirect3D9* f = Direct3DCreate9(D3D_SDK_VERSION); D3DCAPS9 caps; D3DDISPLAYMODE mode; static D3DADAPTER_IDENTIFIER9 id;
    CHECK(f); CHECK(IDirect3D9_GetAdapterCount(f) == 1); CHECK(IDirect3D9_GetAdapterModeCount(f, 0, D3DFMT_X8R8G8B8) > 0);
    OK(IDirect3D9_EnumAdapterModes(f, 0, D3DFMT_X8R8G8B8, 0, &mode)); CHECK(mode.Width >= 640 && mode.Format == D3DFMT_X8R8G8B8);
    OK(IDirect3D9_GetDeviceCaps(f, 0, D3DDEVTYPE_HAL, &caps));
    CHECK(caps.VertexShaderVersion == D3DVS_VERSION(3, 0) && caps.NumSimultaneousRTs == 4 && caps.MaxPixelShader30InstructionSlots == 32768 && caps.MaxStreams == 16);
    OK(IDirect3D9_GetAdapterIdentifier(f, 0, 0, &id)); CHECK(id.VendorId == 0x106b && id.WHQLLevel == 1);
    OK(IDirect3D9_CheckDeviceFormat(f, 0, D3DDEVTYPE_HAL, D3DFMT_X8R8G8B8, D3DUSAGE_RENDERTARGET, D3DRTYPE_TEXTURE, D3DFMT_A16B16G16R16F));
    CHECK(IDirect3D9_CheckDeviceFormat(f, 0, D3DDEVTYPE_HAL, D3DFMT_X8R8G8B8, D3DUSAGE_RENDERTARGET, D3DRTYPE_TEXTURE, D3DFMT_DXT1) == D3DERR_NOTAVAILABLE);
    D3DPRESENT_PARAMETERS p = {0};
    p.Windowed = 1; p.SwapEffect = D3DSWAPEFFECT_DISCARD; p.EnableAutoDepthStencil = 1; p.AutoDepthStencilFormat = D3DFMT_D24S8;
    p.PresentationInterval = D3DPRESENT_INTERVAL_IMMEDIATE;
    OK(IDirect3D9_CreateDevice(f, 0, D3DDEVTYPE_HAL, window(64, 64), D3DCREATE_HARDWARE_VERTEXPROCESSING, &p, &d));
    if (!d) return;
    CHECK(p.BackBufferWidth == 64 && p.BackBufferFormat == D3DFMT_X8R8G8B8);
    OK(IDirect3DDevice9_CreateOffscreenPlainSurface(d, 64, 64, D3DFMT_X8R8G8B8, D3DPOOL_SYSTEMMEM, &copy, 0));
    OK(IDirect3DDevice9_BeginScene(d));
    clear(0xff8000); PIXEL(0, 0, 0xff8000);
    clearing(); textures(); blending(); transforms(); buffers(); shaders(); processing(); patches(); round_triangles(); blocks(); gdi();
    OK(IDirect3DDevice9_EndScene(d));
    OK(IDirect3DDevice9_Present(d, 0, 0, 0, 0));
    // To a part of the window, and to another one
    RECT half = {0, 0, 32, 32}, corner = {32, 32, 64, 64}; HWND other = window(100, 50); OK(IDirect3DDevice9_Present(d, &half, &corner, 0, 0)); OK(IDirect3DDevice9_Present(d, 0, 0, other, 0));
    CHECK(IDirect3DDevice9_Present(d, 0, 0, (HWND)0x1234, 0) != D3D_OK);
    static D3DGAMMARAMP ramp, now; IDirect3DDevice9_GetGammaRamp(d, 0, &now); CHECK(now.red[255] == 0xffff && now.green[1] == 0x101); now.blue[3] = 7; IDirect3DDevice9_SetGammaRamp(d, 0, 0, &now); IDirect3DDevice9_GetGammaRamp(d, 0, &ramp); CHECK(ramp.blue[3] == 7 && ramp.red[3] == 0x303);
    IDirect3DSurface9_Release(copy);
    p.BackBufferWidth = 32; p.BackBufferHeight = 32;
    OK(IDirect3DDevice9_Reset(d, &p));
    OK(IDirect3DDevice9_CreateOffscreenPlainSurface(d, 32, 32, D3DFMT_X8R8G8B8, D3DPOOL_SYSTEMMEM, &copy, 0));
    clear(0x00ff00); rect(0, 0, 16, 16, 0, 0xffff0000); PIXEL(15, 15, 0xff0000); PIXEL(16, 16, 0x00ff00);
    IDirect3DSurface9_Release(copy);
    CHECK(IDirect3DDevice9_Release(d) == 0); CHECK(IDirect3D9_Release(f) == 0);
}
