// Draws with Direct3D 8 and looks at the pixels.
#define COBJMACROS
#include "old3d.h"
#include <d3d8.h>

static IDirect3DDevice8* d;
static unsigned pixel(int x, int y) {
    IDirect3DSurface8 *back, *copy; D3DLOCKED_RECT r;
    OK(IDirect3DDevice8_GetRenderTarget(d, &back));
    OK(IDirect3DDevice8_CreateImageSurface(d, 64, 64, D3DFMT_X8R8G8B8, &copy));
    OK(IDirect3DDevice8_CopyRects(d, back, 0, 0, copy, 0));
    OK(IDirect3DSurface8_LockRect(copy, &r, 0, D3DLOCK_READONLY));
    unsigned c = *(unsigned*)((char*)r.pBits + y * r.Pitch + x * 4);
    IDirect3DSurface8_UnlockRect(copy); IDirect3DSurface8_Release(copy); IDirect3DSurface8_Release(back);
    return c;
}
static void clear(DWORD color) { OK(IDirect3DDevice8_Clear(d, 0, 0, D3DCLEAR_TARGET | D3DCLEAR_ZBUFFER, color, 1, 0)); }
typedef struct { float x, y, z, w; DWORD color; float u, v; } Flat;
static void rect(float l, float t, float r, float b, DWORD color) {
    Flat v[4] = {{l, t, 0, 1, color, 0, 0}, {r, t, 0, 1, color, 1, 0}, {l, b, 0, 1, color, 0, 1}, {r, b, 0, 1, color, 1, 1}};
    OK(IDirect3DDevice8_SetVertexShader(d, D3DFVF_XYZRHW | D3DFVF_DIFFUSE | D3DFVF_TEX1));
    OK(IDirect3DDevice8_DrawPrimitiveUP(d, D3DPT_TRIANGLESTRIP, 2, v, sizeof *v));
}
static void run(void) {
    // There is no library for it in 64 bits.
    IDirect3D8* (WINAPI* create)(UINT) = (void*)GetProcAddress(LoadLibraryA("d3d8.dll"), "Direct3DCreate8");
    IDirect3D8* f = create(D3D_SDK_VERSION); D3DCAPS8 caps; D3DDISPLAYMODE mode; D3DPRESENT_PARAMETERS p = {0};
    CHECK(f && IDirect3D8_GetAdapterModeCount(f, 0) > 1);
    OK(IDirect3D8_GetAdapterDisplayMode(f, 0, &mode)); CHECK(mode.Format == D3DFMT_X8R8G8B8);
    OK(IDirect3D8_GetDeviceCaps(f, 0, D3DDEVTYPE_HAL, &caps)); CHECK(caps.PixelShaderVersion == D3DPS_VERSION(1, 4) && caps.MaxStreams == 16);
    p.Windowed = 1; p.SwapEffect = D3DSWAPEFFECT_COPY; p.BackBufferFormat = mode.Format; p.EnableAutoDepthStencil = 1; p.AutoDepthStencilFormat = D3DFMT_D16;
    OK(IDirect3D8_CreateDevice(f, 0, D3DDEVTYPE_HAL, window(64, 64), D3DCREATE_SOFTWARE_VERTEXPROCESSING, &p, &d));
    if (!d) return;
    CHECK(p.BackBufferWidth == 64 && p.BackBufferHeight == 64);
    OK(IDirect3DDevice8_BeginScene(d));
    clear(0x204060); PIXEL(5, 5, 0x204060); rect(10, 10, 20, 20, 0xffff0000); PIXEL(10, 10, 0xff0000); PIXEL(20, 20, 0x204060);
    // A texture with a colour in 16 bits, whose border repeats in one direction
    IDirect3DTexture8* t; D3DLOCKED_RECT r;
    OK(IDirect3DDevice8_CreateTexture(d, 2, 1, 1, 0, D3DFMT_R5G6B5, D3DPOOL_MANAGED, &t));
    OK(IDirect3DTexture8_LockRect(t, 0, &r, 0, 0)); ((WORD*)r.pBits)[0] = 0xf800; ((WORD*)r.pBits)[1] = 0x07e0; IDirect3DTexture8_UnlockRect(t, 0);
    OK(IDirect3DDevice8_SetTexture(d, 0, (void*)t)); DWORD v;
    OK(IDirect3DDevice8_SetTextureStageState(d, 0, D3DTSS_ADDRESSU, D3DTADDRESS_CLAMP)); OK(IDirect3DDevice8_GetTextureStageState(d, 0, D3DTSS_ADDRESSU, &v)); CHECK(v == D3DTADDRESS_CLAMP);
    rect(0, 0, 64, 64, 0xffffffff); PIXEL(5, 5, 0xff0000); PIXEL(40, 5, 0x00ff00);

    // vs.1.1: mov oPos, v0; mul oD0, v5, c4, and the constant comes with the declaration
    DWORD declaration[] = {D3DVSD_STREAM(0), D3DVSD_REG(0, D3DVSDT_FLOAT3), D3DVSD_SKIP(1), D3DVSD_REG(5, D3DVSDT_D3DCOLOR), D3DVSD_CONST(4, 1), 0x3f800000, 0, 0x3f800000, 0x3f800000, D3DVSD_END()};
    DWORD code[] = {0xfffe0101, 1, 0xc00f0000, 0x90e40000, 5, 0xd00f0000, 0x90e40005, 0xa0e40004, 0xffff};
    // ps.1.1: tex t0; add r0, v0, c1
    DWORD pixels[] = {0xffff0101, 0x42, 0xb00f0000, 2, 0x800f0000, 0x90e40000, 0xa0e40001, 0xffff};
    struct { float x, y, z, unused; DWORD c; } vertices[4] = {{9, 9, 9, 9, 0}, {-1, 1, 0, 0, 0xffffffff}, {3, 1, 0, 0, 0xffffffff}, {-1, -3, 0, 0, 0xffffffff}};
    WORD indices[3] = {0, 1, 2}; float add[4] = {0, 0.5f, 0, 0};
    DWORD vs, ps, now, size = 0; IDirect3DVertexBuffer8* vb; IDirect3DIndexBuffer8* ib; BYTE* to;
    OK(IDirect3DDevice8_CreateVertexShader(d, declaration, code, &vs, 0)); OK(IDirect3DDevice8_CreatePixelShader(d, pixels, &ps)); CHECK((vs & 1) && ps);
    OK(IDirect3DDevice8_SetVertexShader(d, vs)); OK(IDirect3DDevice8_GetVertexShader(d, &now)); CHECK(now == vs);
    OK(IDirect3DDevice8_GetVertexShaderDeclaration(d, vs, 0, &size)); CHECK(size == sizeof declaration);
    OK(IDirect3DDevice8_CreateVertexBuffer(d, sizeof vertices, 0, 0, D3DPOOL_MANAGED, &vb)); OK(IDirect3DDevice8_CreateIndexBuffer(d, 6, 0, D3DFMT_INDEX16, D3DPOOL_MANAGED, &ib));
    OK(IDirect3DVertexBuffer8_Lock(vb, 0, 0, &to, 0)); memcpy(to, vertices, sizeof vertices); IDirect3DVertexBuffer8_Unlock(vb);
    OK(IDirect3DIndexBuffer8_Lock(ib, 0, 0, &to, 0)); memcpy(to, indices, 6); IDirect3DIndexBuffer8_Unlock(ib);
    OK(IDirect3DDevice8_SetStreamSource(d, 0, vb, 20)); OK(IDirect3DDevice8_SetIndices(d, ib, 1));
    OK(IDirect3DDevice8_SetTexture(d, 0, 0));
    clear(0); OK(IDirect3DDevice8_DrawIndexedPrimitive(d, D3DPT_TRIANGLELIST, 0, 3, 0, 1)); PIXEL(30, 30, 0xff00ff);
    OK(IDirect3DDevice8_SetPixelShader(d, ps)); OK(IDirect3DDevice8_SetPixelShaderConstant(d, 1, add, 1));
    clear(0); OK(IDirect3DDevice8_DrawIndexedPrimitive(d, D3DPT_TRIANGLELIST, 0, 3, 0, 1)); PIXEL(30, 30, 0xff80ff);
    OK(IDirect3DDevice8_SetPixelShader(d, 0)); OK(IDirect3DDevice8_DeletePixelShader(d, ps)); CHECK(IDirect3DDevice8_SetPixelShader(d, ps) == D3DERR_INVALIDCALL);

    // Vertices that are moved to memory, and a curved surface with a place on it
    IDirect3DVertexBuffer8* moved; struct { float x, y, z, w; DWORD c; }* m; OK(IDirect3DDevice8_SetVertexShader(d, D3DFVF_XYZ)); OK(IDirect3DDevice8_SetRenderState(d, D3DRS_LIGHTING, 0));
    OK(IDirect3DDevice8_CreateVertexBuffer(d, 2 * sizeof *m, 0, D3DFVF_XYZRHW | D3DFVF_DIFFUSE, D3DPOOL_SYSTEMMEM, &moved)); OK(IDirect3DDevice8_ProcessVertices(d, 1, 0, 2, moved, 0));
    OK(IDirect3DVertexBuffer8_Lock(moved, 0, 0, (BYTE**)&m, 0)); CHECK(CLOSE_TO(m[0].x, 0) && CLOSE_TO(m[0].y, 0) && CLOSE_TO(m[1].x, 128) && CLOSE_TO(m[1].w, 1)); IDirect3DVertexBuffer8_Unlock(moved); IDirect3DVertexBuffer8_Release(moved);
    DWORD curved[] = {D3DVSD_STREAM(0), D3DVSD_REG(0, D3DVSDT_FLOAT3), D3DVSD_TESSNORMAL(0, 3), D3DVSD_TESSUV(5), D3DVSD_END()}, curved_vs; float parts[3] = {2, 2, 2};
    D3DTRIPATCH_INFO t3 = {1, 3, D3DBASIS_BEZIER, D3DORDER_LINEAR}; clear(0x0000ff); OK(IDirect3DDevice8_CreateVertexShader(d, curved, code, &curved_vs, 0)); OK(IDirect3DDevice8_SetVertexShader(d, curved_vs)); OK(IDirect3DDevice8_SetRenderState(d, D3DRS_CULLMODE, D3DCULL_NONE));
    float all[4] = {1, 1, 1, 1}; OK(IDirect3DDevice8_SetVertexShaderConstant(d, 4, all, 1)); OK(IDirect3DDevice8_DrawTriPatch(d, 0, parts, &t3)); PIXEL(0, 0, 0x000000); unsigned low = pixel(1, 60); CHECK((low >> 8 & 255) > 90 && (low >> 8 & 255) < 140 && !(low & 255));
    OK(IDirect3DDevice8_SetVertexShader(d, vs)); OK(IDirect3DDevice8_DeleteVertexShader(d, curved_vs));

    DWORD block;
    OK(IDirect3DDevice8_CreateStateBlock(d, D3DSBT_ALL, &block)); OK(IDirect3DDevice8_SetRenderState(d, D3DRS_ALPHAREF, 9));
    OK(IDirect3DDevice8_ApplyStateBlock(d, block)); OK(IDirect3DDevice8_GetRenderState(d, D3DRS_ALPHAREF, &v)); CHECK(v == 0); OK(IDirect3DDevice8_DeleteStateBlock(d, block));
    OK(IDirect3DDevice8_EndScene(d)); OK(IDirect3DDevice8_Present(d, 0, 0, 0, 0));
    IDirect3DTexture8_Release(t); IDirect3DVertexBuffer8_Release(vb); IDirect3DIndexBuffer8_Release(ib);
    CHECK(IDirect3DDevice8_Release(d) == 0); CHECK(IDirect3D8_Release(f) == 0);
}
