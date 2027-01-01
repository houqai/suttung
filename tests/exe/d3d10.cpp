// Direct3D 10 and 10.1: drawing, textures, states, queries, stream output, state blocks and effects.
#include <windows.h>
#include <initguid.h>
#include <d3d10_1.h>
#include <cmath>
#include <cstdio>
#include "shader.h"

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))
#define OK(x) CHECK((x) == S_OK)

static ID3D10Device1 *device;
static ID3D10Texture2D *target;
static ID3D10RenderTargetView *target_view;
static ID3D10VertexShader *vs;
static ID3D10PixelShader *color_ps, *texture_ps;
static ID3D10InputLayout *layout;
static std::string vs_code;

struct Vertex { float x, y, z; float u, v; uint32_t color; };

static std::string vertex_shader() {
    Shader s{VERTEX, {{"POSITION", 0, 0, 3, 0, 0x707}, {"TEXCOORD", 0, 0, 3, 1, 0x303}, {"COLOR", 0, 0, 3, 2, 0xf0f}},
             {{"SV_Position", 0, 1, 3, 0, 0xf}, {"TEXCOORD", 0, 0, 3, 1, 0xc03}, {"COLOR", 0, 0, 3, 2, 0xf}}};
    s.model = 0x40;
    s.constants(0, 1).op(95, {to(INPUTS, 0, "xyz")}).op(95, {to(INPUTS, 1, "xy")}).op(95, {to(INPUTS, 2)});
    s.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xy")}).op(101, {to(OUTPUT, 2)});
    s.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0)}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)});
    s.op(MOV, {to(OUTPUT, 1, "xy"), from(INPUTS, 1)}).op(MUL, {to(OUTPUT, 2), from(INPUTS, 2), cb(0, 0)}).op(RET);
    return s.build();
}
static std::string pixel_shader(bool has_texture) {
    Shader s{PIXEL, {{"SV_Position", 0, 1, 3, 0, 0xf}, {"TEXCOORD", 0, 0, 3, 1, 0x303}, {"COLOR", 0, 0, 3, 2, 0xf0f}},
             {{"SV_Target", 0, 0, 3, 0, 0xf}}};
    s.model = 0x40;
    if (has_texture) s.dcl_sampler(0).texture(0, 3);
    s.op(98 | 2 << 11, {to(INPUTS, 1, "xy")}).op(98 | 2 << 11, {to(INPUTS, 2)}).op(101, {to(OUTPUT, 0)}).temps(1);
    if (has_texture) {
        s.op(SAMPLE, {rw(0), from(INPUTS, 1, "xyxx"), from(TEXTURE, 0), sampler(0)}).op(MUL, {to(OUTPUT, 0), r(0), from(INPUTS, 2)});
    } else {
        s.op(MOV, {to(OUTPUT, 0), from(INPUTS, 2)});
    }
    return s.op(RET).build();
}
static ID3D10Buffer *buffer(UINT size, UINT bind, const void *data, D3D10_USAGE usage = D3D10_USAGE_DEFAULT) {
    D3D10_BUFFER_DESC d = {size, usage, bind, usage == D3D10_USAGE_DYNAMIC ? (UINT)D3D10_CPU_ACCESS_WRITE : 0, 0};
    D3D10_SUBRESOURCE_DATA init = {data};
    ID3D10Buffer *b = nullptr;
    OK(device->CreateBuffer(&d, data ? &init : nullptr, &b));
    return b;
}
static uint32_t pixel(UINT x, UINT y, ID3D10Texture2D *from = target) {
    D3D10_TEXTURE2D_DESC d;
    from->GetDesc(&d);
    d.Usage = D3D10_USAGE_STAGING, d.BindFlags = d.MiscFlags = 0, d.CPUAccessFlags = D3D10_CPU_ACCESS_READ;
    ID3D10Texture2D *copy = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &copy));
    device->CopyResource(copy, from);
    D3D10_MAPPED_TEXTURE2D m = {};
    OK(copy->Map(0, D3D10_MAP_READ, 0, &m));
    uint32_t value = ((uint32_t *)((char *)m.pData + y * m.RowPitch))[x];
    copy->Unmap(0);
    copy->Release();
    return value;
}
static void rect(float l, float t, float r, float b, float z, uint32_t color) {
    Vertex v[4] = {{l, t, z, 0, 0, color}, {r, t, z, 1, 0, color}, {l, b, z, 0, 1, color}, {r, b, z, 1, 1, color}};
    ID3D10Buffer *vertices = buffer(sizeof v, D3D10_BIND_VERTEX_BUFFER, nullptr, D3D10_USAGE_DYNAMIC);
    void *memory = nullptr;
    OK(vertices->Map(D3D10_MAP_WRITE_DISCARD, 0, &memory));
    memcpy(memory, v, sizeof v);
    vertices->Unmap();
    UINT stride = sizeof *v, offset = 0;
    device->IASetVertexBuffers(0, 1, &vertices, &stride, &offset);
    device->IASetPrimitiveTopology(D3D10_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    device->Draw(4, 0);
    vertices->Release();
}
static void clear(float r, float g, float b) {
    float c[4] = {r, g, b, 1};
    device->ClearRenderTargetView(target_view, c);
}

static void setup() {
    D3D10_TEXTURE2D_DESC d = {64, 64, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_RENDER_TARGET};
    OK(device->CreateTexture2D(&d, nullptr, &target));
    OK(device->CreateRenderTargetView(target, nullptr, &target_view));
    device->OMSetRenderTargets(1, &target_view, nullptr);
    D3D10_VIEWPORT port = {0, 0, 64, 64, 0, 1}, same = {};
    device->RSSetViewports(1, &port);
    UINT count = 1;
    device->RSGetViewports(&count, &same);
    CHECK(count == 1 && !memcmp(&port, &same, sizeof port));
    vs_code = vertex_shader();
    std::string color = pixel_shader(false), texture = pixel_shader(true);
    OK(device->CreateVertexShader(vs_code.data(), vs_code.size(), &vs));
    OK(device->CreatePixelShader(color.data(), color.size(), &color_ps));
    OK(device->CreatePixelShader(texture.data(), texture.size(), &texture_ps));
    D3D10_INPUT_ELEMENT_DESC elements[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, D3D10_APPEND_ALIGNED_ELEMENT, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, D3D10_APPEND_ALIGNED_ELEMENT, D3D10_INPUT_PER_VERTEX_DATA, 0},
    };
    OK(device->CreateInputLayout(elements, 3, vs_code.data(), vs_code.size(), &layout));
    float ones[4] = {1, 1, 1, 1};
    ID3D10Buffer *constants = buffer(16, D3D10_BIND_CONSTANT_BUFFER, ones);
    device->VSSetConstantBuffers(0, 1, &constants);
    device->VSSetShader(vs);
    device->PSSetShader(color_ps);
    device->IASetInputLayout(layout);
    constants->Release();
}

static void drawing() {
    clear(0, 0, 1);
    CHECK(pixel(3, 3) == 0xffff0000);
    rect(-1, 1, 0, -1, 0, 0xff00ff00);
    CHECK(pixel(10, 30) == 0xff00ff00 && pixel(40, 30) == 0xffff0000);
    // The constants change.
    float half[4] = {1, 0, 1, 1};
    ID3D10Buffer *constants[2] = {};
    device->VSGetConstantBuffers(0, 2, constants);
    CHECK(constants[0] && !constants[1]);
    device->UpdateSubresource(constants[0], 0, nullptr, half, 0, 0);
    rect(-1, 1, 1, -1, 0, 0xffffffff);
    CHECK(pixel(40, 30) == 0xffff00ff);
    half[1] = 1;
    device->UpdateSubresource(constants[0], 0, nullptr, half, 0, 0);
    constants[0]->Release();
    D3D10_RECT part = {0, 0, 8, 8};
    D3D10_RASTERIZER_DESC raster = {D3D10_FILL_SOLID, D3D10_CULL_NONE, FALSE, 0, 0, 0, TRUE, TRUE, FALSE, FALSE}, got = {};
    ID3D10RasterizerState *state = nullptr, *same = nullptr;
    OK(device->CreateRasterizerState(&raster, &state));
    state->GetDesc(&got);
    CHECK(!memcmp(&raster, &got, sizeof got));
    device->RSSetState(state);
    device->RSSetScissorRects(1, &part);
    clear(0, 0, 0);
    rect(-1, 1, 1, -1, 0, 0xffffffff);
    CHECK(pixel(7, 7) == 0xffffffff && pixel(8, 7) == 0xff000000);
    device->RSGetState(&same);
    CHECK(same == state);
    device->RSSetState(nullptr);
    same->Release();
    CHECK(state->Release() == 0);
}

static void textures() {
    uint32_t colors[4] = {0xff0000ff, 0xff00ff00, 0xffff0000, 0xffffffff};
    D3D10_TEXTURE2D_DESC d = {2, 2, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_SHADER_RESOURCE};
    D3D10_SUBRESOURCE_DATA init = {colors, 8};
    ID3D10Texture2D *t = nullptr;
    ID3D10ShaderResourceView *view = nullptr, *views[3];
    OK(device->CreateTexture2D(&d, &init, &t));
    D3D10_SHADER_RESOURCE_VIEW_DESC v = {DXGI_FORMAT_R8G8B8A8_UNORM, D3D10_SRV_DIMENSION_TEXTURE2D}, got = {};
    v.Texture2D.MipLevels = 1;
    OK(device->CreateShaderResourceView(t, &v, &view));
    view->GetDesc(&got);
    CHECK(got.Format == v.Format && got.ViewDimension == v.ViewDimension && got.Texture2D.MipLevels == 1);
    ID3D10Resource *back = nullptr;
    view->GetResource(&back);
    D3D10_RESOURCE_DIMENSION kind;
    back->GetType(&kind);
    CHECK(back == t && kind == D3D10_RESOURCE_DIMENSION_TEXTURE2D);
    back->Release();
    D3D10_SAMPLER_DESC sd = {D3D10_FILTER_MIN_MAG_MIP_POINT, D3D10_TEXTURE_ADDRESS_CLAMP, D3D10_TEXTURE_ADDRESS_CLAMP,
                             D3D10_TEXTURE_ADDRESS_CLAMP, 0, 1, D3D10_COMPARISON_NEVER, {}, 0, 100};
    ID3D10SamplerState *sampler = nullptr;
    OK(device->CreateSamplerState(&sd, &sampler));
    device->PSSetShader(texture_ps);
    device->PSSetShaderResources(0, 1, &view);
    device->PSSetSamplers(0, 1, &sampler);
    rect(-1, 1, 1, -1, 0, 0xffffffff);
    CHECK(pixel(5, 5) == colors[0] && pixel(60, 5) == colors[1] && pixel(5, 60) == colors[2] && pixel(60, 60) == colors[3]);
    // An array of pointers, with something behind it that must stay.
    views[2] = (ID3D10ShaderResourceView *)0x1234;
    device->PSGetShaderResources(0, 2, views);
    CHECK(views[0] == view && !views[1] && views[2] == (ID3D10ShaderResourceView *)0x1234);
    views[0]->Release();
    device->PSSetShader(color_ps);
    ID3D10ShaderResourceView *none = nullptr;
    device->PSSetShaderResources(0, 1, &none);
    view->Release(), sampler->Release();
    CHECK(t->Release() == 0);
}

static void depth_and_blending() {
    D3D10_TEXTURE2D_DESC d = {64, 64, 1, 1, DXGI_FORMAT_D24_UNORM_S8_UINT, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_DEPTH_STENCIL};
    ID3D10Texture2D *t = nullptr;
    ID3D10DepthStencilView *view = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &t));
    D3D10_DEPTH_STENCIL_VIEW_DESC v = {DXGI_FORMAT_D24_UNORM_S8_UINT, D3D10_DSV_DIMENSION_TEXTURE2D}, got = {};
    OK(device->CreateDepthStencilView(t, &v, &view));
    view->GetDesc(&got);
    CHECK(got.Format == v.Format && got.ViewDimension == v.ViewDimension && got.Texture2D.MipSlice == 0);
    device->OMSetRenderTargets(1, &target_view, view);
    device->ClearDepthStencilView(view, D3D10_CLEAR_DEPTH | D3D10_CLEAR_STENCIL, 0.5f, 0);
    clear(0, 0, 0);
    rect(-1, 1, 0, -1, 0.25f, 0xff0000ff);
    rect(0, 1, 1, -1, 0.75f, 0xff0000ff);
    CHECK(pixel(10, 30) == 0xff0000ff && pixel(40, 30) == 0xff000000);
    device->OMSetRenderTargets(1, &target_view, nullptr);
    view->Release(), t->Release();

    D3D10_BLEND_DESC b = {};
    b.BlendEnable[0] = TRUE;
    b.SrcBlend = b.DestBlend = b.SrcBlendAlpha = b.DestBlendAlpha = D3D10_BLEND_ONE;
    b.BlendOp = b.BlendOpAlpha = D3D10_BLEND_OP_ADD;
    for (auto &mask : b.RenderTargetWriteMask) mask = 15;
    b.RenderTargetWriteMask[1] = 3;
    ID3D10BlendState *state = nullptr, *same = nullptr;
    OK(device->CreateBlendState(&b, &state));
    D3D10_BLEND_DESC gotten = {};
    state->GetDesc(&gotten);
    CHECK(!memcmp(&b, &gotten, sizeof b));
    float factor[4] = {1, 1, 1, 1}, same_factor[4] = {};
    device->OMSetBlendState(state, factor, ~0u);
    clear(0, 1, 0);
    rect(-1, 1, 1, -1, 0, 0xff0000ff);
    CHECK(pixel(10, 30) == 0xff00ffff);
    UINT mask = 0;
    device->OMGetBlendState(&same, same_factor, &mask);
    CHECK(same == state && same_factor[2] == 1 && mask == ~0u);
    same->Release();
    device->OMSetBlendState(nullptr, factor, ~0u);
    state->Release();
}

static void queries() {
    D3D10_QUERY_DESC d = {D3D10_QUERY_OCCLUSION, 0};
    ID3D10Query *query = nullptr;
    OK(device->CreateQuery(&d, &query));
    CHECK(query->GetDataSize() == 8);
    query->Begin();
    rect(-1, 1, 0, 0, 0, 0xffffffff);
    query->End();
    UINT64 samples = 0;
    HRESULT r;
    for (int i = 0; i < 5000 && (r = query->GetData(&samples, sizeof samples, 0)) == S_FALSE; i++) Sleep(1);
    CHECK(r == S_OK && samples == 32 * 32);
    query->Release();
    d.Query = D3D10_QUERY_PIPELINE_STATISTICS;
    OK(device->CreateQuery(&d, &query));
    CHECK(query->GetDataSize() == sizeof(D3D10_QUERY_DATA_PIPELINE_STATISTICS));
    query->Begin();
    rect(-1, 1, 0, 0, 0, 0xffffffff);
    query->End();
    D3D10_QUERY_DATA_PIPELINE_STATISTICS s = {};
    for (int i = 0; i < 5000 && (r = query->GetData(&s, sizeof s, 0)) == S_FALSE; i++) Sleep(1);
    CHECK(r == S_OK && s.IAVertices == 4 && s.IAPrimitives == 2 && s.VSInvocations == 4 && s.GSInvocations == 0 && s.GSPrimitives == 0);
    CHECK(s.CInvocations == 2 && s.CPrimitives == 2 && s.PSInvocations == 32 * 32);
    query->Release();
    // There are no counters, and programs are told so.
    D3D10_COUNTER_INFO info = {D3D10_COUNTER_DEVICE_DEPENDENT_0, 9, 9};
    device->CheckCounterInfo(&info);
    CHECK(info.LastDeviceDependentCounter == 0 && info.NumSimultaneousCounters == 0);
    D3D10_COUNTER_DESC idle = {D3D10_COUNTER_GPU_IDLE, 0}, wrong = {(D3D10_COUNTER)1000, 0};
    ID3D10Counter *counter = nullptr;
    D3D10_COUNTER_TYPE type;
    UINT active = 0;
    CHECK(device->CreateCounter(&idle, &counter) == DXGI_ERROR_UNSUPPORTED && device->CreateCounter(&wrong, &counter) == E_INVALIDARG);
    CHECK(device->CheckCounter(&idle, &type, &active, nullptr, nullptr, nullptr, nullptr, nullptr, nullptr) == DXGI_ERROR_UNSUPPORTED);
}

/// A texture of this device that another one draws to
static void sharing() {
    ID3D10Device *other = nullptr;
    OK(D3D10CreateDevice(nullptr, D3D10_DRIVER_TYPE_HARDWARE, nullptr, 0, D3D10_SDK_VERSION, &other));
    D3D10_TEXTURE2D_DESC d = {16, 16, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT,
                              D3D10_BIND_RENDER_TARGET | D3D10_BIND_SHADER_RESOURCE, 0, D3D10_RESOURCE_MISC_SHARED_KEYEDMUTEX}, got;
    ID3D10Texture2D *mine = nullptr, *yours = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &mine));
    IDXGIResource *resource = nullptr;
    IDXGIKeyedMutex *my_turn = nullptr, *your_turn = nullptr;
    HANDLE handle = nullptr;
    OK(mine->QueryInterface(IID_IDXGIResource, (void **)&resource));
    OK(resource->GetSharedHandle(&handle));
    OK(other->OpenSharedResource(handle, IID_ID3D10Texture2D, (void **)&yours));
    yours->GetDesc(&got);
    CHECK(!memcmp(&d, &got, sizeof d));
    OK(mine->QueryInterface(IID_IDXGIKeyedMutex, (void **)&my_turn));
    OK(yours->QueryInterface(IID_IDXGIKeyedMutex, (void **)&your_turn));
    ID3D10RenderTargetView *view = nullptr;
    OK(other->CreateRenderTargetView(yours, nullptr, &view));
    for (int i = 1; i < 20; i++) {
        float color[4] = {i / 255.f, 0, 0, 1};
        OK(your_turn->AcquireSync(0, 1000));
        other->ClearRenderTargetView(view, color);
        OK(your_turn->ReleaseSync(7));
        OK(my_turn->AcquireSync(7, 1000));
        CHECK(pixel(3, 3, mine) == (0xff000000 | i));
        OK(my_turn->ReleaseSync(0));
    }
    view->Release(), my_turn->Release(), your_turn->Release(), resource->Release(), yours->Release(), mine->Release();
    CHECK(other->Release() == 0);
}

static void stream_output() {
    D3D10_SO_DECLARATION_ENTRY entries[] = {{"SV_Position", 0, 0, 4, 0}, {"TEXCOORD", 0, 0, 2, 0}};
    ID3D10GeometryShader *gs = nullptr;
    OK(device->CreateGeometryShaderWithStreamOutput(vs_code.data(), vs_code.size(), entries, 2, 24, &gs));
    ID3D10Buffer *out = buffer(24 * 4, D3D10_BIND_STREAM_OUTPUT, nullptr), *got[2] = {};
    UINT offset = 0, offsets[2] = {7, 7};
    device->SOSetTargets(1, &out, &offset);
    device->SOGetTargets(1, got, offsets);
    CHECK(got[0] == out && offsets[0] == 0 && offsets[1] == 7);
    got[0]->Release();
    device->GSSetShader(gs);
    Vertex v[3] = {{0.5f, 0.25f, 0, 3, 4, 0}, {1, 0, 0, 5, 6, 0}, {0, 1, 0, 7, 8, 0}};
    ID3D10Buffer *vertices = buffer(sizeof v, D3D10_BIND_VERTEX_BUFFER, v);
    UINT stride = sizeof *v;
    device->IASetVertexBuffers(0, 1, &vertices, &stride, &offset);
    device->IASetPrimitiveTopology(D3D10_PRIMITIVE_TOPOLOGY_POINTLIST);
    device->Draw(3, 0);
    ID3D10Buffer *none = nullptr;
    device->SOSetTargets(1, &none, &offset);
    device->GSSetShader(nullptr);
    D3D10_BUFFER_DESC d = {24 * 4, D3D10_USAGE_STAGING, 0, D3D10_CPU_ACCESS_READ, 0};
    ID3D10Buffer *copy = nullptr;
    OK(device->CreateBuffer(&d, nullptr, &copy));
    device->CopyResource(copy, out);
    float *f = nullptr;
    OK(copy->Map(D3D10_MAP_READ, 0, (void **)&f));
    CHECK(f[0] == 0.5f && f[1] == 0.25f && f[3] == 1 && f[4] == 3 && f[5] == 4 && f[10] == 5 && f[17] == 8);
    copy->Unmap();
    copy->Release(), out->Release(), vertices->Release(), gs->Release();
}

static void state_blocks() {
    D3D10_STATE_BLOCK_MASK mask, other;
    OK(D3D10StateBlockMaskDisableAll(&mask));
    OK(D3D10StateBlockMaskEnableCapture(&mask, D3D10_DST_PS_SHADER_RESOURCES, 9, 2));
    CHECK(D3D10StateBlockMaskGetSetting(&mask, D3D10_DST_PS_SHADER_RESOURCES, 10) && !D3D10StateBlockMaskGetSetting(&mask, D3D10_DST_PS_SHADER_RESOURCES, 11));
    CHECK(mask.PSShaderResources[1] == 6 && D3D10StateBlockMaskEnableCapture(&mask, D3D10_DST_PS_SAMPLERS, 15, 2) == E_INVALIDARG);
    OK(D3D10StateBlockMaskDisableCapture(&mask, D3D10_DST_PS_SHADER_RESOURCES, 9, 2));
    OK(D3D10StateBlockMaskEnableCapture(&mask, D3D10_DST_PS, 0, 1)), OK(D3D10StateBlockMaskEnableCapture(&mask, D3D10_DST_RS_VIEWPORTS, 0, 1));
    OK(D3D10StateBlockMaskEnableAll(&other)), OK(D3D10StateBlockMaskDifference(&mask, &other, &other));
    CHECK(other.PS == 0xfe && other.VS == 0xff && other.RSViewports == 0xfe);
    OK(D3D10StateBlockMaskIntersect(&mask, &other, &other)), CHECK(other.PS == 0);
    OK(D3D10StateBlockMaskUnion(&mask, &other, &other)), CHECK(other.PS == 1);
    ID3D10StateBlock *block = nullptr;
    ID3D10Device *same = nullptr;
    OK(D3D10CreateStateBlock(device, &mask, &block));
    OK(block->GetDevice(&same)), CHECK(same == device), same->Release();
    device->PSSetShader(color_ps), OK(block->Capture());
    D3D10_VIEWPORT small = {0, 0, 7, 7, 0, 1}, now = {};
    UINT one = 1;
    device->RSSetViewports(1, &small), device->PSSetShader(nullptr), device->IASetPrimitiveTopology(D3D10_PRIMITIVE_TOPOLOGY_LINELIST);
    OK(block->Apply());
    ID3D10PixelShader *shader = nullptr;
    D3D10_PRIMITIVE_TOPOLOGY topology;
    device->PSGetShader(&shader), device->RSGetViewports(&one, &now), device->IAGetPrimitiveTopology(&topology);
    CHECK(shader == color_ps && now.Width == 64 && topology == D3D10_PRIMITIVE_TOPOLOGY_LINELIST);
    shader->Release(), OK(block->ReleaseAllDeviceObjects()), CHECK(block->Release() == 0);
}

static std::string folder;
static std::string file(const char *name) {
    std::string bytes;
    FILE *f = fopen((folder + "/" + name).c_str(), "rb");
    for (int c; f && (c = fgetc(f)) != EOF;) bytes += char(c);
    if (f) fclose(f);
    CHECK(bytes.size() > 100);
    return bytes;
}
static ID3D10ShaderResourceView *plain_texture(uint32_t color) {
    D3D10_TEXTURE2D_DESC d = {1, 1, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_SHADER_RESOURCE};
    D3D10_SUBRESOURCE_DATA init = {&color, 4};
    ID3D10Texture2D *t = nullptr;
    ID3D10ShaderResourceView *view = nullptr;
    OK(device->CreateTexture2D(&d, &init, &t)), OK(device->CreateShaderResourceView(t, nullptr, &view));
    t->Release();
    return view;
}
static bool close_to(uint32_t got, int r, int g, int b) {
    return abs(int(got & 255) - r) < 3 && abs(int(got >> 8 & 255) - g) < 3 && abs(int(got >> 16 & 255) - b) < 3;
}
/// What the tables of a compiled effect say. The source is effect.fx.
static void effect_contents(ID3D10Effect *e) {
    D3D10_EFFECT_DESC d;
    OK(e->GetDesc(&d));
    CHECK(!d.IsChildEffect && d.ConstantBuffers == 4 && d.GlobalVariables == 23 && d.Techniques == 2 && !e->IsPool());
    auto *power = e->GetVariableByName("Power"), *world = e->GetVariableBySemantic("world");
    D3D10_EFFECT_VARIABLE_DESC v;
    D3D10_EFFECT_TYPE_DESC t;
    OK(power->GetDesc(&v)), CHECK(!strcmp(v.Name, "Power") && v.Annotations == 2 && v.BufferOffset == 80);
    OK(world->GetType()->GetDesc(&t)), CHECK(t.Class == D3D10_SVC_MATRIX_COLUMNS && t.Type == D3D10_SVT_FLOAT && t.Rows == 4 && t.PackedSize == 64 && !strcmp(t.TypeName, "float4x4"));
    const char *text = nullptr;
    OK(power->GetAnnotationByName("UIName")->AsString()->GetString(&text)), CHECK(!strcmp(text, "power"));
    OK(e->GetVariableByName("Title")->AsString()->GetString(&text)), CHECK(!strcmp(text, "hello"));
    float f = 0;
    OK(power->GetAnnotationByIndex(1)->AsScalar()->GetFloat(&f)), CHECK(f == 0.5f);
    OK(power->AsScalar()->GetFloat(&f)), CHECK(f == 2);
    int counts[3] = {};
    OK(e->GetVariableByName("Count")->AsScalar()->GetIntArray(counts, 1, 2)), CHECK(counts[0] == 2 && counts[1] == 3 && counts[2] == 0);
    OK(e->GetVariableByName("Count")->GetElement(2)->AsScalar()->GetFloat(&f)), CHECK(f == 3);
    BOOL on = 7;
    OK(e->GetVariableByName("On")->AsScalar()->GetBool(&on)), CHECK(on == TRUE);
    // Things that are not there, or are something else, have methods all the same.
    CHECK(!e->GetVariableByName("None")->IsValid() && !power->AsMatrix()->IsValid() && power->AsScalar()->IsValid() && !e->GetTechniqueByName("None")->IsValid());
    CHECK(FAILED(e->GetVariableByName("None")->AsScalar()->SetFloat(1)) && FAILED(power->AsShader()->GetVertexShader(0, nullptr)) && !power->GetMemberByIndex(0)->IsValid());
    CHECK(!e->GetTechniqueByIndex(0)->GetPassByIndex(9)->IsValid() && power->GetParentConstantBuffer() == e->GetConstantBufferByName("Globals"));
    // Parts of structures, and matrices in both directions
    auto *color = e->GetVariableByName("Lights")->GetElement(1)->GetMemberByName("colors")->GetElement(1)->AsVector();
    float set[4] = {0.1f, 0, 0, 0}, got[20] = {};
    OK(color->SetFloatVector(set)), OK(e->GetConstantBufferByName("Lit")->GetRawValue(got, 48 + 32, 16)), CHECK(got[0] == 0.1f && color->GetParentConstantBuffer()->IsValid());
    float m[16] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16};
    OK(world->AsMatrix()->SetMatrix(m)), OK(world->GetRawValue(got, 0, 64)), CHECK(got[1] == 5 && got[4] == 2);
    OK(world->AsMatrix()->GetMatrixTranspose(got)), CHECK(got[1] == 5 && got[15] == 16);
    OK(e->GetVariableByName("Small")->AsMatrix()->SetMatrix(m)), OK(e->GetVariableByName("Small")->GetRawValue(got, 0, 40)), CHECK(got[1] == 2 && got[4] == 5 && got[9] == 10);
    CHECK(FAILED(world->SetRawValue(m, 8, 64)));
    OK(e->GetVariableByName("Turned")->GetRawValue(got, 0, 28)), CHECK(got[0] == 1 && got[1] == 3 && got[2] == 5 && got[4] == 2 && got[6] == 6);
    // States
    D3D10_BLEND_DESC blend;
    D3D10_DEPTH_STENCIL_DESC depth;
    D3D10_RASTERIZER_DESC raster;
    D3D10_SAMPLER_DESC sampler;
    OK(e->GetVariableByName("Add")->AsBlend()->GetBackingStore(0, &blend)), CHECK(blend.BlendEnable[0] && !blend.BlendEnable[1] && blend.DestBlend == D3D10_BLEND_ONE && blend.RenderTargetWriteMask[0] == 7 && blend.RenderTargetWriteMask[1] == 15);
    OK(e->GetVariableByName("NoDepth")->AsDepthStencil()->GetBackingStore(0, &depth)), CHECK(!depth.DepthEnable && depth.StencilReadMask == 15 && depth.BackFace.StencilPassOp == D3D10_STENCIL_OP_INCR && depth.FrontFace.StencilPassOp == D3D10_STENCIL_OP_KEEP);
    OK(e->GetVariableByName("Both")->AsRasterizer()->GetBackingStore(1, &raster)), CHECK(raster.FillMode == D3D10_FILL_WIREFRAME && raster.CullMode == D3D10_CULL_NONE && raster.DepthClipEnable);
    OK(e->GetVariableByName("Point")->AsSampler()->GetBackingStore(0, &sampler)), CHECK(sampler.Filter == D3D10_FILTER_MIN_MAG_MIP_POINT && sampler.AddressU == D3D10_TEXTURE_ADDRESS_WRAP && sampler.AddressV == D3D10_TEXTURE_ADDRESS_CLAMP && sampler.MaxLOD == 5);
    D3D10_EFFECT_SHADER_DESC shader;
    ID3D10PixelShader *ps = nullptr;
    OK(e->GetVariableByName("All")->AsShader()->GetShaderDesc(1, &shader)), CHECK(!shader.IsInline && shader.NumInputSignatureEntries == 2 && shader.NumOutputSignatureEntries == 1);
    OK(e->GetVariableByName("All")->AsShader()->GetPixelShader(1, &ps)), CHECK(ps), ps->Release();
    D3D10_SIGNATURE_PARAMETER_DESC parameter;
    OK(e->GetVariableByName("Usual")->AsShader()->GetInputSignatureElementDesc(0, 1, &parameter)), CHECK(!strcmp(parameter.SemanticName, "TEXCOORD") && parameter.Mask == 3);
    // What the shader says about itself
    ID3D10ShaderReflection *about = nullptr;
    D3D10_SHADER_DESC sd;
    D3D10_SHADER_INPUT_BIND_DESC need;
    D3D10_SHADER_VARIABLE_DESC vd;
    D3D10_SHADER_TYPE_DESC td;
    OK(D3D10ReflectShader(shader.pBytecode, shader.BytecodeLength, &about)), OK(about->GetDesc(&sd)), CHECK(sd.BoundResources == 3 && sd.InputParameters == 2 && sd.OutputParameters == 1);
    OK(about->GetResourceBindingDesc(0, &need)), CHECK(!strcmp(need.Name, "Point") && need.Type == D3D10_SIT_SAMPLER);
    about->Release();
    OK(e->GetVariableByName("All")->AsShader()->GetShaderDesc(0, &shader)), OK(D3D10ReflectShader(shader.pBytecode, shader.BytecodeLength, &about));
    auto *tint = about->GetConstantBufferByName("Globals")->GetVariableByName("Tint");
    OK(tint->GetDesc(&vd)), OK(tint->GetType()->GetDesc(&td)), CHECK(vd.StartOffset == 64 && vd.Size == 16 && vd.DefaultValue && td.Class == D3D10_SVC_VECTOR && td.Columns == 4);
    about->Release();
}
/// Compiles an effect with our own compiler.
static std::string compiled_effect(const std::string &source, UINT flags, UINT effect_flags) {
    auto compile = (HRESULT(WINAPI *)(const void *, SIZE_T, const char *, const void *, void *, UINT, UINT, ID3D10Blob **, ID3D10Blob **))(void *)GetProcAddress(GetModuleHandleA("d3d10.dll"), "D3D10CompileEffectFromMemory");
    ID3D10Blob *code = nullptr, *errors = nullptr;
    OK(compile(source.data(), source.size(), "effect.fx", nullptr, nullptr, flags, effect_flags, &code, &errors));
    if (errors) printf("%s\n", (const char *)errors->GetBufferPointer()), errors->Release();
    if (!code) return "";
    std::string bytes((const char *)code->GetBufferPointer(), code->GetBufferSize());
    code->Release();
    return bytes;
}
static void draw_to_target() {
    D3D10_VIEWPORT port = {0, 0, 64, 64, 0, 1};
    device->ClearState(), device->RSSetViewports(1, &port), device->OMSetRenderTargets(1, &target_view, nullptr);
}
/// A sampler that names its texture, a calculation of every kind in a pass, and factors for each target.
static void compiled_effects() {
    const char source[] = R"(
        texture Picture; float4 F = {1, 2, 3, 4}; int I = 2; float3 List[3] = {1, 2, 3, 4, 5, 6, 7, 8, 9}; row_major float4x4 M; bool B = true;
        sampler2D Old = sampler_state { Texture = <Picture>; Filter = MIN_MAG_MIP_POINT; };
        string Names[2] = {"one", "two"};
        BlendState Blend { BlendEnable[0] = TRUE; SrcBlend = ONE; DestBlend = ZERO; BlendOp = MAX; };
        float4 vs(float4 p : POSITION) : SV_Position { return p; }
        float4 ps(float4 p : SV_Position) : SV_Target { return tex2D(Old, 0.5); }
        technique Old9 { pass { } }
        technique10 T {
            pass A { SetVertexShader(CompileShader(vs_4_0, vs())); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps()));
                SetBlendState(NULL, F * 2 + List[I].xyzz, I | 12); SetDepthStencilState(NULL, I * 3 % 4); SetRasterizerState(NULL); }
            pass B { SetBlendState(NULL, float4(dot(F, F), sin(F.x), max(F.y, -F.w), floor(F.z / 2)), 1); }
            pass C { SetBlendState(NULL, B ? mul(F, M) : normalize(F), 1); }
            pass D { SetBlendState(Blend, (F > 2) + saturate(F.x), I < 3 && F.x == 1 ? 5 : 6); AB_SampleMask = 9; }
        })";
    const UINT compatible = 1 << 12;
    std::string code = compiled_effect(source, compatible, 0);
    ID3D10Effect *e = nullptr;
    OK(D3D10CreateEffectFromMemory(&code[0], code.size(), 0, device, nullptr, &e));
    if (!e) return;
    const char *text = nullptr;
    OK(e->GetVariableByName("Names")->GetElement(1)->AsString()->GetString(&text)), CHECK(!strcmp(text, "two"));
    float m[16] = {1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 3, 0, 1, 1, 1, 1};
    OK(e->GetVariableByName("M")->AsMatrix()->SetMatrix(m));
    ID3D10ShaderResourceView *green = plain_texture(0xff00ff00);
    OK(e->GetVariableByName("Picture")->AsShaderResource()->SetResource(green));
    D3D10_EFFECT_DESC d;
    OK(e->GetDesc(&d)), CHECK(d.Techniques == 1);
    const float expected[4][4] = {{9, 12, 15, 17}, {30, 0.84147f, 2, 1}, {5, 8, 13, 4}, {1, 1, 2, 2}};
    const UINT masks[4] = {14, 1, 1, 9}, references[4] = {2, 0, 0, 0};
    for (int i = 0; i < 4; i++) {
        D3D10_PASS_DESC pass;
        OK(e->GetTechniqueByName("T")->GetPassByIndex(i)->GetDesc(&pass));
        CHECK(pass.SampleMask == masks[i] && pass.StencilRef == references[i]);
        for (int k = 0; k < 4; k++) if (fabsf(pass.BlendFactor[k] - expected[i][k]) > 1e-4f) CHECK(!"factor"), printf("pass %d, %d: %g\n", i, k, pass.BlendFactor[k]);
    }
    draw_to_target(), clear(1, 0, 0);
    OK(e->GetTechniqueByIndex(0)->GetPassByIndex(0)->Apply(0)), device->OMSetBlendState(nullptr, nullptr, ~0u);
    D3D10_PASS_DESC pass;
    OK(e->GetTechniqueByIndex(0)->GetPassByIndex(0)->GetDesc(&pass));
    D3D10_INPUT_ELEMENT_DESC element = {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0};
    ID3D10InputLayout *own = nullptr;
    OK(device->CreateInputLayout(&element, 1, pass.pIAInputSignature, pass.IAInputSignatureSize, &own));
    device->IASetInputLayout(own), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(3, 3), 0, 255, 0));
    device->ClearState();
    green->Release(), own->Release();
    CHECK(e->Release() == 0);
}
static void effects(std::string code, std::string child_code) {
    ID3D10Effect *e = nullptr, *child = nullptr;
    ID3D10EffectPool *pool = nullptr;
    CHECK(FAILED(D3D10CreateEffectFromMemory(&code[0], 200, 0, device, nullptr, &e)) && !e);
    OK(D3D10CreateEffectFromMemory(&code[0], code.size(), 0, device, nullptr, &e));
    if (!e) return;
    draw_to_target();
    effect_contents(e);
    float one[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    OK(e->GetVariableByName("World")->AsMatrix()->SetMatrix(one));
    auto *first = e->GetTechniqueByName("First"), *second = e->GetTechniqueByIndex(1);
    auto *plain = first->GetPassByName("Plain"), *chosen = first->GetPassByIndex(1);
    D3D10_PASS_DESC pd;
    OK(plain->GetDesc(&pd)), CHECK(!strcmp(pd.Name, "Plain") && pd.Annotations == 1 && pd.StencilRef == 5 && pd.SampleMask == ~0u && pd.BlendFactor[1] == 0.2f);
    D3D10_INPUT_ELEMENT_DESC elements[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0}, {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 12, D3D10_INPUT_PER_VERTEX_DATA, 0}};
    ID3D10InputLayout *own = nullptr;
    OK(device->CreateInputLayout(elements, 2, pd.pIAInputSignature, pd.IAInputSignatureSize, &own));
    device->IASetInputLayout(own);
    clear(0, 0, 0), OK(plain->Apply(0)), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(20, 20), 128, 64, 32) && close_to(pixel(10, 10), 0, 0, 0));
    OK(e->GetVariableByName("Power")->AsScalar()->SetInt(4)), OK(plain->Apply(0)), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(20, 20), 255, 128, 64));
    D3D10_STATE_BLOCK_MASK mask;
    OK(plain->ComputeStateBlockMask(&mask)), CHECK(mask.VS == 1 && mask.VSConstantBuffers[0] && mask.GS == 1 && mask.OMBlendState == 1 && mask.OMRenderTargets == 0 && mask.RSRasterizerState == 1);

    // Shaders, states and numbers that depend on a variable
    ID3D10ShaderResourceView *red = plain_texture(0xff0000ff), *green = plain_texture(0xff00ff00), *views[3] = {nullptr, nullptr, green}, *got = nullptr;
    OK(e->GetVariableByName("Diffuse")->AsShaderResource()->SetResource(red)), OK(e->GetVariableByName("Many")->AsShaderResource()->SetResourceArray(views, 0, 3));
    OK(e->GetVariableByName("Many")->GetElement(2)->AsShaderResource()->GetResource(&got)), CHECK(got == green), got->Release();
    clear(0, 0, 1), OK(chosen->Apply(0)), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(3, 3), 128, 128, 255));
    OK(chosen->GetDesc(&pd)), CHECK(pd.StencilRef == 1 && pd.BlendFactor[0] == 2 && pd.BlendFactor[2] == 0.5f);
    float table[4] = {0, 0.2f, 0, 0}, common[4] = {0, 0, 0.4f, 0}, small[16] = {};
    OK(e->GetVariableByName("Which")->AsScalar()->SetInt(1)), OK(e->GetVariableByName("Rows")->GetElement(2)->AsVector()->SetFloatVector(table));
    OK(e->GetVariableByName("Common")->AsVector()->SetFloatVector(common)), OK(e->GetVariableByName("Small")->AsMatrix()->SetMatrix(small));
    clear(0, 0, 0), OK(chosen->Apply(0)), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(3, 3), 102, 128, 179)); // 0.3 + 0.1, 0.3 + 0.2, 0.3 + 0.4
    D3D10_PASS_SHADER_DESC which;
    OK(chosen->GetPixelShaderDesc(&which)), CHECK(which.ShaderIndex == 2 && which.pShaderVariable == e->GetVariableByName("All"));

    // Outputs to a buffer
    ID3D10Buffer *out = buffer(24 * 4, D3D10_BIND_STREAM_OUTPUT, nullptr), *none = nullptr;
    UINT offset = 0;
    device->SOSetTargets(1, &out, &offset), OK(second->GetPassByName("Streams")->Apply(0)), rect(-1, 1, 1, -1, 0, 0), device->SOSetTargets(1, &none, &offset);
    D3D10_BUFFER_DESC cd = {24 * 4, D3D10_USAGE_STAGING, 0, D3D10_CPU_ACCESS_READ, 0};
    ID3D10Buffer *copy = nullptr;
    float *f = nullptr;
    OK(device->CreateBuffer(&cd, nullptr, &copy)), device->CopyResource(copy, out), OK(copy->Map(D3D10_MAP_READ, 0, (void **)&f));
    CHECK(f[0] == -1 && f[1] == 1 && f[3] == 1 && f[6] == 1 && f[10] == 1);
    copy->Unmap(), copy->Release(), out->Release();

    // An effect whose shared variables are those of a pool
    CHECK(FAILED(D3D10CreateEffectFromMemory(&child_code[0], child_code.size(), 0, device, nullptr, &child)));
    OK(D3D10CreateEffectPoolFromMemory(&code[0], code.size(), 0, device, &pool));
    OK(D3D10CreateEffectFromMemory(&child_code[0], child_code.size(), 0, device, pool, &child));
    D3D10_EFFECT_DESC ed;
    OK(child->GetDesc(&ed)), CHECK(ed.IsChildEffect && ed.SharedConstantBuffers == 1 && ed.SharedGlobalVariables == 2 && pool->AsEffect()->IsPool());
    CHECK(child->GetVariableByName("Shared") == pool->AsEffect()->GetVariableByName("Shared"));
    OK(pool->AsEffect()->GetVariableByName("Shared")->AsShaderResource()->SetResource(green)), OK(child->GetVariableByName("Common")->AsVector()->SetFloatVector(common));
    OK(child->GetVariableByName("World")->AsMatrix()->SetMatrix(one)), OK(child->GetVariableByName("Target")->AsRenderTargetView()->SetRenderTarget(target_view));
    device->OMSetRenderTargets(0, nullptr, nullptr), device->OMSetBlendState(nullptr, nullptr, ~0u), clear(0, 0, 0);
    OK(child->GetTechniqueByName("Second")->GetPassByIndex(0)->Apply(0)), rect(-1, 1, 1, -1, 0, 0);
    CHECK(close_to(pixel(3, 3), 0, 255, 102));
    CHECK(child->Release() == 0 && pool->Release() == 0);
    device->ClearState();
    red->Release(), green->Release(), own->Release();
    CHECK(e->Release() == 0);
}
static void compiler() {
    ID3D10Blob *blob = nullptr;
    auto compile = (HRESULT(WINAPI *)(const char *, SIZE_T, const char *, const void *, void *, const char *, const char *, UINT, ID3D10Blob **, ID3D10Blob **))(void *)GetProcAddress(GetModuleHandleA("d3d10.dll"), "D3D10CompileShader");
    const char source[] = "float4 main() : SV_Target { return 0.5; }";
    OK(compile(source, sizeof source - 1, "a", nullptr, nullptr, "main", "ps_4_0", 0, &blob, nullptr));
    ID3D10PixelShader *shader = nullptr;
    if (blob) OK(device->CreatePixelShader(blob->GetBufferPointer(), blob->GetBufferSize(), &shader)), shader->Release(), blob->Release();
}

static void device_itself() {
    ID3D10Device *same = nullptr;
    target->GetDevice(&same);
    CHECK(same == device);
    same->Release();
    CHECK(device->GetFeatureLevel() == D3D10_FEATURE_LEVEL_10_1);
    UINT support = 0, levels = 0;
    OK(device->CheckFormatSupport(DXGI_FORMAT_R8G8B8A8_UNORM, &support));
    CHECK(support & D3D10_FORMAT_SUPPORT_RENDER_TARGET && support & D3D10_FORMAT_SUPPORT_TEXTURE2D);
    OK(device->CheckMultisampleQualityLevels(DXGI_FORMAT_R8G8B8A8_UNORM, 4, &levels));
    CHECK(levels);
    IDXGIDevice *dxgi = nullptr;
    OK(device->QueryInterface(IID_IDXGIDevice, (void **)&dxgi));
    dxgi->Release();
    // A texture with a cube, whose flag and the one for GDI have other numbers than in Direct3D 11.
    D3D10_TEXTURE2D_DESC d = {4, 4, 1, 6, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D10_USAGE_DEFAULT, D3D10_BIND_SHADER_RESOURCE, 0,
                              D3D10_RESOURCE_MISC_TEXTURECUBE}, got;
    ID3D10Texture2D *cube = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &cube));
    cube->GetDesc(&got);
    CHECK(!memcmp(&d, &got, sizeof d));
    cube->Release();
}

static void swap_chain() {
    WNDCLASSA c = {0, DefWindowProcA, 0, 0, GetModuleHandleA(nullptr), 0, 0, 0, 0, "ten"};
    RegisterClassA(&c);
    HWND window = CreateWindowA("ten", "", WS_POPUP, 0, 0, 320, 200, nullptr, nullptr, c.hInstance, nullptr);
    DXGI_SWAP_CHAIN_DESC d = {};
    d.BufferDesc = {320, 200, {60, 1}, DXGI_FORMAT_R8G8B8A8_UNORM};
    d.SampleDesc.Count = 1, d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT, d.BufferCount = 1;
    d.OutputWindow = window, d.Windowed = TRUE;
    IDXGISwapChain *chain = nullptr;
    ID3D10Device *ten = nullptr;
    OK(D3D10CreateDeviceAndSwapChain(nullptr, D3D10_DRIVER_TYPE_HARDWARE, nullptr, 0, D3D10_SDK_VERSION, &d, &chain, &ten));
    ID3D10Texture2D *back = nullptr;
    OK(chain->GetBuffer(0, IID_ID3D10Texture2D, (void **)&back));
    ID3D10RenderTargetView *view = nullptr;
    OK(ten->CreateRenderTargetView(back, nullptr, &view));
    float red[4] = {1, 0, 0, 1};
    ten->ClearRenderTargetView(view, red);
    OK(chain->Present(0, 0));
    ID3D10Device *same = nullptr;
    OK(chain->GetDevice(IID_ID3D10Device, (void **)&same));
    CHECK(same == ten);
    same->Release(), view->Release(), back->Release(), chain->Release();
    CHECK(ten->Release() == 0);
    DestroyWindow(window);
}

int main(int argc, char **argv) {
    // There is no import library for this one.
    auto create = (decltype(&D3D10CreateDevice1))(void *)GetProcAddress(LoadLibraryA("d3d10_1.dll"), "D3D10CreateDevice1");
    HRESULT r = create(nullptr, D3D10_DRIVER_TYPE_HARDWARE, nullptr, 0, D3D10_FEATURE_LEVEL_10_1, D3D10_1_SDK_VERSION, &device);
    if (r == DXGI_ERROR_UNSUPPORTED) return 43;
    OK(r);
    setup(), drawing(), textures(), depth_and_blending(), queries(), sharing(), stream_output(), device_itself(), swap_chain(), state_blocks();
    compiler(), compiled_effects();
    if (argc > 1) {
        folder = argv[1];
        // What the original compiler makes of the same source, and ours
        effects(file("effect.fxo"), file("effect_child.fxo"));
        const UINT child = 1;
        effects(compiled_effect(file("effect.fx"), 0, 0), compiled_effect(file("effect.fx"), 0, child));
    }
    device->ClearState();
    target_view->Release(), target->Release(), vs->Release(), color_ps->Release(), texture_ps->Release(), layout->Release();
    CHECK(device->Release() == 0);
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
