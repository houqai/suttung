// The compiler for HLSL: what compiled shaders calculate, in all stages, and what the functions around it do.
// The expected numbers were checked with the original compiler. Give the path of one to do that again.
#include <windows.h>
#include <initguid.h>
#include <d3d11.h>
#include <d3d9.h>
#include <d3dcompiler.h>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <string>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))
#define OK(x) CHECK((x) == S_OK)

static HMODULE compiler;
static ID3D11Device *device;
static ID3D11DeviceContext *context;

template <class F> static F function(const char *name) { return (F)(void *)GetProcAddress(compiler, name); }

static std::string compile(const std::string &text, const char *entry, const char *target, UINT flags = 0) {
    ID3DBlob *code = nullptr, *errors = nullptr;
    HRESULT r = function<decltype(&D3DCompile)>("D3DCompile")(text.data(), text.size(), "test.hlsl", nullptr, nullptr, entry, target, flags, 0, &code, &errors);
    if (r != S_OK) failures++, printf("%s for %s: %s\n", entry, target, errors ? (const char *)errors->GetBufferPointer() : "no message");
    if (errors) errors->Release();
    if (!code) return "";
    std::string bytes((const char *)code->GetBufferPointer(), code->GetBufferSize());
    code->Release();
    return bytes;
}

// --- Calculations ---

static const char COMMON[] = R"(
    cbuffer Numbers : register(b0) {
        float4 F, G; int4 I; uint4 U; row_major float4x4 M; float A[5]; struct { float3 p; float q; float2 r[2]; } S[2]; float3x2 N;
    };
    RWByteAddressBuffer Out : register(u0);
    void is(uint n, float4 a, float4 b) { if (any(abs(a - b) > 0.001 * (1 + abs(b))) || any(isnan(a))) { Out.Store(n * 4, 1); Out.Store4(128 + n * 16, asuint(a)); } }
    void same(uint n, uint4 a, uint4 b) { if (any(a != b)) { Out.Store(n * 4, 2); Out.Store4(128 + n * 16, a); } }
)";
struct Case { const char *name, *code; };
static const Case CASES[] = {
    {"floats", R"([numthreads(1, 1, 1)] void main() {
        is(0, F + G * 2, float4(9.5, 1.75, 1, 1)); is(1, F / G, float4(0.375, -1.125, -3, 2)); is(2, F % 2, float4(1.5, -0.25, 1, 0.5));
        is(3, float4(F.zyx, -G.w), float4(3, -2.25, 1.5, -0.25)); is(4, floor(F) + ceil(F) * 10, float4(21, -23, 33, 10));
        is(5, round(F) + trunc(F) * 10 + frac(F) * 100, float4(62, 53, 33, 50)); is(6, saturate(F) + sign(F), float4(2, -1, 2, 1.5));
        is(7, lerp(F, G, 0.5), float4(2.75, -0.125, 1, 0.375)); is(8, smoothstep(0, 4, F), float4(0.316406, 0, 0.84375, 0.042969));
        is(9, step(F, G), float4(1, 1, 0, 0)); is(10, clamp(F, -1, 1), float4(1, -1, 1, 0.5)); is(11, fmod(F, 0.7), float4(0.1, -0.15, 0.2, 0.5));
        is(12, min(F, G) + max(F, G) * 10, float4(41.5, 17.75, 29, 5.25)); is(13, mad(F, G, 1), float4(7, -3.5, -2, 1.125)); })"},
    {"functions", R"([numthreads(1, 1, 1)] void main() {
        is(0, sin(F), float4(0.997495, -0.778073, 0.14112, 0.479426)); is(1, cos(F), float4(0.070737, -0.628174, -0.989992, 0.877583));
        is(2, tan(F.w), 0.546302); is(3, atan(F), float4(0.982794, -1.152572, 1.249046, 0.463648)); is(4, atan2(F, G), float4(0.358771, -0.844154, 1.892547, 1.107149));
        is(5, float4(asin(F.w), acos(F.w), sinh(F.w), cosh(F.w)), float4(0.523599, 1.047198, 0.521095, 1.127626)); is(6, tanh(F), float4(0.905148, -0.978026, 0.995055, 0.462117));
        is(7, exp(F), float4(4.481689, 0.105399, 20.085537, 1.648721)); is(8, exp2(F), float4(2.828427, 0.210224, 8, 1.414214));
        is(9, log(abs(F)), float4(0.405465, 0.81093, 1.098612, -0.693147)); is(10, float4(log2(F.z), log10(F.z), sqrt(F.z), rsqrt(F.z)), float4(1.584963, 0.477121, 1.732051, 0.57735));
        is(11, pow(abs(F), 2.5), float4(2.755676, 7.59375, 15.588457, 0.176777)); float4 s, c; sincos(F, s, c); is(12, s * s + c * c, 1);
        float4 whole, part = modf(F, whole); is(13, part + whole * 10, float4(10.5, -20.25, 30, 0.5)); is(14, rcp(F), float4(0.666667, -0.444444, 0.333333, 2));
        is(15, ldexp(F, 2), F * 4); is(16, float4(degrees(F.x), radians(F.x), 0, 0), float4(85.943669, 0.02618, 0, 0)); })"},
    {"vectors", R"([numthreads(1, 1, 1)] void main() {
        is(0, dot(F, G), -1.375); is(1, float4(cross(F.xyz, G.xyz), length(F)), float4(-3.75, 13.5, 12, 4.069705)); is(2, normalize(F.xyz).xyzz, float4(0.371391, -0.557086, 0.742781, 0.742781));
        is(3, distance(F, G), 6.35413); is(4, reflect(F, float4(0, 1, 0, 0)), float4(1.5, 2.25, 3, 0.5)); is(5, refract(float3(0, -1, 0), float3(0, 1, 0), 0.7).xyzz, float4(0, -1, 0, 0));
        is(6, faceforward(F.xyz, G.xyz, F.zxy).xyzz, float4(-1.5, 2.25, -3, -3)); is(7, lit(F.w, F.x, 3), float4(1, 0.5, 3.375, 1)); is(8, dst(F, G), float4(1, -4.5, 3, 0.25));
        is(9, mul(F, M), float4(1.5, -2.25, -1.5, 9.5)); is(10, mul(M, F), float4(3.5, 3.75, 3.5, 0.5)); is(11, mul(M, M)[1], float4(0, 1, 4, 2)); is(12, transpose(M)[3], float4(4, 0, 1, 1)); is(13, determinant(M), 1);
        is(14, float4(mul(F.xyz, N), mul(N, F.xy).yz), float4(6, 12.75, -8.25, -9)); is(15, M._m00_m11_m23_m03, float4(1, 1, 1, 4)); float3x3 k = (float3x3)M; k[1][2] = 9; is(16, k[1].xyzz, float4(0, 1, 9, 9)); })"},
    {"whole_numbers", R"([numthreads(1, 1, 1)] void main() {
        same(0, I * 3 - 1, int4(20, -10, 299, 5)); same(1, I / 2, int4(3, -1, 50, 1)); same(2, I % 4, int4(3, -3, 0, 2)); same(3, I >> 1, int4(3, -2, 50, 1)); same(4, U >> 1 | 1, uint4(3, 39, 524289, 5));
        same(5, I & 6 ^ 1, int4(7, 5, 5, 3)); same(6, ~I, int4(-8, 2, -101, -3)); same(7, abs(I) + sign(I), int4(8, 2, 101, 3)); same(8, clamp(I, -2, 50), int4(7, -2, 50, 2)); same(9, U / 5, uint4(1, 15, 209715, 1)); same(10, U % 5, uint4(0, 2, 1, 4));
        same(11, countbits(U), uint4(2, 4, 1, 2)); same(12, reversebits(U), uint4(0xa0000000, 0xb2000000, 0x800, 0x90000000)); same(13, firstbithigh(U), uint4(2, 6, 20, 3)); same(14, firstbitlow(U), uint4(0, 0, 20, 0));
        same(15, (int4)F, int4(1, -2, 3, 0)); is(16, (float4)I, float4(7, -3, 100, 2)); same(17, asuint(F), uint4(0x3fc00000, 0xc0100000, 0x40400000, 0x3f000000)); same(18, f32tof16(F), uint4(0x3e00, 0xc080, 0x4200, 0x3800));
        int i = 3; int j = i++ + ++i; same(19, int4(i, j, i--, --i), int4(5, 8, 5, 3)); same(20, uint4(7 / 2, 010, 0x10, (1, 5)), uint4(3, 8, 16, 5)); })"},
    {"conditions", R"([numthreads(1, 1, 1)] void main() {
        bool4 c = F > 1; is(0, c ? F : G, float4(1.5, 2, 3, 0.25)); is(1, (float4)c, float4(1, 0, 1, 0)); same(2, uint4(any(c), all(c), c.x && !c.y, c.y || c.w), uint4(1, 0, 1, 0)); same(3, int4(c == bool4(1, 1, 1, 0)), int4(1, 0, 1, 1)); is(4, -c * 2.0, float4(-2, 0, -2, 0));
        float r = 0; if (I.x > 5) { r = 1; if (I.y > 0) r = 2; else r += 5; } else r = 9; is(5, r, 6);
        switch (U.x) { case 1: r = 1; break; case 4: case 5: r = F.x; r += 5; break; default: r = -1; break; } is(6, r, 6.5); is(7, isnan(sqrt(F.y)) ? 1 : 0, 1); is(8, isinf(F / 0) ? 1 : 0, 1); })"},
    // Near 30 million a float only has even numbers. Without `precise` the compiler may see that nothing is added in the end.
    {"precise", R"([numthreads(1, 1, 1)] void main() {
        float big = F.w * 6e7; precise float r = (F.x + big) - big; is(0, r, 2); })"},
    {"loops", R"(
        float early(float x) { for (int i = 0; i < I.z; i++) { x += i; if (x > 20) return x; if (i == 3) continue; x += 0.5; } return -1; }
        [numthreads(1, 1, 1)] void main() {
        float s = 0; for (int i = 0; i < I.x; i++) { if (i == 2) continue; if (i == 6) break; s += i * F.x; } is(0, s, 19.5);
        int n = 0; while (true) { n++; if (n * n > I.z) break; } same(1, n, 11); int k = 5; do { k--; n += k; } while (k > 1); same(2, int4(k, n, 0, 0), int4(1, 21, 0, 0));
        int sum = 0; [unroll] for (int a = 0; a < 4; a++) for (int b = a; b < 4; b++) { if (b == 3) break; sum += a * b; } same(3, sum, 7);
        int q = 0; for (int j = 0; j < I.w + 4; j++) { switch (j) { case 1: q += 2; break; case 3: if (F.x > 100) q = 7; q += 100; break; default: q += j; break; } q *= 2; } same(4, q, 922); is(5, early(F.x), 25); })"},
    {"arrays", R"(
        static const float table[4] = { 10, 20, 30, 40 }; static int counter = 5; int next() { return counter++; }
        [numthreads(1, 1, 1)] void main() {
        uint t = U.w - 6; is(0, A[t], 3); is(1, float4(S[t - 2].p, S[t - 2].q), float4(7, 8, 9, 10)); is(2, float4(S[1].r[t - 3], S[t - 2].r[1]), float4(11, 12, 13, 14)); is(3, table[t], 40); is(4, float4(N[t - 1], F[t], G[t - 1]), float4(3, 6, 0.5, -1));
        float l[6]; for (uint i = 0; i < 6; i++) l[i] = i * F.x; is(5, l[t + 1], 6); l[t + 2] = 100; is(6, float4(l[4], l[5], l[0], l[1]), float4(6, 100, 0, 1.5)); next(); next(); same(7, next() + counter, 15); float4 v = 0; v[3] = 7; v.yx += 1; is(8, v, float4(1, 1, 0, 7)); })"},
    {"structures", R"(
        struct Light { float3 color; float range; float at(float d) { return saturate(1 - d / range); } void grow(float by) { range *= by; } };
        void both(float x, out float a, inout float b) { a = x + 1; b *= a; } float f(float x) { return x * 2; } float f(float2 x) { return x.x + x.y; } typedef float2 Pair;
        #define TWICE(x) ((x) * 2)
        #if defined(TWICE) && !defined(NOTHING)
        #define NAME(a, b) a##b
        #endif
        [numthreads(1, 1, 1)] void main() {
        Light l = { F.xyz, 4 }; is(0, l.at(1), 0.75); l.grow(2); is(1, l.at(1), 0.875); Light m = l; m.color.x = 9; is(2, float4(l.color.x, m.color.x, m.range, 0), float4(1.5, 9, 8, 0));
        float a, b = 2; both(F.x, a, b); is(3, float4(a, b, f(F.x), f(F.xy)), float4(2.5, 5, 3, -0.75)); Pair p = F.xy; float NAME(x, y) = TWICE(p.x + 1); is(4, xy, 5); })"},
    {"shared_memory", R"(
        groupshared uint g[8]; groupshared uint total; [numthreads(8, 1, 1)] void main(uint3 id : SV_GroupThreadID, uint i : SV_GroupIndex) {
        g[i] = i * 2; if (i == 0) total = 0; GroupMemoryBarrierWithGroupSync(); uint old; InterlockedAdd(total, g[7 - i], old); GroupMemoryBarrierWithGroupSync(); if (i == 0) same(0, total, 56); uint was; Out.InterlockedMax(1000, id.x, was); AllMemoryBarrierWithGroupSync(); if (i == 1) same(1, Out.Load(1000), 7); })"},
};
static void calculations(const char *target) {
    float numbers[64] = {1.5f, -2.25f, 3, 0.5f, 4, 2, -1, 0.25f};
    const int whole[8] = {7, -3, 100, 2, 5, 77, 1 << 20, 9};
    memcpy(numbers + 8, whole, sizeof whole);
    const float more[] = {1, 0, 0, 4, 0, 1, 2, 0, 0, 0, 1, 1, 0, 0, 0, 1};
    memcpy(numbers + 16, more, sizeof more);
    const float a[5] = {0, 1, 2, 3, 4};
    for (int i = 0; i < 5; i++) numbers[32 + i * 4] = a[i];
    std::string all((const char *)numbers, 52 * 4);
    const float lists[] = {1, 2, 3, 4, 5, 6, 0, 0, 7, 8, 0, 0, 7, 8, 9, 10, 11, 12, 0, 0, 13, 14, 0, 0, 1, 2, 3, 0, 4, 5, 6, 0};
    all.append((const char *)lists, sizeof lists);
    ID3D11Buffer *constants = nullptr, *out = nullptr, *copy = nullptr;
    D3D11_BUFFER_DESC d = {(UINT)all.size(), D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER};
    D3D11_SUBRESOURCE_DATA init = {all.data()};
    OK(device->CreateBuffer(&d, &init, &constants));
    d = {1024, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, 0, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS};
    OK(device->CreateBuffer(&d, nullptr, &out));
    d = {1024, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ};
    OK(device->CreateBuffer(&d, nullptr, &copy));
    D3D11_UNORDERED_ACCESS_VIEW_DESC vd = {DXGI_FORMAT_R32_TYPELESS, D3D11_UAV_DIMENSION_BUFFER};
    vd.Buffer = {0, 256, D3D11_BUFFER_UAV_FLAG_RAW};
    ID3D11UnorderedAccessView *view = nullptr;
    OK(device->CreateUnorderedAccessView(out, &vd, &view));
    context->CSSetConstantBuffers(0, 1, &constants), context->CSSetUnorderedAccessViews(0, 1, &view, nullptr);
    for (const Case &c : CASES) {
        std::string code = compile(std::string(COMMON) + c.code, "main", target);
        ID3D11ComputeShader *shader = nullptr;
        OK(device->CreateComputeShader(code.data(), code.size(), nullptr, &shader));
        if (!shader) continue;
        const UINT zero[4] = {};
        context->ClearUnorderedAccessViewUint(view, zero), context->CSSetShader(shader, nullptr, 0), context->Dispatch(1, 1, 1);
        context->CopyResource(copy, out);
        D3D11_MAPPED_SUBRESOURCE m = {};
        OK(context->Map(copy, 0, D3D11_MAP_READ, 0, &m));
        const UINT *wrong = (const UINT *)m.pData;
        for (int i = 0; i < 32; i++) {
            if (!wrong[i]) continue;
            const UINT *u = wrong + 32 + i * 4;
            const float *f = (const float *)u;
            failures++, printf("%s %d: %g %g %g %g, %x %x %x %x\n", c.name, i, f[0], f[1], f[2], f[3], u[0], u[1], u[2], u[3]);
        }
        context->Unmap(copy, 0), shader->Release();
    }
    context->ClearState();
    view->Release(), constants->Release(), out->Release(), copy->Release();
}

// --- All stages ---

static const char STAGES[] = R"(
    struct V { float4 p : SV_Position; float2 t : TEXCOORD0; nointerpolation uint n : NUMBER; };
    Texture2D<float4> picture : register(t1); SamplerState point_ : register(s0); cbuffer C { float4 tint = 1; }
    V vs(uint i : SV_VertexID) { V v; v.t = float2(i & 1, i >> 1); v.p = float4(v.t * float2(2, -2) + float2(-1, 1), 0, 1); v.n = i + 3; return v; }
    float4 ps(V v) : SV_Target { uint w, h; picture.GetDimensions(w, h); return picture.Sample(point_, v.t) * 0.5 + picture.Load(int3(v.p.xy / 4, 0)) * 0.5 * (w == 2 && h == 2); }
    struct Two { float4 a : SV_Target0; float4 b : SV_Target1; };
    Two two(V v) { if (v.p.x < 4) discard; Two t; t.a = float4(ddx(v.p.x), ddy(v.p.y), 0, 1); t.b = float4(0, 0, v.n == 3 ? 1 : 0.5, 1); return t; }

    struct P { float4 p : POSITION; };
    P corners(uint i : SV_VertexID) { P p; p.p = float4(i % 4 == 1 || i % 4 == 2 ? 1 : -1, i % 4 > 1 ? -1 : 1, 0, 1); return p; }
    struct Factors { float e[4] : SV_TessFactor; float i[2] : SV_InsideTessFactor; float4 color : COLOR; };
    Factors factors(InputPatch<P, 4> p, uint n : SV_PrimitiveID) { Factors f; f.e[0] = f.e[1] = f.e[2] = f.e[3] = 2; f.i[0] = f.i[1] = 2; f.color = float4(0, p[1].p.x, n, 1); return f; }
    [domain("quad")] [partitioning("integer")] [outputtopology("triangle_cw")] [outputcontrolpoints(4)] [patchconstantfunc("factors")]
    P hs(InputPatch<P, 4> p, uint i : SV_OutputControlPointID) { return p[i]; }
    struct D { float4 p : SV_Position; float4 color : COLOR; };
    [domain("quad")] D ds(Factors f, float2 at : SV_DomainLocation, const OutputPatch<P, 4> p) { D d; d.p = lerp(lerp(p[0].p, p[1].p, at.x), lerp(p[3].p, p[2].p, at.x), at.y); d.color = f.color; return d; }
    float4 colored(D d) : SV_Target { return d.color; }

    [maxvertexcount(4)] void gs(point P p[1], inout TriangleStream<D> s) { for (int i = 0; i < 4; i++) { D d; d.p = float4(p[0].p.x * (i & 1), i < 2 ? 1 : -1, 0, 1); d.color = float4(1, 1, 0, 1); s.Append(d); } s.RestartStrip(); }
)";
static ID3D11Texture2D *targets[2];
static ID3D11RenderTargetView *views[2];
static UINT pixel(int target, UINT x, UINT y) {
    D3D11_TEXTURE2D_DESC d;
    targets[target]->GetDesc(&d);
    d.Usage = D3D11_USAGE_STAGING, d.BindFlags = 0, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    ID3D11Texture2D *copy = nullptr;
    OK(device->CreateTexture2D(&d, nullptr, &copy));
    context->CopyResource(copy, targets[target]);
    D3D11_MAPPED_SUBRESOURCE m = {};
    OK(context->Map(copy, 0, D3D11_MAP_READ, 0, &m));
    UINT color = ((UINT *)((char *)m.pData + y * m.RowPitch))[x];
    context->Unmap(copy, 0), copy->Release();
    return color;
}
static void clear() {
    const float black[4] = {0, 0, 0, 0};
    for (auto *v : views) context->ClearRenderTargetView(v, black);
}
static void stages() {
    D3D11_TEXTURE2D_DESC d = {8, 8, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET};
    for (int i = 0; i < 2; i++) OK(device->CreateTexture2D(&d, nullptr, &targets[i])), OK(device->CreateRenderTargetView(targets[i], nullptr, &views[i]));
    d.Width = d.Height = 2, d.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    const UINT colors[4] = {0xff0000ff, 0xff00ff00, 0xffff0000, 0xffffffff};
    D3D11_SUBRESOURCE_DATA init = {colors, 8};
    ID3D11Texture2D *picture = nullptr;
    ID3D11ShaderResourceView *view = nullptr;
    ID3D11SamplerState *sampler = nullptr;
    OK(device->CreateTexture2D(&d, &init, &picture)), OK(device->CreateShaderResourceView(picture, nullptr, &view));
    D3D11_SAMPLER_DESC sd = {D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP};
    sd.ComparisonFunc = D3D11_COMPARISON_NEVER, sd.MaxLOD = 9;
    OK(device->CreateSamplerState(&sd, &sampler));

    ID3D11VertexShader *vs = nullptr, *corners = nullptr;
    ID3D11PixelShader *ps = nullptr, *two = nullptr, *colored = nullptr;
    ID3D11HullShader *hs = nullptr;
    ID3D11DomainShader *ds = nullptr;
    ID3D11GeometryShader *gs = nullptr;
    auto make = [](const char *entry, const char *target) { return compile(STAGES, entry, target); };
    std::string code = make("vs", "vs_4_0");
    OK(device->CreateVertexShader(code.data(), code.size(), nullptr, &vs)), code = make("corners", "vs_5_0");
    OK(device->CreateVertexShader(code.data(), code.size(), nullptr, &corners)), code = make("ps", "ps_4_0");
    OK(device->CreatePixelShader(code.data(), code.size(), nullptr, &ps)), code = make("two", "ps_4_1");
    OK(device->CreatePixelShader(code.data(), code.size(), nullptr, &two)), code = make("colored", "ps_5_0");
    OK(device->CreatePixelShader(code.data(), code.size(), nullptr, &colored)), code = make("hs", "hs_5_0");
    OK(device->CreateHullShader(code.data(), code.size(), nullptr, &hs)), code = make("ds", "ds_5_0");
    OK(device->CreateDomainShader(code.data(), code.size(), nullptr, &ds)), code = make("gs", "gs_5_0");
    OK(device->CreateGeometryShader(code.data(), code.size(), nullptr, &gs));

    D3D11_VIEWPORT port = {0, 0, 8, 8, 0, 1};
    context->RSSetViewports(1, &port), context->OMSetRenderTargets(2, views, nullptr);
    context->PSSetShaderResources(1, 1, &view), context->PSSetSamplers(0, 1, &sampler);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    clear(), context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0), context->Draw(4, 0);
    CHECK(pixel(0, 1, 1) == 0xff0000ff && pixel(0, 6, 1) == 0xff00ff00 && pixel(0, 1, 6) == 0xffff0000 && pixel(0, 6, 6) == 0xffffffff);
    clear(), context->PSSetShader(two, nullptr, 0), context->Draw(4, 0);
    CHECK(pixel(0, 1, 1) == 0 && pixel(0, 6, 1) == 0xff00ffff && pixel(1, 5, 0) == 0xffff0000 && pixel(1, 1, 1) == 0);

    // Six points are one patch of four, and the two that are left draw nothing.
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST);
    clear(), context->VSSetShader(corners, nullptr, 0), context->PSSetShader(colored, nullptr, 0);
    context->HSSetShader(hs, nullptr, 0), context->DSSetShader(ds, nullptr, 0), context->Draw(6, 0);
    CHECK(pixel(0, 1, 1) == 0xff00ff00 && pixel(0, 6, 6) == 0xff00ff00);
    clear(), context->Draw(8, 0);
    CHECK(pixel(0, 4, 2) == 0xffffff00);

    context->HSSetShader(nullptr, nullptr, 0), context->DSSetShader(nullptr, nullptr, 0), context->GSSetShader(gs, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    clear(), context->Draw(1, 1);
    CHECK(pixel(0, 1, 1) == 0 && pixel(0, 6, 6) == 0xff00ffff);
    context->ClearState();
    vs->Release(), corners->Release(), ps->Release(), two->Release(), colored->Release(), hs->Release(), ds->Release(), gs->Release();
    picture->Release(), view->Release(), sampler->Release();
    for (int i = 0; i < 2; i++) targets[i]->Release(), views[i]->Release();
}

// --- Functions around it ---

struct Files : ID3DInclude {
    int open = 0;
    HRESULT WINAPI Open(D3D_INCLUDE_TYPE type, LPCSTR name, LPCVOID parent, LPCVOID *data, UINT *size) override {
        static const char outer[] = "#include <inner.h>\nfloat4 color() { return VALUE; }\n", inner[] = "#define VALUE float4(1, 0, 1, 0)\n";
        const bool is_inner = !strcmp(name, "inner.h");
        if (!is_inner && strcmp(name, "outer.h")) return E_FAIL;
        CHECK(type == (is_inner ? D3D_INCLUDE_SYSTEM : D3D_INCLUDE_LOCAL) && parent == (is_inner ? outer : nullptr));
        *data = is_inner ? inner : outer, *size = UINT(is_inner ? sizeof inner : sizeof outer) - 1, open++;
        return S_OK;
    }
    HRESULT WINAPI Close(LPCVOID) override { return open--, S_OK; }
};
static void around() {
    auto compile_it = function<decltype(&D3DCompile)>("D3DCompile");
    ID3DBlob *code = nullptr, *errors = nullptr;
    const char wrong[] = "float4 main() : SV_Target {\n  return x;\n}";
    CHECK(FAILED(compile_it(wrong, sizeof wrong - 1, "wrong.hlsl", nullptr, nullptr, "main", "ps_4_0", 0, 0, &code, &errors)) && !code && errors);
    if (errors) CHECK(strstr((const char *)errors->GetBufferPointer(), "(2,10") && strstr((const char *)errors->GetBufferPointer(), "error X")), errors->Release(), errors = nullptr;
    CHECK(FAILED(compile_it(wrong, sizeof wrong - 1, nullptr, nullptr, nullptr, "main", "zz_4_0", 0, 0, &code, nullptr)) && !code);

    Files files;
    const char text[] = "#include \"outer.h\"\ncbuffer Scene : register(b2) { float4x4 view; float3 eye = {1, 2, 3}; float far; };\nTexture2D t : register(t4); SamplerState s;\n"
                        "float4 main(float2 at : TEXCOORD3) : SV_Target { return color() * SCALE + t.Sample(s, at) * far + view[1]; }";
    D3D_SHADER_MACRO macros[] = {{"SCALE", "2"}, {nullptr, nullptr}};
    OK(compile_it(text, sizeof text - 1, "main.hlsl", macros, &files, "main", "ps_4_0", 0, 0, &code, &errors));
    CHECK(files.open == 0);
    if (errors) errors->Release(), errors = nullptr;
    if (!code) return;
    ID3D11ShaderReflection *about = nullptr;
    OK(function<decltype(&D3DReflect)>("D3DReflect")(code->GetBufferPointer(), code->GetBufferSize(), IID_ID3D11ShaderReflection, (void **)&about));
    if (about) {
        D3D11_SHADER_DESC d;
        D3D11_SHADER_BUFFER_DESC bd;
        D3D11_SHADER_VARIABLE_DESC vd;
        D3D11_SHADER_INPUT_BIND_DESC bind;
        D3D11_SIGNATURE_PARAMETER_DESC p;
        OK(about->GetDesc(&d)), CHECK(d.ConstantBuffers == 1 && d.BoundResources == 3 && d.InputParameters == 1 && d.OutputParameters == 1);
        OK(about->GetConstantBufferByName("Scene")->GetDesc(&bd)), CHECK(bd.Size == 80 && bd.Variables == 3);
        OK(about->GetVariableByName("eye")->GetDesc(&vd)), CHECK(vd.StartOffset == 64 && vd.Size == 12 && vd.DefaultValue && ((float *)vd.DefaultValue)[2] == 3 && !(vd.uFlags & D3D_SVF_USED));
        OK(about->GetVariableByName("far")->GetDesc(&vd)), CHECK(vd.StartOffset == 76 && vd.uFlags & D3D_SVF_USED);
        OK(about->GetResourceBindingDescByName("t", &bind)), CHECK(bind.BindPoint == 4 && bind.Type == D3D_SIT_TEXTURE);
        OK(about->GetResourceBindingDescByName("Scene", &bind)), CHECK(bind.BindPoint == 2);
        OK(about->GetInputParameterDesc(0, &p)), CHECK(!strcmp(p.SemanticName, "TEXCOORD") && p.SemanticIndex == 3 && p.Mask == 3);
        about->Release();
    }
    ID3DBlob *part = nullptr;
    OK(function<decltype(&D3DGetBlobPart)>("D3DGetBlobPart")(code->GetBufferPointer(), code->GetBufferSize(), D3D_BLOB_INPUT_SIGNATURE_BLOB, 0, &part));
    if (part) CHECK(part->GetBufferSize() < code->GetBufferSize() && !memcmp(part->GetBufferPointer(), "DXBC", 4)), part->Release();
    code->Release();

    const char plain[] = "#define A(x) x + 1\n#if 0\nno\n#endif\nA(2);";
    // Nobody writes shaders as text here. Programs are told so.
    ID3DBlob *listing = (ID3DBlob *)1;
    CHECK(FAILED(function<decltype(&D3DDisassemble)>("D3DDisassemble")(plain, sizeof plain, 0, nullptr, &listing)) && !listing);
    OK(function<decltype(&D3DPreprocess)>("D3DPreprocess")(plain, sizeof plain - 1, nullptr, nullptr, nullptr, &code, nullptr));
    if (code) CHECK(strstr((const char *)code->GetBufferPointer(), "2 + 1") && !strstr((const char *)code->GetBufferPointer(), "no")), code->Release();
}

// --- Models 2 and 3 ---

static const char OLD[] = R"(
    float4x4 place; float4 rows[3]; float4 tint = {1, 1, 1, 1}; int count; sampler2D picture : register(s1);
    struct V { float4 p : POSITION; float2 t : TEXCOORD0; float4 c : COLOR0; };
    V vs(float4 p : POSITION, float2 t : TEXCOORD0) { V v; v.p = mul(p, place); v.t = t; v.c = rows[t.x + 0.25] + saturate(sin(t.y - 2)); return v; }
    float4 ps(V v) : COLOR { float4 c = tex2D(picture, v.t); if (v.t.x > 0.5) c *= tint; else c += v.c * 0.5; return c; }
    float4 loops(float2 t : TEXCOORD0) : COLOR { float4 c = 0; for (int i = 0; i < count; i++) { c += tex2Dlod(picture, float4(t, 0, 0)) * 0.25; if (c.r > 0.6) break; } return c; }
)";
static void old_models() {
    WNDCLASSA c = {0, DefWindowProcA, 0, 0, GetModuleHandleA(nullptr), nullptr, nullptr, nullptr, nullptr, "hlsl"};
    RegisterClassA(&c);
    HWND window = CreateWindowA("hlsl", "", WS_POPUP, 0, 0, 8, 8, nullptr, nullptr, c.hInstance, nullptr);
    IDirect3D9 *nine = Direct3DCreate9(D3D_SDK_VERSION);
    D3DPRESENT_PARAMETERS pp = {};
    pp.BackBufferWidth = pp.BackBufferHeight = 8, pp.BackBufferFormat = D3DFMT_X8R8G8B8, pp.Windowed = TRUE, pp.SwapEffect = D3DSWAPEFFECT_DISCARD, pp.hDeviceWindow = window;
    IDirect3DDevice9 *d = nullptr;
    OK(nine->CreateDevice(0, D3DDEVTYPE_HAL, window, D3DCREATE_HARDWARE_VERTEXPROCESSING, &pp, &d));
    if (!d) return;
    IDirect3DSurface9 *target = nullptr, *copy = nullptr;
    OK(d->CreateRenderTarget(8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, 0, FALSE, &target, nullptr)), OK(d->CreateOffscreenPlainSurface(8, 8, D3DFMT_A8R8G8B8, D3DPOOL_SYSTEMMEM, &copy, nullptr));
    OK(d->SetRenderTarget(0, target));
    IDirect3DTexture9 *texture = nullptr;
    OK(d->CreateTexture(1, 1, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &texture, nullptr));
    D3DLOCKED_RECT l = {};
    OK(texture->LockRect(0, &l, nullptr, 0)), *(DWORD *)l.pBits = 0xff408000, OK(texture->UnlockRect(0)), OK(d->SetTexture(1, texture));
    D3DVERTEXELEMENT9 elements[] = {{0, 0, D3DDECLTYPE_FLOAT3, 0, D3DDECLUSAGE_POSITION, 0}, {0, 12, D3DDECLTYPE_FLOAT2, 0, D3DDECLUSAGE_TEXCOORD, 0}, D3DDECL_END()};
    IDirect3DVertexDeclaration9 *declaration = nullptr;
    OK(d->CreateVertexDeclaration(elements, &declaration)), OK(d->SetVertexDeclaration(declaration));
    const float vertices[4][5] = {{-1, 1, 0, 0, 0}, {1, 1, 0, 1, 0}, {-1, -1, 0, 0, 1}, {1, -1, 0, 1, 1}};
    const char *models[][3] = {{"vs_3_0", "ps_3_0", "loops"}, {"vs_2_0", "ps_2_0", nullptr}, {"vs_1_1", "ps_2_0", nullptr}};
    auto finish = [&](UINT x) {
        D3DLOCKED_RECT r = {};
        OK(d->GetRenderTargetData(target, copy)), OK(copy->LockRect(&r, nullptr, D3DLOCK_READONLY));
        DWORD color = ((DWORD *)((char *)r.pBits + 2 * r.Pitch))[x];
        OK(copy->UnlockRect());
        return color;
    };
    for (auto &m : models) {
        std::string vs = compile(OLD, "vs", m[0]), ps = compile(OLD, "ps", m[1]);
        IDirect3DVertexShader9 *v = nullptr;
        IDirect3DPixelShader9 *p = nullptr;
        if (vs.empty() || ps.empty()) continue;
        // The table of constants says where they are: the larger ones come first.
        CHECK(vs.find("CTAB") != std::string::npos && vs.find("place") != std::string::npos && vs.find("tint") == std::string::npos && ps.find("picture") != std::string::npos);
        OK(d->CreateVertexShader((const DWORD *)vs.data(), &v)), OK(d->CreatePixelShader((const DWORD *)ps.data(), &p));
        OK(d->SetVertexShader(v)), OK(d->SetPixelShader(p));
        const float constants[7][4] = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}, {0, 0, 0, 1}, {0, 0, 1, 0}, {0, 0, 1, 0}, {1, 1, 1, 1}}, tint[4] = {0, 1, 0, 1};
        OK(d->SetVertexShaderConstantF(0, constants[0], 7)), OK(d->SetPixelShaderConstantF(0, tint, 1));
        OK(d->Clear(0, nullptr, D3DCLEAR_TARGET, 0, 1, 0)), OK(d->BeginScene());
        OK(d->DrawPrimitiveUP(D3DPT_TRIANGLESTRIP, 2, vertices, sizeof *vertices)), OK(d->EndScene());
        CHECK(finish(1) == 0xff408080 && finish(6) == 0xff008000);
        if (finish(1) != 0xff408080 || finish(6) != 0xff008000) printf("%s: %08lx %08lx\n", m[0], finish(1), finish(6));
        if (m[2]) {
            std::string loops = compile(OLD, m[2], "ps_3_0");
            IDirect3DPixelShader9 *looping = nullptr;
            OK(d->CreatePixelShader((const DWORD *)loops.data(), &looping)), OK(d->SetPixelShader(looping));
            // The number is an integer register for some compilers, and a float for others.
            const float f[4] = {3, 0, 0, 0};
            const int i[4] = {3, 0, 1, 0};
            OK(d->SetPixelShaderConstantF(0, f, 1)), OK(d->SetPixelShaderConstantI(0, i, 1)), OK(d->BeginScene());
            OK(d->DrawPrimitiveUP(D3DPT_TRIANGLESTRIP, 2, vertices, sizeof *vertices)), OK(d->EndScene());
            CHECK(finish(1) == 0xbf306000);
            if (finish(1) != 0xbf306000) printf("loops: %08lx\n", finish(1));
            looping->Release();
        }
        v->Release(), p->Release();
    }
    declaration->Release(), texture->Release(), target->Release(), copy->Release(), d->Release(), nine->Release();
    DestroyWindow(window);
}

int main(int argc, char **argv) {
    compiler = LoadLibraryA(argc > 1 && strstr(argv[1], ".dll") ? argv[1] : "d3dcompiler_47.dll");
    CHECK(compiler);
    HRESULT r = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context);
    if (r == DXGI_ERROR_UNSUPPORTED) return 43;
    OK(r);
    calculations("cs_5_0"), stages(), around(), old_models();
    context->Release(), device->Release();
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
