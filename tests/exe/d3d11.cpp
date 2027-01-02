// Direct3D 11: compute shaders, drawing, textures, queries and swap chains.
#include <windows.h>
#include <d3d11_1.h>
#include <dxgi1_6.h>
#include <cmath>
#include <cstdio>
#include "shader.h"

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))

static ID3D11Device *device;
static ID3D11DeviceContext *context;

/// Lets go of an object at the end of the block.
template <class T> struct Ptr {
    T *p = nullptr;
    Ptr() = default;
    Ptr(Ptr &&o) : p(o.p) { o.p = nullptr; }
    ~Ptr() { if (p) p->Release(); }
    T **operator&() { return &p; }
    T *operator->() { return p; }
    operator T *() { return p; }
};
using Buffer = Ptr<ID3D11Buffer>;
using Texture = Ptr<ID3D11Texture2D>;

// --- Helpers ---

static Buffer buffer(UINT size, UINT bind, const void *data = nullptr, UINT misc = 0, UINT stride = 0, D3D11_USAGE usage = D3D11_USAGE_DEFAULT) {
    D3D11_BUFFER_DESC d = {size, usage, bind, usage == D3D11_USAGE_DYNAMIC ? (UINT)D3D11_CPU_ACCESS_WRITE : 0, misc, stride};
    D3D11_SUBRESOURCE_DATA init = {data};
    Buffer b;
    CHECK(device->CreateBuffer(&d, data ? &init : nullptr, &b) == S_OK);
    return b;
}
static Texture texture(UINT w, UINT h, DXGI_FORMAT format, UINT bind, const void *data = nullptr, UINT row = 0, UINT mips = 1,
                       UINT array = 1, UINT samples = 1, UINT misc = 0) {
    D3D11_TEXTURE2D_DESC d = {w, h, mips, array, format, {samples, 0}, D3D11_USAGE_DEFAULT, bind, 0, misc};
    D3D11_SUBRESOURCE_DATA init = {data, row};
    Texture t;
    CHECK(device->CreateTexture2D(&d, data ? &init : nullptr, &t) == S_OK);
    return t;
}
/// Copies a buffer or a level of a texture to where the processor can read it.
static std::vector<uint32_t> read(ID3D11Buffer *b) {
    D3D11_BUFFER_DESC d;
    b->GetDesc(&d);
    D3D11_BUFFER_DESC s = {d.ByteWidth, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ};
    Buffer staging;
    device->CreateBuffer(&s, nullptr, &staging);
    context->CopyResource(staging, b);
    D3D11_MAPPED_SUBRESOURCE m;
    CHECK(context->Map(staging, 0, D3D11_MAP_READ, 0, &m) == S_OK);
    std::vector<uint32_t> v((uint32_t *)m.pData, (uint32_t *)m.pData + d.ByteWidth / 4);
    context->Unmap(staging, 0);
    return v;
}
static std::vector<uint32_t> read(ID3D11Texture2D *t, UINT sub = 0) {
    D3D11_TEXTURE2D_DESC d;
    t->GetDesc(&d);
    UINT level = sub % d.MipLevels;
    d.Width = std::max(d.Width >> level, 1u), d.Height = std::max(d.Height >> level, 1u);
    d.MipLevels = d.ArraySize = 1, d.Usage = D3D11_USAGE_STAGING, d.BindFlags = d.MiscFlags = 0, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    Texture staging;
    CHECK(device->CreateTexture2D(&d, nullptr, &staging) == S_OK);
    context->CopySubresourceRegion(staging, 0, 0, 0, 0, t, sub, nullptr);
    D3D11_MAPPED_SUBRESOURCE m;
    std::vector<uint32_t> v;
    CHECK(context->Map(staging, 0, D3D11_MAP_READ, 0, &m) == S_OK);
    UINT words = d.Format == DXGI_FORMAT_R32G32B32A32_UINT || d.Format == DXGI_FORMAT_R32G32B32A32_FLOAT ? 4 : 1;
    for (UINT y = 0; y < d.Height; y++) {
        uint32_t *row = (uint32_t *)((char *)m.pData + y * m.RowPitch);
        v.insert(v.end(), row, row + d.Width * words);
    }
    context->Unmap(staging, 0);
    return v;
}

/// Counts what the pipeline does from here on.
struct Statistics {
    Ptr<ID3D11Query> query;
    Statistics() {
        D3D11_QUERY_DESC d = {D3D11_QUERY_PIPELINE_STATISTICS, 0};
        CHECK(device->CreateQuery(&d, &query) == S_OK && query->GetDataSize() == sizeof(D3D11_QUERY_DATA_PIPELINE_STATISTICS));
        context->Begin(query);
    }
    D3D11_QUERY_DATA_PIPELINE_STATISTICS end() {
        D3D11_QUERY_DATA_PIPELINE_STATISTICS s = {};
        HRESULT r = S_FALSE;
        context->End(query);
        for (int i = 0; i < 5000 && (r = context->GetData(query, &s, sizeof s, 0)) == S_FALSE; i++) Sleep(1);
        CHECK(r == S_OK);
        return s;
    }
};

static Ptr<ID3D11UnorderedAccessView> raw_view(ID3D11Buffer *b, UINT size) {
    D3D11_UNORDERED_ACCESS_VIEW_DESC d = {DXGI_FORMAT_R32_TYPELESS, D3D11_UAV_DIMENSION_BUFFER};
    d.Buffer = {0, size / 4, D3D11_BUFFER_UAV_FLAG_RAW};
    Ptr<ID3D11UnorderedAccessView> v;
    CHECK(device->CreateUnorderedAccessView(b, &d, &v) == S_OK);
    return v;
}
static Ptr<ID3D11ComputeShader> compute_shader(const Shader &s) {
    std::string code = s.build();
    Ptr<ID3D11ComputeShader> cs;
    CHECK(device->CreateComputeShader(code.data(), code.size(), nullptr, &cs) == S_OK);
    return cs;
}
/// Runs a shader that writes to the raw buffer u0, and returns what is in there.
static std::vector<uint32_t> run(const Shader &s, UINT size, UINT x = 1, UINT y = 1) {
    Buffer out = buffer(size, D3D11_BIND_UNORDERED_ACCESS, nullptr, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS);
    auto view = raw_view(out, size);
    auto cs = compute_shader(s);
    context->CSSetShader(cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &view.p, nullptr);
    context->Dispatch(x, y, 1);
    ID3D11UnorderedAccessView *null = nullptr;
    context->CSSetUnorderedAccessViews(0, 1, &null, nullptr);
    return read(out);
}

// --- Compute shaders ---

static void arithmetic() {
    struct { uint32_t op; std::vector<Operand> sources; uint32_t want[4]; } cases[] = {
        {ADD, {flt(1, 2, 3, 4), flt(10)}, {bits(11), bits(12), bits(13), bits(14)}},
        {ADD, {flt(1, 2, 3, 4), -flt(10, 1, 1, 9)}, {bits(-9), bits(1), bits(2), bits(-5)}},
        {MOV, {flt(-1, 2, -3, 4).abs()}, {bits(1), bits(2), bits(3), bits(4)}},
        {MOV | SATURATE, {flt(-1, 2, 0.5, NAN)}, {0, bits(1), bits(0.5), 0}},
        {MOV, {imm(0x7fa00001, 1, 0x80000000, ~0u)}, {0x7fa00001, 1, 0x80000000, ~0u}},
        {MAD, {flt(1, 2, 3, 4), flt(2), flt(0.5)}, {bits(2.5), bits(4.5), bits(6.5), bits(8.5)}},
        {MIN, {flt(1, NAN, 3, -4), flt(2, 5, 2, 2)}, {bits(1), bits(5), bits(2), bits(-4)}},
        {DP3, {flt(1, 2, 3, 100), flt(4, 5, 6, 100)}, {bits(32), bits(32), bits(32), bits(32)}},
        {FTOI, {flt(-1.5, 1e20, NAN, 2.9)}, {~0u, 0x7fffffff, 0, 2}},
        {FTOU, {flt(-1.5, 1e20, NAN, 2.9)}, {0, ~0u, 0, 2}},
        {ITOF, {imm(-3, 7, 0, 1)}, {bits(-3), bits(7), 0, bits(1)}},
        {UTOF, {imm(~0u, 7, 0, 1)}, {bits(4294967296.0f), bits(7), 0, bits(1)}},
        {ROUND_NE, {flt(2.5, 3.5, -2.5, 0.4)}, {bits(2), bits(4), bits(-2), 0}},
        {ROUND_Z, {flt(2.5, 3.5, -2.5, 1.4)}, {bits(2), bits(3), bits(-2), bits(1)}},
        {FRC, {flt(2.5, 3.25, -2.25, 1)}, {bits(0.5), bits(0.25), bits(0.75), 0}},
        {LT, {flt(1, 2, NAN, -1), flt(2, 1, 1, 0)}, {~0u, 0, 0, ~0u}},
        {GE, {flt(1, 2, NAN, 0), flt(2, 1, 1, 0)}, {0, ~0u, 0, ~0u}},
        {NE, {flt(1, 2, NAN, 0), flt(2, 2, NAN, 0)}, {~0u, 0, ~0u, 0}},
        {ILT, {imm(~0u, 1, 2, 3), imm(0, 0, 3, 3)}, {~0u, 0, ~0u, 0}},
        {ULT, {imm(~0u, 1, 2, 3), imm(0, 0, 3, 3)}, {0, 0, ~0u, 0}},
        {IADD, {imm(1, 2, 3, 4), -imm(5, 1, 1, 1)}, {(uint32_t)-4, 1, 2, 3}},
        {IMAX, {imm(~0u, 1, 2, 3), imm(0)}, {0, 1, 2, 3}},
        {UMAX, {imm(~0u, 1, 2, 3), imm(2)}, {~0u, 2, 2, 3}},
        {ISHL, {imm(1, 1, 3, 1), imm(4, 33, 31, 0)}, {16, 2, 0x80000000, 1}},
        {ISHR, {imm(0x80000000, 16, 1, 5), imm(31, 2, 0, 33)}, {~0u, 4, 1, 2}},
        {USHR, {imm(0x80000000, 16, 1, 5), imm(31, 2, 0, 33)}, {1, 4, 1, 2}},
        {MOVC, {imm(1, 0, ~0u, 0), imm(10, 11, 12, 13), imm(20, 21, 22, 23)}, {10, 21, 12, 23}},
        {COUNTBITS, {imm(0xff, 0, ~0u, 5)}, {8, 0, 32, 2}},
        {BFREV, {imm(1, 0, ~0u, 0x80)}, {0x80000000, 0, ~0u, 0x01000000}},
        {FIRSTBIT_HI, {imm(1, 0, ~0u, 0x80)}, {31, ~0u, 0, 24}},
        {FIRSTBIT_LO, {imm(1, 0, ~0u, 0x80)}, {0, ~0u, 0, 7}},
        {FIRSTBIT_SHI, {imm(1, 0, ~0u, (uint32_t)-3)}, {31, ~0u, ~0u, 30}},
        {UBFE, {imm(4, 0, 8, 16), imm(4, 4, 28, 16), imm(0x12345678)}, {7, 0, 1, 0x1234}},
        {IBFE, {imm(4, 0, 8, 16), imm(4, 4, 28, 16), imm(0xf23456f8)}, {~0u, 0, ~0u, 0xfffff234}},
        {BFI, {imm(8), imm(4, 0, 8, 28), imm(0xab), imm(0xffffffff)}, {0xfffffabf, 0xffffffab, 0xffffabff, 0xbfffffff}},
        {F32TOF16, {flt(1, -2, 0.5, 65504)}, {0x3c00, 0xc000, 0x3800, 0x7bff}},
        {F16TOF32, {imm(0x3c00, 0xc000, 0x3800, 0xffff7bff)}, {bits(1), bits(-2), bits(0.5), bits(65504)}},
        {IMAD, {imm(2, 3, 4, 5), imm(10), imm(1)}, {21, 31, 41, 51}},
        {NOT, {imm(0, ~0u, 1, 2)}, {~0u, 0, ~1u, ~2u}},
    };
    Shader s{COMPUTE};
    s.raw_uav(0).temps(2).threads(1, 1, 1);
    uint32_t at = 0;
    for (auto &c : cases) {
        size_t start = s.code.size();
        s.op(c.op, {rw(0)});
        for (auto &o : c.sources) s.code.insert(s.code.end(), o.tokens.begin(), o.tokens.end());
        s.code[start] = c.op | (uint32_t)(s.code.size() - start) << 24;
        s.op(STORE_RAW, {to(UAV, 0), imm(at), r(0)});
        at += 16;
    }
    // Instructions with two results.
    s.op(UDIV, {rw(0), rw(1), imm(7, 9, 1, 100), imm(2, 3, 0, 101)});
    s.op(STORE_RAW, {to(UAV, 0), imm(at), r(0)}).op(STORE_RAW, {to(UAV, 0), imm(at + 16), r(1)});
    s.op(IMUL, {rw(0), rw(1), imm(-1, 0x10000, 3, 0x7fffffff), imm(2, 0x10000, 3, 2)});
    s.op(STORE_RAW, {to(UAV, 0), imm(at + 32), r(0)}).op(STORE_RAW, {to(UAV, 0), imm(at + 48), r(1)});
    s.op(MOV, {rw(0), imm(1, 2, 3, 4)});
    s.op(SWAPC, {rw(0), rw(1), imm(1, 0, 1, 0), r(0), imm(5, 6, 7, 8)});
    s.op(STORE_RAW, {to(UAV, 0), imm(at + 64), r(0)}).op(STORE_RAW, {to(UAV, 0), imm(at + 80), r(1)});
    s.op(RET);
    auto out = run(s, at + 96);
    for (size_t i = 0; i < std::size(cases); i++) {
        if (memcmp(&out[i * 4], cases[i].want, 16)) {
            auto *o = &out[i * 4], *w = cases[i].want;
            printf("instruction %d gives %x %x %x %x instead of %x %x %x %x\n", (int)(cases[i].op & 0x7ff), o[0], o[1], o[2], o[3], w[0], w[1], w[2], w[3]);
            failures++;
        }
    }
    const uint32_t want[] = {3, 3, ~0u, 0, 1, 0, ~0u, 100, ~0u, 1, 0, 0, (uint32_t)-2, 0, 9, 0xfffffffe, 5, 2, 7, 4, 1, 6, 3, 8};
    CHECK(!memcmp(&out[at / 4], want, sizeof(want)));
}

static void control_flow() {
    Shader s{COMPUTE};
    // A table of constants, and registers with a computed number.
    s.code = {CUSTOM_DATA | 3 << 11, 10, 100, 0, 0, 0, 200, 0, 0, 0};
    s.raw_uav(0).temps(3).op(105, {}, {0, 4, 4}).threads(1, 1, 1);
    // for (i = 0; ; i++) { if (i >= 10) break; if (i & 1) continue; sum += i; }
    s.op(MOV, {rw(0), imm(0, 0, 0, 0)}).op(LOOP);
    s.op(UGE, {rw(0, "z"), r(0, "x"), imm(10)}).op(BREAKC | NONZERO, {r(0, "z")});
    s.op(AND, {rw(0, "z"), r(0, "x"), imm(1)}).op(IADD, {rw(0, "x"), r(0, "x"), imm(1)}).op(CONTINUEC | NONZERO, {r(0, "z")});
    s.op(IADD, {rw(0, "y"), r(0, "y"), r(0, "x")}).op(ENDLOOP);
    // switch (x) { case 1: w = 1; break; case 10: case 11: w = 2; break; default: w = 3; }
    s.op(SWITCH, {r(0, "x")}).op(CASE, {imm(1)}).op(MOV, {rw(0, "w"), imm(1)}).op(BREAK);
    s.op(CASE, {imm(10)}).op(CASE, {imm(11)}).op(MOV, {rw(0, "w"), imm(2)}).op(BREAK);
    s.op(DEFAULT).op(MOV, {rw(0, "w"), imm(3)}).op(BREAK).op(ENDSWITCH);
    s.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)});
    s.op(MOV, {rw(1), imm(1, 2, 0, 0)});
    s.op(MOV, {relative(INDEXABLE, 0, 1, r(1, "y"), "xyzw", true), relative(ICB, -1, 0, r(1, "x"), "xxxx")});
    s.op(MOV, {rw(2), operand(swizzle("xyzw"), INDEXABLE, {0, 3})});
    s.op(STORE_RAW, {to(UAV, 0), imm(16), r(2)});
    s.op(IF, {r(0, "x")}).op(MOV, {rw(0, "x"), imm(77)}).op(ELSE).op(MOV, {rw(0, "x"), imm(88)}).op(ENDIF);
    s.op(STORE_RAW, {to(UAV, 0, "x"), imm(32), r(0, "xxxx")}).op(RETC | NONZERO, {r(1, "x")});
    s.op(STORE_RAW, {to(UAV, 0, "x"), imm(36), r(0, "xxxx")}).op(RET);
    auto out = run(s, 48);
    // The even numbers from 0 to 8, one more each because of the order.
    CHECK(out[0] == 10 && out[1] == 25 && out[3] == 2);
    CHECK(out[4] == 200 && out[7] == 200);
    CHECK(out[8] == 88 && out[9] == 0);
}

static void buffers_in_shaders() {
    // Every thread adds its element to a sum of the group, and the last step writes the sums.
    struct Item { uint32_t a, b; };
    Item items[16];
    for (uint32_t i = 0; i < 16; i++) items[i] = {i, 1000 + i};
    Buffer in = buffer(sizeof(items), D3D11_BIND_SHADER_RESOURCE, items, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, 8);
    Ptr<ID3D11ShaderResourceView> srv;
    CHECK(device->CreateShaderResourceView(in, nullptr, &srv) == S_OK);
    uint32_t numbers[8] = {5, 6, 7, 8, 9, 10, 11, 12};
    Buffer constants = buffer(32, D3D11_BIND_CONSTANT_BUFFER, numbers);
    context->CSSetShaderResources(3, 1, &srv.p);
    context->CSSetConstantBuffers(1, 1, &constants.p);

    Shader s{COMPUTE};
    s.constants(1, 2).structured(3, 8).raw_uav(0);
    s.op(159, {operand(0, SHARED, {0})}, {16});
    s.op(95, {operand(mask("xyz"), THREAD, {})}).op(95, {operand(mask("xyz"), GROUP, {})}).op(95, {operand(mask("x"), INDEX_IN_GROUP, {})});
    s.temps(2).threads(4, 1, 1);
    s.op(MOV, {rw(1), imm(0, 0, 0, 0)});
    s.op(STORE_RAW, {to(SHARED, 0, "x"), imm(0), r(1)}).op(SYNC | GROUP_BARRIER);
    s.op(LD_STRUCTURED, {rw(0, "xy"), bare(THREAD, "x"), imm(0), from(TEXTURE, 3)});
    s.op(ATOMIC_IADD, {operand(0, SHARED, {0}), imm(0), r(0, "y")}).op(SYNC | GROUP_BARRIER);
    s.op(LD_RAW, {rw(1, "x"), imm(0), from(SHARED, 0)});
    s.op(ISHL, {rw(1, "y"), bare(GROUP, "x"), imm(3)});
    s.op(STORE_RAW, {to(UAV, 0, "x"), r(1, "y"), r(1, "x")});
    s.op(IADD, {rw(1, "y"), r(1, "y"), imm(4)});
    s.op(IMM_IADD, {rw(1, "z"), operand(0, UAV, {0}), r(1, "y"), cb(1, 1, "z")});
    // Out of range: nothing is written, and zero is read.
    s.op(STORE_RAW, {to(UAV, 0, "x"), imm(4096), r(1, "x")});
    s.op(LD_STRUCTURED, {rw(0, "xy"), imm(16), imm(0), from(TEXTURE, 3)});
    s.op(ATOMIC_IADD, {operand(0, UAV, {0}), r(1, "y"), r(0, "y")});
    s.op(RET);
    auto out = run(s, 32, 4);
    for (uint32_t g = 0; g < 4; g++) {
        CHECK(out[g * 2] == 4 * (1000 + 4 * g) + 6);
        CHECK(out[g * 2 + 1] == 4 * 11);
    }

    // Atomic functions together with loading and storing, on a buffer of texels.
    uint32_t texels[4] = {1, 2, 3, 4};
    Buffer words = buffer(sizeof(texels), D3D11_BIND_UNORDERED_ACCESS, texels);
    D3D11_UNORDERED_ACCESS_VIEW_DESC wd = {DXGI_FORMAT_R32_UINT, D3D11_UAV_DIMENSION_BUFFER};
    wd.Buffer = {0, 4, 0};
    Ptr<ID3D11UnorderedAccessView> view;
    CHECK(device->CreateUnorderedAccessView(words, &wd, &view) == S_OK);
    Shader t{COMPUTE};
    t.uav(0, 1, 4).temps(2).threads(1, 1, 1);
    t.op(IMM_IADD, {rw(0, "x"), operand(0, UAV, {0}), imm(0), imm(10)});
    t.op(LD_UAV, {rw(1), imm(3), from(UAV, 0)}).op(BUFINFO, {rw(0, "y"), from(UAV, 0)});
    t.op(IMAD, {rw(0, "z"), r(1, "w"), imm(100), r(1, "x")}).op(IMAD, {rw(0, "z"), r(0, "y"), imm(1000), r(0, "z")});
    t.op(STORE_UAV, {to(UAV, 0), imm(1), r(0, "zzzz")}).op(STORE_UAV, {to(UAV, 0), imm(4), r(0, "zzzz")});
    t.op(LD_UAV, {rw(1), imm(9), from(UAV, 0)}).op(STORE_UAV, {to(UAV, 0), imm(2), r(1, "xxxx")}).op(RET);
    auto ts = compute_shader(t);
    context->CSSetShader(ts, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &view.p, nullptr);
    context->Dispatch(1, 1, 1);
    out = read(words);
    CHECK(out[0] == 11 && out[1] == 4104 && out[2] == 0 && out[3] == 4);

    // Adding elements to a list, with the counter that the view has.
    Buffer list = buffer(64, D3D11_BIND_UNORDERED_ACCESS, nullptr, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, 4);
    D3D11_UNORDERED_ACCESS_VIEW_DESC d = {DXGI_FORMAT_UNKNOWN, D3D11_UAV_DIMENSION_BUFFER};
    d.Buffer = {0, 16, D3D11_BUFFER_UAV_FLAG_APPEND};
    Ptr<ID3D11UnorderedAccessView> append;
    CHECK(device->CreateUnorderedAccessView(list, &d, &append) == S_OK);
    Shader a{COMPUTE};
    a.structured_uav(0, 4).op(95, {operand(mask("xyz"), THREAD, {})}).temps(1).threads(1, 1, 1);
    a.op(ALLOC, {rw(0, "x"), operand(0, UAV, {0})}).op(IADD, {rw(0, "y"), bare(THREAD, "x"), imm(70)});
    a.op(STORE_STRUCTURED, {to(UAV, 0, "x"), r(0, "x"), imm(0), r(0, "yyyy")}).op(RET);
    auto cs = compute_shader(a);
    UINT start = 2;
    context->CSSetShader(cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &append.p, &start);
    context->Dispatch(3, 1, 1);
    Buffer count = buffer(16, D3D11_BIND_VERTEX_BUFFER);
    context->CopyStructureCount(count, 4, append);
    CHECK(read(count)[1] == 5);
    auto l = read(list);
    CHECK(l[0] == 0 && l[1] == 0 && l[2] + l[3] + l[4] == 70 + 71 + 72 && l[5] == 0);
    UINT fill[4] = {0x12345678, 0, 0, 0};
    context->ClearUnorderedAccessViewUint(append, fill);
    CHECK(read(list)[15] == 0x12345678);
    context->ClearState();
}

/// Numbers of type double, which take two components.
static void doubles() {
    D3D11_FEATURE_DATA_DOUBLES supported;
    CHECK(device->CheckFeatureSupport(D3D11_FEATURE_DOUBLES, &supported, sizeof supported) == S_OK && supported.DoublePrecisionFloatShaderOps);
    auto pair = [](double a, double b) {
        uint32_t n[4];
        memcpy(n, &a, 8), memcpy(n + 2, &b, 8);
        return imm(n[0], n[1], n[2], n[3]);
    };
    const double A = 1.0 / 3, B = -1e200, C = 12345.678;
    Shader s{COMPUTE};
    s.raw_uav(0).temps(3).threads(1, 1, 1);
    int at = 0;
    auto keep = [&](const char *part = "xyzw") { s.op(STORE_RAW, {to(UAV, 0, part), imm(at), r(1)}), at += 16; };
    s.op(DMOV, {rw(0), pair(A, B)});
    s.op(DADD, {rw(1), r(0), pair(C, 1)}), keep();
    s.op(DMUL, {rw(1), r(0, "zwxy"), -r(0)}), keep();
    s.op(DDIV, {rw(1), r(0).abs(), pair(C, C)}), keep();
    s.op(DFMA, {rw(1), r(0), pair(3, 2), pair(-1, C)}), keep();
    s.op(DMAX, {rw(1, "xy"), r(0), r(0, "zwxy")}).op(DMIN | SATURATE, {rw(1, "zw"), r(0), pair(7, 7)}), keep();
    s.op(DLESS, {rw(2, "xy"), r(0), pair(0, 0)}).op(DMOVC, {rw(1), r(2), pair(1, 2), pair(3, 4)}), keep();
    s.op(ITOD, {rw(1), imm(uint32_t(-5), 7, 0, 0)}), keep();
    s.op(DTOF, {rw(1, "xz"), pair(A, C)}).op(DTOI, {rw(1, "y"), pair(-7.9, 0)}).op(DTOU, {rw(1, "w"), pair(4e9, 0)}), keep();
    s.op(FTOD, {rw(1), flt(0.1f, -2, 0, 0)}), keep();
    s.op(RET);
    auto out = run(s, at);
    auto *d = (const double *)out.data();
    CHECK(d[0] == A + C && d[1] == B + 1 && d[2] == B * -A && d[3] == A * -B && d[4] == A / C && d[5] == -B / C);
    CHECK(d[6] == fma(A, 3, -1) && d[7] == B * 2 + C && d[8] == A && d[9] == 0 && d[10] == 3 && d[11] == 2);
    CHECK(d[12] == -5 && d[13] == 7);
    CHECK(out[28] == bits(float(A)) && out[29] == uint32_t(-7) && out[30] == bits(float(C)) && out[31] == 4000000000u);
    CHECK(d[16] == 0.1f && d[17] == -2);
}
static void textures_in_shaders() {
    // Two levels, the second one in a single color.
    uint32_t pixels[16], small[4] = {0xff00ff00, 0xff00ff00, 0xff00ff00, 0xff00ff00};
    for (int i = 0; i < 16; i++) pixels[i] = i & 1 ? 0xffffffff : 0xff000000;
    D3D11_TEXTURE2D_DESC d = {4, 4, 2, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE};
    D3D11_SUBRESOURCE_DATA init[2] = {{pixels, 16}, {small, 8}};
    Texture t;
    CHECK(device->CreateTexture2D(&d, init, &t) == S_OK);
    Ptr<ID3D11ShaderResourceView> srv;
    CHECK(device->CreateShaderResourceView(t, nullptr, &srv) == S_OK);
    D3D11_SHADER_RESOURCE_VIEW_DESC vd;
    srv->GetDesc(&vd);
    CHECK(vd.ViewDimension == D3D11_SRV_DIMENSION_TEXTURE2D && vd.Format == d.Format);
    // A buffer with a format. The view starts in the middle of 16 bytes, which Metal does not allow by itself.
    uint8_t bytes[20] = {9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 9, 255, 0, 51, 102, 0, 255, 0, 255};
    Buffer b = buffer(20, D3D11_BIND_SHADER_RESOURCE, bytes);
    D3D11_SHADER_RESOURCE_VIEW_DESC bd = {DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_SRV_DIMENSION_BUFFER};
    bd.Buffer.FirstElement = 3, bd.Buffer.NumElements = 2;
    Ptr<ID3D11ShaderResourceView> texels;
    CHECK(device->CreateShaderResourceView(b, &bd, &texels) == S_OK);
    D3D11_SAMPLER_DESC sd = {D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP};
    sd.MaxLOD = D3D11_FLOAT32_MAX;
    Ptr<ID3D11SamplerState> point, linear;
    CHECK(device->CreateSamplerState(&sd, &point) == S_OK);
    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_LINEAR;
    CHECK(device->CreateSamplerState(&sd, &linear) == S_OK);
    ID3D11ShaderResourceView *views[] = {srv, texels};
    ID3D11SamplerState *samplers[] = {point, linear};
    context->CSSetShaderResources(0, 2, views);
    context->CSSetSamplers(0, 2, samplers);

    Shader s{COMPUTE};
    s.dcl_sampler(0).dcl_sampler(1).texture(0, 3).texture(1, 1).raw_uav(0).temps(1).threads(1, 1, 1);
    s.op(SAMPLE_L, {rw(0), flt(1.375, 0.1, 0, 0), from(TEXTURE, 0), sampler(0), flt(0)}).op(STORE_RAW, {to(UAV, 0), imm(0), r(0)});
    s.op(SAMPLE_L, {rw(0), flt(0.25, 0.1, 0, 0), from(TEXTURE, 0), sampler(1), flt(0)}).op(STORE_RAW, {to(UAV, 0), imm(16), r(0)});
    s.op(SAMPLE_L, {rw(0), flt(0.25, 0.1, 0, 0), from(TEXTURE, 0, "yxzw"), sampler(1), flt(1)}).op(STORE_RAW, {to(UAV, 0), imm(32), r(0)});
    s.op(LD, {rw(0), imm(3, 2, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(48), r(0)});
    s.op(LD, {rw(0), imm(0, 0, 0, 0), from(TEXTURE, 1)}).op(STORE_RAW, {to(UAV, 0), imm(64), r(0)});
    s.op(LD, {rw(0), imm(9, 0, 0, 0), from(TEXTURE, 1)}).op(STORE_RAW, {to(UAV, 0), imm(80), r(0)});
    s.op(RESINFO | 2 << 11, {rw(0), imm(1), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(96), r(0)});
    s.op(GATHER4, {rw(0), flt(0.5, 0.5, 0, 0), from(TEXTURE, 0), operand(2 | 2 << 2, SAMPLER, {0})}).op(STORE_RAW, {to(UAV, 0), imm(112), r(0)});
    s.op(RET);
    auto out = run(s, 128);
    auto *f = (float *)out.data();
    CHECK(f[0] == 1 && f[3] == 1);
    CHECK(fabsf(f[4] - 0.5f) < 0.01f && f[7] == 1);
    CHECK(f[8] == 1 && f[9] == 0 && f[10] == 0);
    CHECK(f[12] == 1 && f[13] == 1);
    CHECK(f[16] == 1 && f[17] == 0 && fabsf(f[18] - 0.2f) < 1e-6f && fabsf(f[19] - 0.4f) < 1e-6f);
    CHECK(f[20] == 0 && f[23] == 0);
    CHECK(out[24] == 2 && out[25] == 2 && out[26] == 0 && out[27] == 2);
    CHECK(f[28] == 1 && f[29] == 0 && f[30] == 0 && f[31] == 1);
    context->ClearState();

    // Texels of three numbers, which Metal does not have. Prey keeps positions in them.
    float places[12] = {9, 9, 9, 1, 2, 3, 4, 5, 6, 7, 8, 9};
    Buffer three = buffer(sizeof places, D3D11_BIND_SHADER_RESOURCE, places);
    bd.Format = DXGI_FORMAT_R32G32B32_FLOAT, bd.Buffer.FirstElement = 1, bd.Buffer.NumElements = 2;
    Ptr<ID3D11ShaderResourceView> triples;
    UINT support = 0;
    CHECK(device->CheckFormatSupport(bd.Format, &support) == S_OK && support & D3D11_FORMAT_SUPPORT_BUFFER);
    CHECK(device->CreateShaderResourceView(three, &bd, &triples) == S_OK);
    context->CSSetShaderResources(0, 1, &triples.p);
    Shader x{COMPUTE};
    x.texture(0, 1).raw_uav(0).temps(1).threads(1, 1, 1);
    for (int i = 0; i < 3; i++) x.op(LD, {rw(0), imm(i, 0, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(i * 16), r(0)});
    x.op(BUFINFO, {rw(0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(48), r(0)}).op(RET);
    out = run(x, 64);
    f = (float *)out.data();
    CHECK(f[0] == 1 && f[1] == 2 && f[2] == 3 && f[3] == 1 && f[4] == 4 && f[5] == 5 && f[6] == 6 && f[7] == 1);
    CHECK(f[8] == 0 && f[11] == 0 && out[12] == 2);
    context->ClearState();

    // Writing to a texture.
    Texture target = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D11_BIND_UNORDERED_ACCESS);
    Ptr<ID3D11UnorderedAccessView> uav;
    CHECK(device->CreateUnorderedAccessView(target, nullptr, &uav) == S_OK);
    Shader w{COMPUTE};
    w.uav(0, 3, 4).op(95, {operand(mask("xyz"), THREAD, {})}).temps(1).threads(2, 2, 1);
    w.op(IMAD, {rw(0, "x"), bare(THREAD, "y"), imm(4), bare(THREAD, "x")});
    w.op(STORE_UAV, {to(UAV, 0), bare(THREAD, "xyyy"), r(0, "xxxx")}).op(RET);
    auto cs = compute_shader(w);
    UINT fill[4] = {99, 0, 0, 0};
    context->ClearUnorderedAccessViewUint(uav, fill);
    context->CSSetShader(cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &uav.p, nullptr);
    context->Dispatch(1, 2, 1);
    auto p = read(target);
    CHECK(p[0] == 0 && p[1] == 1 && p[2] == 99 && p[13] == 13 && p[15] == 99);
    context->ClearState();
}

/// Atomic functions on typed unordered access textures.
static void atomic_textures() {
    uint32_t pixels[16] = {};
    pixels[0] = 7;
    pixels[2 * 4 + 1] = 3;
    Texture target = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D11_BIND_UNORDERED_ACCESS, pixels, 16);
    Ptr<ID3D11UnorderedAccessView> view;
    CHECK(device->CreateUnorderedAccessView(target, nullptr, &view) == S_OK);
    Shader s{COMPUTE};
    s.uav(0, 3, 4).temps(3).threads(1, 1, 1);
    // Add three to (1,2), then save the old value at (0,0).
    s.op(IMM_IADD, {rw(0, "x"), operand(0, UAV, {0}), imm(1, 2, 0, 0), imm(3)});
    s.op(STORE_UAV, {to(UAV, 0), imm(0, 0, 0, 0), r(0, "xxxx")});
    // Replace six with three, then compare and exchange three for nine.
    s.op(ATOMIC_XOR, {operand(0, UAV, {0}), imm(1, 2, 0, 0), imm(5)});
    s.op(IMM_COMPARE, {rw(1, "x"), operand(0, UAV, {0}), imm(1, 2, 0, 0), imm(3), imm(9)});
    s.op(STORE_UAV, {to(UAV, 0), imm(0, 1, 0, 0), r(1, "xxxx")});
    // Both maximums leave nine and the second one returns it.
    s.op(ATOMIC_UMAX, {operand(0, UAV, {0}), imm(1, 2, 0, 0), imm(4)});
    s.op(IMM_UMAX, {rw(2, "x"), operand(0, UAV, {0}), imm(1, 2, 0, 0), imm(7)});
    s.op(STORE_UAV, {to(UAV, 0), imm(0, 2, 0, 0), r(2, "xxxx")});
    s.op(RET);
    auto cs = compute_shader(s);
    context->CSSetShader(cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &view.p, nullptr);
    context->Dispatch(1, 1, 1);
    auto out = read(target);
    CHECK(out[0] == 3 && out[4] == 3 && out[8] == 9 && out[2 * 4 + 1] == 9 && out[6] == 0);
    context->ClearState();

    int32_t signed_pixels[8] = {0, -5, 0, 0, 0, 0, 0, 0};
    Texture signed_target = texture(4, 2, DXGI_FORMAT_R32_SINT, D3D11_BIND_UNORDERED_ACCESS,
                                   signed_pixels, 16);
    Ptr<ID3D11UnorderedAccessView> signed_view;
    CHECK(device->CreateUnorderedAccessView(signed_target, nullptr, &signed_view) == S_OK);
    Shader t{COMPUTE};
    t.uav(0, 3, 3).temps(2).threads(1, 1, 1);
    t.op(IMM_IADD, {rw(0, "x"), operand(0, UAV, {0}), imm(1, 0, 0, 0), imm(3)});
    t.op(STORE_UAV, {to(UAV, 0), imm(0, 1, 0, 0), r(0, "xxxx")});
    t.op(RET);
    auto signed_cs = compute_shader(t);
    context->CSSetShader(signed_cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &signed_view.p, nullptr);
    context->Dispatch(1, 1, 1);
    out = read(signed_target);
    CHECK(out[0] == 0 && out[1] == (uint32_t)-2 && out[4] == (uint32_t)-5 && out[5] == 0);
    context->ClearState();

    // The coordinate of a texture array has the slice as its third number.
    Texture slices = texture(2, 2, DXGI_FORMAT_R32_UINT, D3D11_BIND_UNORDERED_ACCESS, nullptr, 0, 1, 2);
    Ptr<ID3D11UnorderedAccessView> slice_view;
    CHECK(device->CreateUnorderedAccessView(slices, nullptr, &slice_view) == S_OK);
    UINT zero[4] = {};
    context->ClearUnorderedAccessViewUint(slice_view, zero);
    Shader a{COMPUTE};
    a.uav(0, 8, 4).temps(1).threads(1, 1, 1);
    a.op(ATOMIC_IADD, {operand(0, UAV, {0}), imm(1, 1, 1, 0), imm(7)}).op(RET);
    auto array_cs = compute_shader(a);
    context->CSSetShader(array_cs, nullptr, 0);
    context->CSSetUnorderedAccessViews(0, 1, &slice_view.p, nullptr);
    context->Dispatch(1, 1, 1);
    CHECK(read(slices, 0)[3] == 0 && read(slices, 1)[3] == 7);
    context->ClearState();
}

static Ptr<ID3D11PixelShader> pixel_shader(const Shader &s);
static Shader plain();
static void set_viewport(float w, float h);
static void set_color(ID3D11Buffer *b, float x, float y, float z, float w);

/// A vertex shader writes its outputs to buffers, and DrawAuto draws them again.
static void stream_output() {
    const float places[4][3] = {
        {-0.8f, -0.8f, 0.1f}, {0.0f, -0.8f, 0.2f}, {-0.8f, 0.0f, 0.3f}, {0.0f, 0.0f, 0.4f},
    };
    Buffer vertices = buffer(sizeof places, D3D11_BIND_VERTEX_BUFFER, places);
    Shader v{VERTEX, {{"POSITION", 0, 0, 3, 0, 15}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0, "xyz")});
    v.op(101, {to(OUTPUT, 0)}).op(101, {to(OUTPUT, 1)}).temps(1);
    v.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 1, "w"), flt(0)}).op(RET);
    std::string code = v.build();
    Ptr<ID3D11VertexShader> vs;
    CHECK(device->CreateVertexShader(code.data(), code.size(), nullptr, &vs) == S_OK);
    D3D11_INPUT_ELEMENT_DESC element = {
        "POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0,
    };
    Ptr<ID3D11InputLayout> layout;
    CHECK(device->CreateInputLayout(&element, 1, code.data(), code.size(), &layout) == S_OK);
    Buffer colors = buffer(6 * 16, D3D11_BIND_STREAM_OUTPUT | D3D11_BIND_VERTEX_BUFFER);
    Buffer heights = buffer(6 * 4, D3D11_BIND_STREAM_OUTPUT);
    D3D11_SO_DECLARATION_ENTRY declarations[] = {
        {0, "COLOR", 0, 0, 3, 0},
        {0, "SV_Position", 0, 1, 1, 0},
        {0, "SV_Position", 0, 1, 1, 1},
    };
    UINT strides[2] = {16, 4};
    Ptr<ID3D11GeometryShader> geometry;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 3, strides, 2, 0,
                                                      nullptr, &geometry) == S_OK);
    context->IASetInputLayout(layout);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(geometry, nullptr, 0);
    ID3D11Buffer *targets[] = {colors, heights};
    UINT offsets[] = {0, 0};
    context->SOSetTargets(2, targets, offsets);
    ID3D11Buffer *source[] = {vertices};
    UINT source_stride[] = {12}, source_offset[] = {0};
    context->IASetVertexBuffers(0, 1, source, source_stride, source_offset);
    D3D11_QUERY_DESC stats_desc = {D3D11_QUERY_SO_STATISTICS, 0};
    D3D11_QUERY_DESC overflow_desc = {D3D11_QUERY_SO_OVERFLOW_PREDICATE, 0};
    Ptr<ID3D11Query> stats, overflow;
    CHECK(device->CreateQuery(&stats_desc, &stats) == S_OK);
    CHECK(device->CreateQuery(&overflow_desc, &overflow) == S_OK);
    context->Begin(stats);
    context->Begin(overflow);
    context->Draw(4, 0);
    context->End(stats);
    context->End(overflow);
    D3D11_QUERY_DATA_SO_STATISTICS statistics = {};
    BOOL spilled = TRUE;
    auto wait_data = [&](ID3D11Query *query, void *data, UINT size) {
        HRESULT result;
        while ((result = context->GetData(query, data, size, 0)) == S_FALSE) Sleep(0);
        CHECK(result == S_OK);
    };
    wait_data(stats, &statistics, sizeof statistics);
    wait_data(overflow, &spilled, sizeof spilled);
    CHECK(statistics.NumPrimitivesWritten == 2 && statistics.PrimitivesStorageNeeded == 2 && !spilled);
    auto out = read(colors);
    auto height = read(heights);
    const int order[] = {0, 1, 2, 1, 3, 2};
    for (int i = 0; i < 6; i++) {
        const float *p = places[order[i]];
        CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
        CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
    }
    uint32_t indirect_arguments[4] = {4, 1, 0, 0};
    Buffer indirect = buffer(16, 0, indirect_arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    Buffer indirect_colors = buffer(6 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer indirect_heights = buffer(6 * 4, D3D11_BIND_STREAM_OUTPUT);
    ID3D11Buffer *indirect_targets[] = {indirect_colors, indirect_heights};
    UINT indirect_offsets[] = {0, 0};
    context->SOSetTargets(2, indirect_targets, indirect_offsets);
    context->DrawInstancedIndirect(indirect, 1);
    context->DrawInstancedIndirect(indirect, 4);
    context->DrawIndexedInstancedIndirect(indirect, 0);
    context->DrawInstancedIndirect(indirect, 0xfffffffc);
    context->DrawInstancedIndirect(indirect, 0);
    out = read(indirect_colors);
    height = read(indirect_heights);
    for (int i = 0; i < 6; i++) {
        const float *p = places[order[i]];
        CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
        CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
    }

    // DrawAuto takes the count from the buffer bound to the input assembler.
    context->SOSetTargets(0, nullptr, nullptr);
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Buffer color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(color, 1, 0, 0, 1);
    auto ps = pixel_shader(plain());
    context->PSSetShader(ps, nullptr, 0);
    context->PSSetConstantBuffers(0, 1, &color.p);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    D3D11_RASTERIZER_DESC raster = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    raster.DepthClipEnable = TRUE;
    Ptr<ID3D11RasterizerState> cull_none;
    CHECK(device->CreateRasterizerState(&raster, &cull_none) == S_OK);
    context->RSSetState(cull_none);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->IASetVertexBuffers(0, 1, &colors.p, strides, source_offset);
    set_viewport(8, 8);
    float black[4] = {};
    context->ClearRenderTargetView(rtv, black);
    context->DrawAuto();
    out = read(target);
    bool painted = false;
    for (int i = 0; i < 64; i++) {
        painted |= out[i] == 0xff0000ff;
    }
    CHECK(painted);

    // Indexed draws use the index buffer for the vertices that are streamed out.
    uint16_t indices[] = {0, 1, 2, 1, 3, 2};
    Buffer index = buffer(sizeof indices, D3D11_BIND_INDEX_BUFFER, indices);
    Buffer indexed_colors = buffer(6 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer indexed_heights = buffer(6 * 4, D3D11_BIND_STREAM_OUTPUT);
    ID3D11Buffer *indexed_targets[] = {indexed_colors, indexed_heights};
    context->SOSetTargets(2, indexed_targets, offsets);
    context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->IASetVertexBuffers(0, 1, source, source_stride, source_offset);
    context->DrawIndexed(6, 0, 0);
    out = read(indexed_colors);
    height = read(indexed_heights);
    for (int i = 0; i < 6; i++) {
        const float *p = places[order[i]];
        CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
        CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
    }

    // A buffer that is too small reports an overflow and writes only whole primitives.
    Buffer small_colors = buffer(4 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer small_heights = buffer(4 * 4, D3D11_BIND_STREAM_OUTPUT);
    ID3D11Buffer *small_targets[] = {small_colors, small_heights};
    context->Begin(stats);
    context->Begin(overflow);
    context->SOSetTargets(2, small_targets, offsets);
    context->IASetVertexBuffers(0, 1, source, source_stride, source_offset);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    context->Draw(4, 0);
    context->End(stats);
    context->End(overflow);
    spilled = FALSE;
    wait_data(stats, &statistics, sizeof statistics);
    wait_data(overflow, &spilled, sizeof spilled);
    CHECK(statistics.NumPrimitivesWritten == 1 && statistics.PrimitivesStorageNeeded == 2 && spilled);

    // An offset of -1 continues after what an earlier draw wrote.
    Buffer appended_colors = buffer(12 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer appended_heights = buffer(12 * 4, D3D11_BIND_STREAM_OUTPUT);
    ID3D11Buffer *appended_targets[] = {appended_colors, appended_heights};
    context->SOSetTargets(2, appended_targets, offsets);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    context->IASetVertexBuffers(0, 1, source, source_stride, source_offset);
    context->Draw(4, 0);
    UINT append_offsets[] = {~0u, ~0u};
    context->SOSetTargets(0, nullptr, nullptr);
    context->SOSetTargets(2, appended_targets, append_offsets);
    context->Draw(4, 0);
    out = read(appended_colors);
    height = read(appended_heights);
    for (int i = 0; i < 12; i++) {
        const float *p = places[order[i % 6]];
        CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
        CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
    }

    // A deferred context records stream output and plays it later.
    Ptr<ID3D11DeviceContext> deferred_ctx;
    CHECK(device->CreateDeferredContext(0, &deferred_ctx) == S_OK);
    Buffer deferred_colors = buffer(12 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer deferred_heights = buffer(12 * 4, D3D11_BIND_STREAM_OUTPUT);
    deferred_ctx->IASetInputLayout(layout);
    deferred_ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    deferred_ctx->VSSetShader(vs, nullptr, 0);
    deferred_ctx->GSSetShader(geometry, nullptr, 0);
    deferred_ctx->IASetVertexBuffers(0, 1, source, source_stride, source_offset);
    ID3D11Buffer *deferred_targets[] = {deferred_colors, deferred_heights};
    deferred_ctx->SOSetTargets(2, deferred_targets, offsets);
    deferred_ctx->Draw(4, 0);
    deferred_ctx->SOSetTargets(0, nullptr, nullptr);
    deferred_ctx->SOSetTargets(2, deferred_targets, append_offsets);
    deferred_ctx->Draw(4, 0);
    Ptr<ID3D11CommandList> list;
    CHECK(deferred_ctx->FinishCommandList(FALSE, &list) == S_OK);
    context->ExecuteCommandList(list, FALSE);
    out = read(deferred_colors);
    height = read(deferred_heights);
    for (int i = 0; i < 12; i++) {
        const float *p = places[order[i % 6]];
        CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
        CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
    }
    context->ClearState();
}

/// Stream output from a vertex shader discards adjacent vertices and expands strips to lists.
static void adjacency_stream_output() {
    const float points[8][3] = {
        {0, 10, 20}, {1, 11, 21}, {2, 12, 22}, {3, 13, 23},
        {4, 14, 24}, {5, 15, 25}, {6, 16, 26}, {7, 17, 27},
    };
    Buffer vertices = buffer(sizeof points, D3D11_BIND_VERTEX_BUFFER, points);
    Shader v{VERTEX, {{"POSITION", 0, 0, 3, 0, 15}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0, "xyz")});
    v.op(101, {to(OUTPUT, 0)}).op(101, {to(OUTPUT, 1)}).temps(1);
    v.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 1, "w"), flt(0)}).op(RET);
    std::string code = v.build();
    Ptr<ID3D11VertexShader> vs;
    CHECK(device->CreateVertexShader(code.data(), code.size(), nullptr, &vs) == S_OK);
    D3D11_INPUT_ELEMENT_DESC element = {
        "POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0,
    };
    Ptr<ID3D11InputLayout> layout;
    CHECK(device->CreateInputLayout(&element, 1, code.data(), code.size(), &layout) == S_OK);
    Buffer colors = buffer(6 * 16, D3D11_BIND_STREAM_OUTPUT);
    Buffer heights = buffer(6 * 4, D3D11_BIND_STREAM_OUTPUT);
    D3D11_SO_DECLARATION_ENTRY declarations[] = {
        {0, "COLOR", 0, 0, 3, 0},
        {0, "SV_Position", 0, 1, 1, 0},
        {0, "SV_Position", 0, 1, 1, 1},
    };
    UINT strides[2] = {16, 4};
    Ptr<ID3D11GeometryShader> geometry;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 3, strides, 2, 0,
                                                      nullptr, &geometry) == S_OK);
    uint16_t indices[] = {5, 4, 3, 2, 1, 0};
    Buffer index = buffer(sizeof indices, D3D11_BIND_INDEX_BUFFER, indices);
    Ptr<ID3D11Query> stats;
    D3D11_QUERY_DESC stats_desc = {D3D11_QUERY_SO_STATISTICS, 0};
    CHECK(device->CreateQuery(&stats_desc, &stats) == S_OK);
    context->IASetInputLayout(layout);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(geometry, nullptr, 0);
    ID3D11Buffer *targets[] = {colors, heights};
    UINT offsets[] = {0, 0};
    UINT source_stride[] = {12}, source_offset[] = {0};
    context->IASetVertexBuffers(0, 1, &vertices.p, source_stride, source_offset);
    auto draw = [&](D3D11_PRIMITIVE_TOPOLOGY topology, UINT count, const int *order, int written, UINT primitives,
                    bool indexed, UINT instances) {
        context->SOSetTargets(2, targets, offsets);
        context->IASetPrimitiveTopology(topology);
        if (indexed) {
            context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 0);
        }
        context->Begin(stats);
        if (indexed) {
            context->DrawIndexedInstanced(count, instances, 0, 0, 0);
        } else {
            context->DrawInstanced(count, instances, 0, 0);
        }
        context->End(stats);
        D3D11_QUERY_DATA_SO_STATISTICS answer = {};
        HRESULT result;
        while ((result = context->GetData(stats, &answer, sizeof answer, 0)) == S_FALSE) Sleep(0);
        CHECK(result == S_OK);
        CHECK(answer.NumPrimitivesWritten == primitives && answer.PrimitivesStorageNeeded == primitives);
        auto out = read(colors);
        auto height = read(heights);
        for (int i = 0; i < written; i++) {
            const float *p = points[order[i]];
            CHECK(out[i * 4] == bits(p[0]) && out[i * 4 + 1] == bits(p[1]) && out[i * 4 + 2] == bits(p[2]));
            CHECK(out[i * 4 + 3] == bits(p[1]) && height[i] == bits(p[1]));
        }
    };
    const int line_order[] = {1, 2, 2, 3}, triangle_order[] = {0, 2, 4, 2, 6, 4};
    draw(D3D11_PRIMITIVE_TOPOLOGY_LINELIST_ADJ, 4, line_order, 2, 1, false, 1);
    draw(D3D11_PRIMITIVE_TOPOLOGY_LINESTRIP_ADJ, 5, line_order, 4, 2, false, 1);
    draw(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ, 6, triangle_order, 3, 1, false, 1);
    draw(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP_ADJ, 8, triangle_order, 6, 2, false, 1);
    const int indexed_order[] = {5, 3, 1};
    draw(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ, 6, indexed_order, 3, 1, true, 1);
    const int repeated_order[] = {1, 2, 1, 2};
    draw(D3D11_PRIMITIVE_TOPOLOGY_LINELIST_ADJ, 4, repeated_order, 4, 2, false, 2);
    context->ClearState();
}

// --- Drawing ---

static Ptr<ID3D11VertexShader> vertex_shader(const Shader &s) {
    std::string code = s.build();
    Ptr<ID3D11VertexShader> vs;
    CHECK(device->CreateVertexShader(code.data(), code.size(), nullptr, &vs) == S_OK);
    return vs;
}
static Ptr<ID3D11PixelShader> pixel_shader(const Shader &s) {
    std::string code = s.build();
    Ptr<ID3D11PixelShader> ps;
    CHECK(device->CreatePixelShader(code.data(), code.size(), nullptr, &ps) == S_OK);
    return ps;
}
/// Covers everything with three vertices without a buffer. The depth comes from cb0[0].x.
static Shader cover() {
    Shader s{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 3}}};
    s.constants(0, 1).op(96, {to(INPUTS, 0, "x")}, {6}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xy")}).temps(1);
    s.op(IEQ, {rw(0, "xy"), from(INPUTS, 0, "xxxx"), imm(2, 1, 0, 0)});
    s.op(MOVC, {rw(0, "xy"), r(0), flt(3, 3, 0, 0), flt(-1, -1, 0, 0)});
    s.op(MOV, {to(OUTPUT, 0, "xy"), r(0)}).op(MOV, {to(OUTPUT, 0, "z"), cb(0, 0, "x")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)});
    s.op(MAD, {to(OUTPUT, 1, "xy"), r(0), flt(0.5, -0.5, 0, 0), flt(0.5, 0.5, 0, 0)}).op(RET);
    return s;
}
/// Always draws cb0[0].
static Shader plain() {
    Shader s{PIXEL, {}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    return s.constants(0, 1).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), cb(0, 0)}).op(RET);
}
static void set_viewport(float w, float h) {
    D3D11_VIEWPORT v = {0, 0, w, h, 0, 1};
    context->RSSetViewports(1, &v);
}
static void set_color(ID3D11Buffer *b, float x, float y, float z, float w) {
    float all[4] = {x, y, z, w};
    context->UpdateSubresource(b, 0, nullptr, all, 0, 0);
}

static void vertices() {
    // Each instance is one pixel. The colors tell what the shader has seen.
    Texture target = texture(8, 1, DXGI_FORMAT_R32G32B32A32_UINT, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX,
             {{"POSITION", 0, 0, 3, 0, 0x303}, {"CELL", 0, 0, 1, 1, 0x101}, {"SV_VertexID", 0, 6, 1, 2, 0x101}, {"SV_InstanceID", 0, 8, 1, 3, 0x101}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"DATA", 0, 0, 1, 1, 15}}};
    v.op(95, {to(INPUTS, 0, "xy")}).op(95, {to(INPUTS, 1, "x")}).op(96, {to(INPUTS, 2, "x")}, {6}).op(96, {to(INPUTS, 3, "x")}, {8});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)}).temps(1);
    v.op(UTOF, {rw(0, "x"), from(INPUTS, 1, "x")}).op(ADD, {rw(0, "x"), r(0, "x"), from(INPUTS, 0, "x")});
    v.op(MAD, {to(OUTPUT, 0, "x"), r(0, "x"), flt(0.25), flt(-1)}).op(MOV, {to(OUTPUT, 0, "y"), from(INPUTS, 0, "y")});
    v.op(MOV, {to(OUTPUT, 0, "zw"), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 1, "x"), from(INPUTS, 1, "x")}).op(MOV, {to(OUTPUT, 1, "y"), from(INPUTS, 2, "x")});
    v.op(MOV, {to(OUTPUT, 1, "z"), from(INPUTS, 3, "x")}).op(MOV, {to(OUTPUT, 1, "w"), imm(7)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"DATA", 0, 0, 1, 1, 0xf0f}}, {{"SV_Target", 0, 64, 1, 0, 15}}};
    p.op(98 | 1 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string code = v.build();
    D3D11_INPUT_ELEMENT_DESC elements[] = {
        {"position", 0, DXGI_FORMAT_R32G32_FLOAT, 0, D3D11_APPEND_ALIGNED_ELEMENT, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"CELL", 0, DXGI_FORMAT_R16_UINT, 1, 2, D3D11_INPUT_PER_INSTANCE_DATA, 1},
    };
    Ptr<ID3D11InputLayout> layout;
    CHECK(device->CreateInputLayout(elements, 1, code.data(), code.size(), &layout) == E_INVALIDARG);
    CHECK(device->CreateInputLayout(elements, 2, code.data(), code.size(), &layout) == S_OK);
    float corners[] = {9, 9, 0, 1, 1, 1, 0, -1, 1, -1};
    uint16_t cells[] = {0, 9, 0, 1, 0, 3, 0, 6}, indices[] = {9, 0, 1, 2, 3};
    Buffer vertex = buffer(sizeof(corners), D3D11_BIND_VERTEX_BUFFER, corners);
    Buffer instance = buffer(sizeof(cells), D3D11_BIND_VERTEX_BUFFER, cells);
    Buffer index = buffer(sizeof(indices), D3D11_BIND_INDEX_BUFFER, indices);
    ID3D11Buffer *buffers[] = {vertex, instance};
    UINT strides[] = {8, 4}, offsets[] = {0, 0};
    context->IASetVertexBuffers(0, 2, buffers, strides, offsets);
    context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 2);
    context->IASetInputLayout(layout);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    context->VSSetShader(vs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 1);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->DrawIndexedInstanced(4, 3, 0, 1, 1); // vertices from 1, instances from 1
    auto out = read(target);
    CHECK(out[4 * 1] == 1 && out[4 * 1 + 2] == 0 && out[4 * 1 + 3] == 7);
    CHECK(out[4 * 3] == 3 && out[4 * 3 + 2] == 1 && out[4 * 6] == 6 && out[4 * 6 + 2] == 2);
    CHECK(out[4 * 0 + 3] == 0 && out[4 * 7 + 3] == 0);
    CHECK(out[4 * 1 + 1] <= 1); // the number does not count the start
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(4, 1, 1, 2);
    out = read(target);
    CHECK(out[4 * 3] == 3 && out[4 * 3 + 1] <= 1 && out[4 * 3 + 2] == 0 && out[4 * 1 + 3] == 0);

    Ptr<ID3D11VertexShader> same;
    context->VSGetShader(&same, nullptr, nullptr);
    CHECK(same.p == vs.p);
    ID3D11Buffer *got[2];
    UINT s[2], o[2];
    context->IAGetVertexBuffers(0, 2, got, s, o);
    CHECK(got[1] == instance.p && s[1] == 4);
    got[0]->Release(), got[1]->Release();
    context->ClearState();
}

/// A geometry shader that sends each instance to its own slice of a 3D texture.
static void layers() {
    D3D11_TEXTURE3D_DESC d = {2, 2, 3, 1, DXGI_FORMAT_R32_UINT, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET};
    Ptr<ID3D11Texture3D> target, staging;
    CHECK(device->CreateTexture3D(&d, nullptr, &target) == S_OK);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}, {"SV_InstanceID", 0, 8, 1, 1, 0x101}},
             {{"PLACE", 0, 0, 1, 0, 1}, {"SV_Position", 0, 1, 3, 1, 15}, {"UNUSED", 0, 0, 3, 2, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6}).op(96, {to(INPUTS, 1, "x")}, {8});
    v.op(101, {to(OUTPUT, 0, "x")}).op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 2)}).temps(1);
    v.op(IEQ, {rw(0, "xy"), from(INPUTS, 0, "xxxx"), imm(2, 1, 0, 0)});
    v.op(MOVC, {to(OUTPUT, 1, "xy"), r(0), flt(3, 3, 0, 0), flt(-1, -1, 0, 0)}).op(MOV, {to(OUTPUT, 1, "zw"), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 0, "x"), from(INPUTS, 1, "x")}).op(MOV, {to(OUTPUT, 2), flt(1)}).op(RET);
    auto geometry = [](bool from_first) {
        const uint32_t TRIANGLES = 3, STRIP = 5, EMIT_STREAM = 117;
        Shader g{GEOMETRY, {{"PLACE", 0, 0, 1, 0, 0x101}, {"SV_Position", 0, 1, 3, 1, 0xf0f}},
                 {{"SV_RenderTargetArrayIndex", 0, 4, 1, 0, 1}, {"SV_Position", 0, 1, 3, 1, 15}}};
        g.op(95, {operand(mask("x"), INPUTS, {3, 0})}).op(97, {operand(mask("xyzw"), INPUTS, {3, 1})}, {1});
        g.op(93 | TRIANGLES << 11).op(143, {operand(0, STREAM, {0})}).op(92 | STRIP << 11);
        g.op(103, {to(OUTPUT, 0, "x")}, {4}).op(103, {to(OUTPUT, 1)}, {1}).op(94, {}, {3});
        for (uint32_t i = 0; i < 3; i++) {
            g.op(MOV, {to(OUTPUT, 0, "x"), operand(swizzle("x"), INPUTS, {from_first ? 0 : i, 0})});
            g.op(MOV, {to(OUTPUT, 1), operand(swizzle("xyzw"), INPUTS, {i, 1})}).op(EMIT_STREAM, {operand(0, STREAM, {0})});
        }
        std::string code = g.op(RET).build();
        Ptr<ID3D11GeometryShader> gs;
        CHECK(device->CreateGeometryShader(code.data(), code.size(), nullptr, &gs) == S_OK);
        return gs;
    };
    Shader p{PIXEL, {{"SV_RenderTargetArrayIndex", 0, 4, 1, 0, 0x101}}, {{"SV_Target", 0, 64, 1, 0, 15}}};
    p.op(100 | 1 << 11, {to(INPUTS, 0, "x")}, {4}).op(101, {to(OUTPUT, 0)}).op(IADD, {to(OUTPUT, 0), from(INPUTS, 0, "x"), imm(10)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    auto gs = geometry(false), from_first = geometry(true);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->VSSetShader(vs, nullptr, 0), context->GSSetShader(gs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(2, 2);
    context->DrawInstanced(3, 2, 0, 0);
    context->GSSetShader(from_first, nullptr, 0);
    context->DrawInstanced(3, 3, 0, 0); // reads the layer from the first input vertex
    d.Usage = D3D11_USAGE_STAGING, d.BindFlags = 0, d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    CHECK(device->CreateTexture3D(&d, nullptr, &staging) == S_OK);
    context->CopyResource(staging, target);
    D3D11_MAPPED_SUBRESOURCE m;
    CHECK(context->Map(staging, 0, D3D11_MAP_READ, 0, &m) == S_OK);
    auto at = [&](UINT z) { return *(uint32_t *)((char *)m.pData + z * m.DepthPitch); };
    CHECK(at(0) == 10 && at(1) == 11 && at(2) == 12);
    context->Unmap(staging, 0);
    context->ClearState();
}

static void depth_and_stencil() {
    Texture target = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Texture depth = texture(4, 4, DXGI_FORMAT_R24G8_TYPELESS, D3D11_BIND_DEPTH_STENCIL | D3D11_BIND_SHADER_RESOURCE);
    Ptr<ID3D11RenderTargetView> rtv;
    Ptr<ID3D11DepthStencilView> dsv;
    Ptr<ID3D11ShaderResourceView> srv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    D3D11_DEPTH_STENCIL_VIEW_DESC dd = {DXGI_FORMAT_D24_UNORM_S8_UINT, D3D11_DSV_DIMENSION_TEXTURE2D};
    CHECK(device->CreateDepthStencilView(depth, &dd, &dsv) == S_OK);
    D3D11_SHADER_RESOURCE_VIEW_DESC sd = {DXGI_FORMAT_R24_UNORM_X8_TYPELESS, D3D11_SRV_DIMENSION_TEXTURE2D};
    sd.Texture2D.MipLevels = 1;
    CHECK(device->CreateShaderResourceView(depth, &sd, &srv) == S_OK);
    D3D11_DEPTH_STENCIL_DESC state = {TRUE, D3D11_DEPTH_WRITE_MASK_ALL, D3D11_COMPARISON_LESS, TRUE, 255, 255};
    state.FrontFace = {D3D11_STENCIL_OP_KEEP, D3D11_STENCIL_OP_KEEP, D3D11_STENCIL_OP_INCR, D3D11_COMPARISON_ALWAYS};
    state.BackFace = state.FrontFace;
    Ptr<ID3D11DepthStencilState> count, only_two;
    CHECK(device->CreateDepthStencilState(&state, &count) == S_OK);
    state.DepthEnable = FALSE;
    state.FrontFace = {D3D11_STENCIL_OP_KEEP, D3D11_STENCIL_OP_KEEP, D3D11_STENCIL_OP_KEEP, D3D11_COMPARISON_EQUAL};
    state.BackFace = state.FrontFace;
    CHECK(device->CreateDepthStencilState(&state, &only_two) == S_OK);

    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
    context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->OMSetRenderTargets(1, &rtv.p, dsv);
    set_viewport(4, 4);
    float black[4] = {0, 0, 0, 1};
    context->ClearRenderTargetView(rtv, black);
    context->ClearDepthStencilView(dsv, D3D11_CLEAR_DEPTH | D3D11_CLEAR_STENCIL, 0.8f, 1);
    context->OMSetDepthStencilState(count, 0);
    set_color(place, 0.5, 0, 0, 0), set_color(color, 1, 0, 0, 1);
    context->Draw(3, 0);
    CHECK(read(target)[5] == 0xff0000ff);
    set_color(place, 0.6f, 0, 0, 0), set_color(color, 0, 1, 0, 1); // behind the other one
    context->Draw(3, 0);
    CHECK(read(target)[5] == 0xff0000ff);

    // Now the stencil is 2 everywhere.
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    rd.DepthClipEnable = rd.ScissorEnable = TRUE;
    Ptr<ID3D11RasterizerState> scissor;
    CHECK(device->CreateRasterizerState(&rd, &scissor) == S_OK);
    D3D11_RECT half = {0, 0, 2, 100};
    context->RSSetState(scissor), context->RSSetScissorRects(1, &half);
    set_color(color, 0, 0, 1, 1);
    context->OMSetDepthStencilState(only_two, 1);
    context->Draw(3, 0);
    CHECK(read(target)[0] == 0xff0000ff);
    context->OMSetDepthStencilState(only_two, 2);
    context->Draw(3, 0);
    auto out = read(target);
    CHECK(out[0] == 0xffff0000 && out[13] == 0xffff0000 && out[2] == 0xff0000ff);
    context->RSSetState(nullptr);

    // The depth as a texture, once as a number and once compared.
    D3D11_SAMPLER_DESC cd = {D3D11_FILTER_COMPARISON_MIN_MAG_LINEAR_MIP_POINT, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_TEXTURE_ADDRESS_CLAMP};
    cd.ComparisonFunc = D3D11_COMPARISON_LESS_EQUAL;
    Ptr<ID3D11SamplerState> compare;
    CHECK(device->CreateSamplerState(&cd, &compare) == S_OK);
    Shader read_depth{COMPUTE}, compared{COMPUTE};
    read_depth.texture(0, 3).raw_uav(0).temps(1).threads(1, 1, 1);
    read_depth.op(LD, {rw(0), imm(1, 1, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    compared.dcl_sampler(0).texture(0, 3).raw_uav(0).temps(1).threads(1, 1, 1);
    compared.op(SAMPLE_C_LZ, {rw(0, "x"), flt(0.5, 0.5, 0, 0), from(TEXTURE, 0, "xxxx"), sampler(0), flt(0.4f)});
    compared.op(SAMPLE_C_LZ, {rw(0, "y"), flt(0.5, 0.5, 0, 0), from(TEXTURE, 0, "xxxx"), sampler(0), flt(0.6f)});
    compared.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    context->OMSetRenderTargets(0, nullptr, nullptr);
    context->CSSetShaderResources(0, 1, &srv.p), context->CSSetSamplers(0, 1, &compare.p);
    auto number = run(read_depth, 16);
    CHECK(number[0] == bits(0.5));
    auto lit = run(compared, 16);
    CHECK(lit[0] == bits(1) && lit[1] == 0);
    context->ClearState();
}

/// Reads depth and stencil from the combined formats through a staging texture.
static void depth_stencil_readback() {
    const DXGI_FORMAT formats[] = {DXGI_FORMAT_D24_UNORM_S8_UINT, DXGI_FORMAT_D32_FLOAT_S8X24_UINT};
    const bool is_24[] = {true, false};
    for (int i = 0; i < 2; i++) {
        D3D11_TEXTURE2D_DESC d = {4, 4, 1, 1, formats[i], {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_DEPTH_STENCIL};
        Texture depth, staging;
        CHECK(device->CreateTexture2D(&d, nullptr, &depth) == S_OK);
        Ptr<ID3D11DepthStencilView> dsv;
        D3D11_DEPTH_STENCIL_VIEW_DESC vd = {formats[i], D3D11_DSV_DIMENSION_TEXTURE2D};
        CHECK(device->CreateDepthStencilView(depth, &vd, &dsv) == S_OK);
        context->ClearDepthStencilView(dsv, D3D11_CLEAR_DEPTH | D3D11_CLEAR_STENCIL, 0.5f, 0xa5);
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        CHECK(device->CreateTexture2D(&d, nullptr, &staging) == S_OK);
        context->CopyResource(staging, depth);
        D3D11_MAPPED_SUBRESOURCE m;
        CHECK(context->Map(staging, 0, D3D11_MAP_READ, 0, &m) == S_OK);
        auto *row = (uint8_t *)m.pData;
        auto *second = row + m.RowPitch;
        if (is_24[i]) {
            CHECK(*(uint32_t *)row == 0xa5800000u);
            CHECK(*(uint32_t *)(row + 4) == 0xa5800000u);
            CHECK(*(uint32_t *)second == 0xa5800000u);
        } else {
            CHECK(*(uint32_t *)row == bits(0.5f));
            CHECK(row[4] == 0xa5 && row[5] == 0 && second[4] == 0xa5);
        }
        context->Unmap(staging, 0);
        context->ClearState();
    }
}

static void blending_and_samples() {
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Texture target = texture(4, 4, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    auto prepare = [&] {
        context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
        context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        set_viewport(4, 4);
    };
    prepare();
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    D3D11_BLEND_DESC bd = {};
    bd.RenderTarget[0] = {TRUE, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_OP_ADD, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_OP_ADD,
                          D3D11_COLOR_WRITE_ENABLE_RED | D3D11_COLOR_WRITE_ENABLE_BLUE};
    Ptr<ID3D11BlendState> blend;
    CHECK(device->CreateBlendState(&bd, &blend) == S_OK);
    float white[4] = {1, 1, 1, 1};
    context->ClearRenderTargetView(rtv, white);
    context->OMSetBlendState(blend, nullptr, ~0u);
    set_color(color, 0, 0, 1, 0.2f);
    context->Draw(3, 0);
    CHECK(read(target)[3] == 0xffccffff); // red is less, green is not written

    // Two outputs that are mixed.
    Shader two{PIXEL, {}, {{"SV_Target", 0, 64, 3, 0, 15}, {"SV_Target", 1, 64, 3, 1, 15}}};
    two.op(101, {to(OUTPUT, 0)}).op(101, {to(OUTPUT, 1)}).op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(MOV, {to(OUTPUT, 1), flt(1, 0.2f, 0, 1)}).op(RET);
    auto dual = pixel_shader(two);
    bd.RenderTarget[0] = {TRUE, D3D11_BLEND_ONE, D3D11_BLEND_SRC1_COLOR, D3D11_BLEND_OP_ADD, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_OP_ADD, 15};
    Ptr<ID3D11BlendState> dual_blend;
    CHECK(device->CreateBlendState(&bd, &dual_blend) == S_OK);
    context->ClearRenderTargetView(rtv, white);
    context->PSSetShader(dual, nullptr, 0);
    context->OMSetBlendState(dual_blend, nullptr, ~0u);
    context->Draw(3, 0);
    CHECK(read(target)[3] == 0xffff3300);
    context->ClearState();

    // Four samples for each pixel. The triangle starts in the middle of a pixel.
    UINT levels = 0;
    CHECK(device->CheckMultisampleQualityLevels(DXGI_FORMAT_R8G8B8A8_UNORM, 4, &levels) == S_OK && levels == 1);
    Texture multi = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET, nullptr, 0, 1, 1, 4);
    Texture flat = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, 0);
    Ptr<ID3D11RenderTargetView> multi_view;
    CHECK(device->CreateRenderTargetView(multi, nullptr, &multi_view) == S_OK);
    prepare();
    D3D11_VIEWPORT v = {1.5, 0, 4, 4, 0, 1};
    context->RSSetViewports(1, &v);
    float black[4] = {0, 0, 0, 1};
    context->OMSetRenderTargets(1, &multi_view.p, nullptr);
    context->ClearRenderTargetView(multi_view, black);
    set_color(color, 1, 1, 1, 1);
    context->Draw(3, 0);
    context->ResolveSubresource(flat, 0, multi, 0, DXGI_FORMAT_R8G8B8A8_UNORM);
    auto out = read(flat);
    CHECK(out[0] == 0xff000000 && out[3] == 0xffffffff);
    CHECK((out[1] & 255) > 100 && (out[1] & 255) < 150);
    // Only one of the samples is drawn, and then the other three, without changing the shader.
    context->ClearRenderTargetView(multi_view, black);
    context->OMSetBlendState(nullptr, nullptr, 4);
    context->Draw(3, 0);
    context->ResolveSubresource(flat, 0, multi, 0, DXGI_FORMAT_R8G8B8A8_UNORM);
    out = read(flat);
    CHECK((out[3] & 255) == 64);
    context->OMSetBlendState(nullptr, nullptr, ~4u);
    context->Draw(3, 0);
    context->ResolveSubresource(flat, 0, multi, 0, DXGI_FORMAT_R8G8B8A8_UNORM);
    out = read(flat);
    CHECK(out[3] == 0xffffffff);
    // None of the samples that the target has.
    context->ClearRenderTargetView(multi_view, black);
    context->OMSetBlendState(nullptr, nullptr, 0xf0);
    context->Draw(3, 0);
    context->ResolveSubresource(flat, 0, multi, 0, DXGI_FORMAT_R8G8B8A8_UNORM);
    CHECK(read(flat)[3] == 0xff000000);
    context->ClearState();
}

static void levels_and_slices() {
    // The second level is the average of the first one.
    uint32_t pixels[16];
    for (int i = 0; i < 16; i++) pixels[i] = i / 4 % 2 ? 0xffffffff : 0xff000000;
    Texture t = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, nullptr, 0, 0, 1, 1, D3D11_RESOURCE_MISC_GENERATE_MIPS);
    D3D11_TEXTURE2D_DESC d;
    t->GetDesc(&d);
    CHECK(d.MipLevels == 3);
    context->UpdateSubresource(t, 0, nullptr, pixels, 16, 0);
    Ptr<ID3D11ShaderResourceView> srv;
    CHECK(device->CreateShaderResourceView(t, nullptr, &srv) == S_OK);
    context->GenerateMips(srv);
    uint32_t small = read(t, 2)[0];
    CHECK((small & 255) >= 126 && (small & 255) <= 129 && small >> 24 == 255);

    // Every slice of a cube gets its own color.
    Texture cube = texture(2, 2, DXGI_FORMAT_R32_FLOAT, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET, nullptr, 0, 1, 6, 1, D3D11_RESOURCE_MISC_TEXTURECUBE);
    for (UINT i = 0; i < 6; i++) {
        D3D11_RENDER_TARGET_VIEW_DESC rd = {DXGI_FORMAT_R32_FLOAT, D3D11_RTV_DIMENSION_TEXTURE2DARRAY};
        rd.Texture2DArray = {0, i, 1};
        Ptr<ID3D11RenderTargetView> rtv;
        CHECK(device->CreateRenderTargetView(cube, &rd, &rtv) == S_OK);
        float color[4] = {(float)i};
        context->ClearRenderTargetView(rtv, color);
    }
    CHECK(read(cube, 4)[3] == bits(4));
    Ptr<ID3D11ShaderResourceView> cube_view;
    CHECK(device->CreateShaderResourceView(cube, nullptr, &cube_view) == S_OK);
    context->CSSetShaderResources(0, 1, &cube_view.p);
    Shader s{COMPUTE};
    s.dcl_sampler(0).texture(0, 6).raw_uav(0).temps(1).threads(1, 1, 1);
    s.op(SAMPLE_L, {rw(0), flt(0.1f, -1, 0.1f, 0), from(TEXTURE, 0), sampler(0), flt(0)}).op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    CHECK(run(s, 16)[0] == bits(3)); // -y
    context->ClearState();

    // A part of a texture, also of a compressed one.
    uint32_t dot[2] = {0x11223344, 0x55667788};
    D3D11_BOX box = {1, 2, 0, 3, 3, 1};
    context->UpdateSubresource(t, 0, &box, dot, 8, 0);
    auto out = read(t);
    CHECK(out[9] == dot[0] && out[10] == dot[1] && out[11] == pixels[11] && out[8] == pixels[8]);
    uint16_t red[4] = {0xf800, 0xf800, 0, 0}, green[4] = {0x07e0, 0x07e0, 0, 0}, blocks[16];
    for (int i = 0; i < 16; i++) blocks[i] = red[i % 4];
    Texture bc = texture(8, 8, DXGI_FORMAT_BC1_UNORM, D3D11_BIND_SHADER_RESOURCE, blocks, 16);
    D3D11_BOX block = {4, 4, 0, 8, 8, 1};
    context->UpdateSubresource(bc, 0, &block, green, 8, 0);
    Ptr<ID3D11ShaderResourceView> bc_view;
    CHECK(device->CreateShaderResourceView(bc, nullptr, &bc_view) == S_OK);
    context->CSSetShaderResources(0, 1, &bc_view.p);
    Shader l{COMPUTE};
    l.texture(0, 3).raw_uav(0).temps(1).threads(1, 1, 1);
    l.op(LD, {rw(0), imm(7, 7, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(0), r(0)});
    l.op(LD, {rw(0), imm(7, 0, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(16), r(0)}).op(RET);
    auto c = run(l, 32);
    CHECK(c[0] == 0 && c[1] == bits(1) && c[4] == bits(1) && c[5] == 0);
    context->ClearState();
}

static void order_of_commands() {
    // A buffer that changes between drawings, without waiting.
    Texture target = texture(4, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Buffer color = buffer(16, D3D11_BIND_CONSTANT_BUFFER, nullptr, 0, 0, D3D11_USAGE_DYNAMIC);
    context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
    context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);

    D3D11_QUERY_DESC qd = {D3D11_QUERY_OCCLUSION}, ed = {D3D11_QUERY_EVENT}, td = {D3D11_QUERY_TIMESTAMP}, jd = {D3D11_QUERY_TIMESTAMP_DISJOINT};
    Ptr<ID3D11Query> samples, event, time, disjoint;
    CHECK(device->CreateQuery(&qd, &samples) == S_OK && device->CreateQuery(&ed, &event) == S_OK);
    CHECK(device->CreateQuery(&td, &time) == S_OK && device->CreateQuery(&jd, &disjoint) == S_OK);
    context->Begin(disjoint), context->Begin(samples);
    for (int i = 0; i < 4; i++) {
        D3D11_VIEWPORT v = {(float)i, 0, 1, 1, 0, 1};
        context->RSSetViewports(1, &v);
        D3D11_MAPPED_SUBRESOURCE m;
        CHECK(context->Map(color, 0, D3D11_MAP_WRITE_DISCARD, 0, &m) == S_OK);
        float all[4] = {i / 3.0f, 0, 0, 1};
        memcpy(m.pData, all, 16);
        context->Unmap(color, 0);
        context->Draw(3, 0);
        if (i == 1) context->Flush();
    }
    context->End(samples), context->End(time), context->End(disjoint), context->End(event);
    auto wait = [](ID3D11Query *q, void *data, UINT size) {
        while (context->GetData(q, data, size, 0) == S_FALSE) Sleep(0);
    };
    UINT64 count = 0, stamp = 0;
    BOOL done = FALSE;
    D3D11_QUERY_DATA_TIMESTAMP_DISJOINT clock = {};
    wait(event, &done, sizeof(done)), wait(samples, &count, sizeof(count)), wait(time, &stamp, sizeof(stamp)), wait(disjoint, &clock, sizeof(clock));
    CHECK(done && count == 4 && stamp && clock.Frequency && !clock.Disjoint);
    auto out = read(target);
    CHECK(out[0] == 0xff000000 && out[1] == 0xff000055 && out[2] == 0xff0000aa && out[3] == 0xff0000ff);

    // The arguments of a call from a buffer.
    UINT arguments[5] = {0, 3, 1, 0, 0};
    Buffer indirect = buffer(20, 0, arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    float black[4] = {};
    context->ClearRenderTargetView(rtv, black);
    set_viewport(4, 1);
    context->DrawInstancedIndirect(indirect, 4);
    CHECK(read(target)[2] == 0xff0000ff);

    // Nothing but the constants changes between drawings: another buffer, and then new memory for the one before.
    float shades[2][4] = {{0.2f, 0, 0, 1}, {0.4f, 0, 0, 1}};
    Buffer two[2] = {buffer(16, D3D11_BIND_CONSTANT_BUFFER, shades[0]), buffer(16, D3D11_BIND_CONSTANT_BUFFER, shades[1])};
    D3D11_RASTERIZER_DESC cut = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    cut.DepthClipEnable = cut.ScissorEnable = TRUE;
    Ptr<ID3D11RasterizerState> scissors;
    CHECK(device->CreateRasterizerState(&cut, &scissors) == S_OK);
    context->RSSetState(scissors);
    for (int i = 0; i < 4; i++) {
        D3D11_RECT place = {i, 0, i + 1, 1};
        context->RSSetScissorRects(1, &place);
        if (i == 2) set_color(two[0], 0.6f, 0, 0, 1);
        context->PSSetConstantBuffers(0, 1, &two[i % 2].p);
        context->Draw(3, 0);
    }
    out = read(target);
    CHECK(out[0] == 0xff000033 && out[1] == 0xff000066 && out[2] == 0xff000099 && out[3] == 0xff000066);

    // Clears between copies stay between them.
    Texture copies = texture(4, 1, DXGI_FORMAT_R8G8B8A8_UNORM, 0);
    for (UINT i = 0; i < 4; i++) {
        float shade[4] = {(i + 1) / 5.0f, 0, 0, 1};
        context->ClearRenderTargetView(rtv, shade);
        context->CopySubresourceRegion(copies, 0, i, 0, 0, target, 0, &(const D3D11_BOX &)D3D11_BOX{0, 0, 0, 1, 1, 1});
    }
    out = read(copies);
    for (UINT i = 0; i < 4; i++) CHECK(out[i] == (0xff000000 | (i + 1) * 51));

    // Twice, since the second time uses what the first one has emptied.
    for (int i = 0; i < 2; i++) {
        float factor[4] = {0.5f, 0.5f, 0.5f, 0.5f};
        context->OMSetBlendState(nullptr, factor, 1);
        context->PSSetShader(ps, nullptr, 0), context->PSSetConstantBuffers(3, 1, &color.p);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_LINELIST);
        set_viewport(2, 1);
        context->ClearState();
        Ptr<ID3D11PixelShader> shader;
        Ptr<ID3D11BlendState> blend;
        Buffer constants;
        UINT mask = 0, viewports = 1;
        D3D11_VIEWPORT viewport;
        D3D11_PRIMITIVE_TOPOLOGY topology;
        context->PSGetShader(&shader, nullptr, nullptr), context->PSGetConstantBuffers(3, 1, &constants);
        context->OMGetBlendState(&blend, factor, &mask), context->IAGetPrimitiveTopology(&topology);
        context->RSGetViewports(&viewports, &viewport);
        CHECK(!shader.p && !blend.p && !constants.p && mask == ~0u && factor[0] == 1 && !topology && !viewports);
    }
}

/// Views with and without sRGB of textures that have no such format themselves, for drawing and for reading.
static void views_with_srgb() {
    const DXGI_FORMAT all[][3] = {
        {DXGI_FORMAT_B8G8R8A8_TYPELESS, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB},
        {DXGI_FORMAT_B8G8R8X8_TYPELESS, DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM_SRGB},
        {DXGI_FORMAT_R8G8B8A8_TYPELESS, DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM_SRGB},
    };
    Shader look{COMPUTE};
    look.texture(0, 3).raw_uav(0).temps(1).threads(1, 1, 1);
    look.op(LD, {rw(0), imm(40, 40, 0, 0), from(TEXTURE, 0)}).op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    for (auto &formats : all) {
        Texture target = texture(64, 64, formats[0], D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE);
        for (int drawn = 1; drawn < 3; drawn++) {
            D3D11_RENDER_TARGET_VIEW_DESC rd = {formats[drawn], D3D11_RTV_DIMENSION_TEXTURE2D};
            Ptr<ID3D11RenderTargetView> rtv;
            CHECK(device->CreateRenderTargetView(target, &rd, &rtv) == S_OK);
            float half[4] = {0.5f, 0, 0, 1};
            context->ClearRenderTargetView(rtv, half);
            for (int seen = 1; seen < 3; seen++) {
                D3D11_SHADER_RESOURCE_VIEW_DESC sd = {formats[seen], D3D11_SRV_DIMENSION_TEXTURE2D};
                sd.Texture2D.MipLevels = 1;
                Ptr<ID3D11ShaderResourceView> srv;
                CHECK(device->CreateShaderResourceView(target, &sd, &srv) == S_OK);
                context->CSSetShaderResources(0, 1, &srv.p);
                auto out = run(look, 16);
                float red, expected = drawn == seen ? 0.5f : drawn == 2 ? 0.735f : 0.214f;
                memcpy(&red, &out[0], 4);
                CHECK(red > expected - 0.01f && red < expected + 0.01f && out[1] == 0 && out[3] == bits(1));
            }
        }
    }
    context->ClearState();
}

/// Other targets that are set for a moment, and the same depth for reading. Both must not go on in the same pass
/// if that would lose something.
static void targets_and_back() {
    Texture first = texture(4, 1, DXGI_FORMAT_R32_FLOAT, D3D11_BIND_RENDER_TARGET);
    Texture second = texture(4, 1, DXGI_FORMAT_R32_FLOAT, D3D11_BIND_RENDER_TARGET);
    Texture depth = texture(4, 1, DXGI_FORMAT_R32_TYPELESS, D3D11_BIND_DEPTH_STENCIL | D3D11_BIND_SHADER_RESOURCE);
    Ptr<ID3D11RenderTargetView> a, b;
    CHECK(device->CreateRenderTargetView(first, nullptr, &a) == S_OK && device->CreateRenderTargetView(second, nullptr, &b) == S_OK);
    D3D11_DEPTH_STENCIL_VIEW_DESC dd = {DXGI_FORMAT_D32_FLOAT, D3D11_DSV_DIMENSION_TEXTURE2D};
    Ptr<ID3D11DepthStencilView> writes, reads;
    CHECK(device->CreateDepthStencilView(depth, &dd, &writes) == S_OK);
    dd.Flags = D3D11_DSV_READ_ONLY_DEPTH;
    CHECK(device->CreateDepthStencilView(depth, &dd, &reads) == S_OK);
    D3D11_SHADER_RESOURCE_VIEW_DESC sd = {DXGI_FORMAT_R32_FLOAT, D3D11_SRV_DIMENSION_TEXTURE2D};
    sd.Texture2D.MipLevels = 1;
    Ptr<ID3D11ShaderResourceView> srv;
    CHECK(device->CreateShaderResourceView(depth, &sd, &srv) == S_OK);
    D3D11_DEPTH_STENCIL_DESC state = {TRUE, D3D11_DEPTH_WRITE_MASK_ALL, D3D11_COMPARISON_ALWAYS};
    Ptr<ID3D11DepthStencilState> always, never_writes;
    CHECK(device->CreateDepthStencilState(&state, &always) == S_OK);
    state.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ZERO;
    CHECK(device->CreateDepthStencilState(&state, &never_writes) == S_OK);

    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    auto at = [](float x, float w) {
        D3D11_VIEWPORT v = {x, 0, w, 1, 0, 1};
        context->RSSetViewports(1, &v);
    };
    context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
    context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->OMSetDepthStencilState(always, 0);
    float zero[4] = {}, half[4] = {0.5f};
    context->ClearRenderTargetView(a, zero), context->ClearRenderTargetView(b, zero);
    context->ClearDepthStencilView(writes, D3D11_CLEAR_DEPTH, 1, 0);
    set_color(place, 0.25f, 0, 0, 0), set_color(color, 1, 0, 0, 1);
    context->OMSetRenderTargets(1, &a.p, writes);
    at(0, 1), context->Draw(3, 0);
    // Nothing is drawn to the second one.
    context->OMSetRenderTargets(1, &b.p, writes), context->OMSetRenderTargets(1, &a.p, writes);
    at(1, 1), context->Draw(3, 0);
    // The second one is cleared only, and the first one only in between.
    context->OMSetRenderTargets(1, &b.p, writes), context->ClearRenderTargetView(b, half);
    context->OMSetRenderTargets(1, &a.p, writes);
    at(2, 1), context->Draw(3, 0);
    auto out = read(first), other = read(second);
    CHECK(out[0] == bits(1) && out[1] == bits(1) && out[2] == bits(1) && out[3] == 0);
    CHECK(other[0] == bits(0.5) && other[3] == bits(0.5));
    at(3, 1), context->Draw(3, 0);
    context->OMSetRenderTargets(1, &b.p, writes), context->OMSetRenderTargets(1, &a.p, writes);
    context->ClearRenderTargetView(a, half);
    at(0, 1), context->Draw(3, 0);
    out = read(first);
    CHECK(out[0] == bits(1) && out[1] == bits(0.5) && out[3] == bits(0.5));

    // New depth is written, and read right after that with a view that allows both.
    Shader look{PIXEL, {{"SV_Position", 0, 1, 3, 0, 0x30f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    look.texture(0, 3).op(101, {to(OUTPUT, 0)}).temps(1);
    look.op(LD, {rw(0), imm(1, 0, 0, 0), from(TEXTURE, 0)}).op(MOV, {to(OUTPUT, 0), r(0)}).op(RET);
    auto looks = pixel_shader(look);
    set_color(place, 0.75f, 0, 0, 0);
    at(0, 4), context->Draw(3, 0);
    context->OMSetRenderTargets(1, &a.p, reads), context->OMSetDepthStencilState(never_writes, 0);
    context->PSSetShader(looks, nullptr, 0), context->PSSetShaderResources(0, 1, &srv.p);
    context->Draw(3, 0);
    CHECK(read(first)[2] == bits(0.75));
    context->ClearState();
}

// --- Objects and windows ---

static void objects() {
    ULONG before = (device->AddRef(), device->Release());
    {
        Buffer b = buffer(64, D3D11_BIND_CONSTANT_BUFFER);
        Ptr<ID3D11Resource> resource;
        Ptr<ID3D11Texture2D> wrong;
        CHECK(b->QueryInterface(__uuidof(ID3D11Resource), (void **)&resource) == S_OK);
        CHECK(b->QueryInterface(__uuidof(ID3D11Texture2D), (void **)&wrong) == E_NOINTERFACE);
        const char name[] = "a name";
        char got[16];
        UINT size = sizeof(got);
        CHECK(b->SetPrivateData(__uuidof(ID3D11Buffer), sizeof(name), name) == S_OK);
        CHECK(b->GetPrivateData(__uuidof(ID3D11Buffer), &size, got) == S_OK && size == sizeof(name) && !strcmp(got, name));
        // It lives on while it is bound.
        context->VSSetConstantBuffers(3, 1, &b.p);
        resource->Release(), resource.p = nullptr;
        CHECK(b->Release() == 0);
        b.p = nullptr;
        context->VSGetConstantBuffers(3, 1, &b);
        D3D11_BUFFER_DESC d;
        b->GetDesc(&d);
        CHECK(d.ByteWidth == 64);
        context->ClearState();
    }
    CHECK((device->AddRef(), device->Release()) == before);
    Ptr<ID3D11Device1> device1;
    Ptr<ID3D11DeviceContext1> context1;
    CHECK(device->QueryInterface(__uuidof(ID3D11Device1), (void **)&device1) == S_OK);
    device1->GetImmediateContext1(&context1);
    CHECK((void *)context1.p == (void *)context);
    UINT support;
    CHECK(device->CheckFormatSupport(DXGI_FORMAT_R8G8B8A8_UNORM, &support) == S_OK && support & D3D11_FORMAT_SUPPORT_RENDER_TARGET);
    CHECK(device->GetFeatureLevel() == D3D_FEATURE_LEVEL_11_0);
}

/// Nothing may be missing while new pipelines are made. The first frames use the depth buffer all the time.
/// Then each pixel gets a drawing of its own: first with a blend state that is new, but equal to the last one,
/// and then with a new shader, but without depth, like an interface.
static void nothing_is_missing(IDXGISwapChain1 *chain) {
    const int COUNT = 64;
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Texture target = texture(COUNT, 1, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Texture depth = texture(COUNT, 1, DXGI_FORMAT_D32_FLOAT, D3D11_BIND_DEPTH_STENCIL);
    Ptr<ID3D11RenderTargetView> rtv;
    Ptr<ID3D11DepthStencilView> dsv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    CHECK(device->CreateDepthStencilView(depth, nullptr, &dsv) == S_OK);
    D3D11_DEPTH_STENCIL_DESC off = {FALSE, D3D11_DEPTH_WRITE_MASK_ZERO, D3D11_COMPARISON_LESS};
    Ptr<ID3D11DepthStencilState> no_depth;
    CHECK(device->CreateDepthStencilState(&off, &no_depth) == S_OK);
    auto draw = [&](int i) {
        D3D11_BLEND_DESC bd = {};
        bd.RenderTarget[0] = {TRUE, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_OP_ADD, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_OP_ADD, 15};
        bd.RenderTarget[1 + i % 7].DestBlend = (D3D11_BLEND)i; // means nothing
        Ptr<ID3D11BlendState> blend;
        CHECK(device->CreateBlendState(&bd, &blend) == S_OK);
        context->OMSetBlendState(blend, nullptr, ~0u);
        D3D11_VIEWPORT v = {(float)i, 0, 1, 1, 0, 1};
        context->RSSetViewports(1, &v);
        context->Draw(3, 0);
    };
    auto missing = [&] {
        int n = 0;
        for (uint32_t pixel : read(target)) n += pixel != 0xff0000ff;
        return n;
    };
    const int WARM = 12;
    for (int frame = 0; frame < WARM + 2; frame++) {
        context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
        context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        context->OMSetRenderTargets(1, &rtv.p, dsv);
        context->OMSetDepthStencilState(frame == WARM + 1 ? no_depth.p : nullptr, 0);
        float black[4] = {0, 0, 0, 1};
        context->ClearRenderTargetView(rtv, black);
        context->ClearDepthStencilView(dsv, D3D11_CLEAR_DEPTH, 1, 0);
        set_color(color, 1, 0, 0, 1);
        for (int i = 0; i < (frame < WARM ? 1 : COUNT); i++) {
            if (frame <= WARM) {
                draw(i);
                continue;
            }
            Shader red{PIXEL, {}, {{"SV_Target", 0, 64, 3, 0, 15}}};
            red.op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), flt(1, i / 65536.f, 0, 1)}).op(RET);
            auto own = pixel_shader(red);
            context->PSSetShader(own, nullptr, 0);
            draw(i);
        }
        if (frame >= WARM) CHECK(missing() == 0);
        CHECK(chain->Present(0, 0) == S_OK);
    }
    context->ClearState();
}

/// The same drawing in each frame, which is resolved in the middle and at the end. One frame leaves
/// something out, and one more adds something.
static void resolve_in_frames(IDXGISwapChain1 *chain) {
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Texture multi = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET, nullptr, 0, 1, 1, 4);
    auto flat = [] { return texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET); };
    Texture out[4] = {flat(), flat(), flat(), flat()};
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(multi, nullptr, &rtv) == S_OK);
    auto resolve = [&](int i) { context->ResolveSubresource(out[i], 0, multi, 0, DXGI_FORMAT_R8G8B8A8_UNORM); };
    for (int frame = 0; frame < 8; frame++) {
        context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
        context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
        context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        set_viewport(4, 4);
        context->OMSetRenderTargets(1, &rtv.p, nullptr);
        float black[4] = {0, 0, 0, 1};
        context->ClearRenderTargetView(rtv, black);
        resolve(0);
        set_color(color, 1, 0, 0, 1);
        context->Draw(3, 0);
        if (frame != 4) resolve(1);
        set_color(color, 0, 1, 0, 1);
        context->Draw(3, 0);
        if (frame == 6) resolve(1);
        set_color(color, 0, 0, 1, 1);
        context->Draw(3, 0);
        resolve(2), resolve(3);
        CHECK(read(out[0])[3] == 0xff000000);
        CHECK(read(out[1])[3] == (frame == 6 ? 0xff00ff00 : 0xff0000ff));
        CHECK(read(out[2])[3] == 0xffff0000 && read(out[3])[3] == 0xffff0000);
        CHECK(chain->Present(0, 0) == S_OK);
    }
    context->ClearState();
}

static void swap_chain() {
    WNDCLASSA wc = {0, DefWindowProcA, 0, 0, GetModuleHandle(NULL), 0, 0, 0, 0, "swap"};
    RegisterClassA(&wc);
    HWND window = CreateWindowA("swap", "", WS_POPUP, 10, 10, 320, 200, NULL, NULL, wc.hInstance, NULL);
    Ptr<IDXGIDevice1> dxgi;
    Ptr<IDXGIAdapter> adapter;
    Ptr<IDXGIFactory2> factory;
    CHECK(device->QueryInterface(__uuidof(IDXGIDevice1), (void **)&dxgi) == S_OK);
    CHECK(dxgi->GetAdapter(&adapter) == S_OK && adapter->GetParent(__uuidof(IDXGIFactory2), (void **)&factory) == S_OK);
    DXGI_ADAPTER_DESC ad;
    CHECK(adapter->GetDesc(&ad) == S_OK && ad.Description[0] && ad.DedicatedVideoMemory > 1 << 28);
    Ptr<IDXGIOutput> output, second;
    CHECK(adapter->EnumOutputs(0, &output) == S_OK && adapter->EnumOutputs(1, &second) == DXGI_ERROR_NOT_FOUND);
    UINT modes = 0;
    CHECK(output->GetDisplayModeList(DXGI_FORMAT_R8G8B8A8_UNORM, 0, &modes, nullptr) == S_OK && modes);
    // A smaller size of the screen does not take the larger ones away.
    DEVMODEA small = {};
    small.dmSize = sizeof small;
    CHECK(EnumDisplaySettingsA(nullptr, 0, &small) && ChangeDisplaySettingsA(&small, CDS_FULLSCREEN) == DISP_CHANGE_SUCCESSFUL);
    Sleep(2100);
    DXGI_MODE_DESC sizes[100];
    UINT now = 100, widest = 0;
    CHECK(output->GetDisplayModeList(DXGI_FORMAT_R8G8B8A8_UNORM, 0, &now, sizes) == S_OK && now == modes);
    CHECK(ChangeDisplaySettingsA(nullptr, 0) == DISP_CHANGE_SUCCESSFUL);
    for (UINT i = 0; i < now; ++i) {
        widest = std::max(widest, sizes[i].Width);
    }
    CHECK(widest >= UINT(GetSystemMetrics(SM_CXSCREEN)));
    static DXGI_GAMMA_CONTROL_CAPABILITIES curves;
    static DXGI_GAMMA_CONTROL gamma;
    CHECK(output->GetGammaControlCapabilities(&curves) == S_OK && curves.NumGammaControlPoints == 1025 && curves.ControlPointPositions[1024] == 1);
    CHECK(output->GetGammaControl(&gamma) == S_OK && gamma.Scale.Green == 1 && gamma.GammaCurve[512].Blue == 0.5f);
    gamma.Offset.Red = 0.25f;
    CHECK(output->SetGammaControl(&gamma) == S_OK);
    gamma = {};
    CHECK(output->GetGammaControl(&gamma) == S_OK && gamma.Offset.Red == 0.25f && gamma.GammaCurve[1024].Red == 1);
    Ptr<IDXGIOutput6> newest;
    DXGI_OUTPUT_DESC old_desc;
    DXGI_OUTPUT_DESC1 desc1;
    UINT flags = 9;
    CHECK(output->QueryInterface(__uuidof(IDXGIOutput6), (void **)&newest) == S_OK && output->GetDesc(&old_desc) == S_OK && newest->GetDesc1(&desc1) == S_OK);
    CHECK(!wcscmp(old_desc.DeviceName, desc1.DeviceName) && desc1.Monitor == old_desc.Monitor);
    CHECK((desc1.BitsPerColor == 8 && desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709)
          || (desc1.BitsPerColor == 10 && desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020));
    CHECK(desc1.MaxLuminance > desc1.MinLuminance);
    CHECK(newest->CheckHardwareCompositionSupport(&flags) == S_OK && !flags && !newest->SupportsOverlays());

    DXGI_SWAP_CHAIN_DESC1 d = {};
    d.Format = DXGI_FORMAT_B8G8R8A8_UNORM, d.SampleDesc.Count = 1, d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    d.BufferCount = 2, d.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    Ptr<IDXGISwapChain1> chain;
    CHECK(factory->CreateSwapChainForHwnd(device, window, &d, nullptr, nullptr, &chain) == S_OK);
    CHECK(chain->GetDesc1(&d) == S_OK && d.Width == 320 && d.Height == 200);
    UINT presents = 0;
    DXGI_PRESENT_PARAMETERS parameters = {};
    CHECK(chain->Present(0, DXGI_PRESENT_TEST) == S_OK);
    CHECK(chain->GetLastPresentCount(&presents) == S_OK && presents == 0);
    for (UINT frame = 1; frame <= 97; ++frame) {
        CHECK(chain->Present1(0, 0, &parameters) == S_OK);
        CHECK(chain->GetLastPresentCount(&presents) == S_OK && presents == frame);
    }
    resolve_in_frames(chain);
    nothing_is_missing(chain);
    for (int i = 0; i < 2; i++) {
        Texture back;
        Ptr<ID3D11RenderTargetView> rtv;
        CHECK(chain->GetBuffer(0, __uuidof(ID3D11Texture2D), (void **)&back) == S_OK);
        CHECK(device->CreateRenderTargetView(back, nullptr, &rtv) == S_OK);
        float green[4] = {0, 1, 0, 1};
        context->ClearRenderTargetView(rtv, green);
        CHECK(read(back)[0] == 0xff00ff00);
        for (int frame = 0; frame < 5; frame++) CHECK(chain->Present(0, 0) == S_OK);
        if (i == 0) {
            SetWindowPos(window, NULL, 0, 0, 100, 50, SWP_NOMOVE | SWP_NOZORDER);
            rtv->Release(), rtv.p = nullptr, back->Release(), back.p = nullptr;
            CHECK(chain->ResizeBuffers(0, 0, 0, DXGI_FORMAT_UNKNOWN, 0) == S_OK);
            CHECK(chain->GetDesc1(&d) == S_OK && d.Width == 100 && d.Height == 50 && d.BufferCount == 2);
        }
    }
    RECT r;
    CHECK(chain->SetFullscreenState(TRUE, nullptr) == S_OK && GetClientRect(window, &r) && r.right == GetSystemMetrics(SM_CXSCREEN));
    CHECK(chain->SetFullscreenState(FALSE, nullptr) == S_OK && GetClientRect(window, &r) && r.right == 100);
    // The screen takes the size of the buffers, so that the cursor is in the same pixels as the picture.
    int usual = GetSystemMetrics(SM_CXSCREEN);
    POINT corner = {0, 0};
    DXGI_MODE_DESC other = {};
    other.Width = 1024, other.Height = 768;
    CHECK(chain->ResizeBuffers(0, 800, 600, DXGI_FORMAT_UNKNOWN, 0) == S_OK && chain->SetFullscreenState(TRUE, nullptr) == S_OK);
    CHECK(GetSystemMetrics(SM_CXSCREEN) == 800 && GetSystemMetrics(SM_CYSCREEN) == 600);
    CHECK(GetClientRect(window, &r) && r.right == 800 && r.bottom == 600 && ClientToScreen(window, &corner) && !corner.x && !corner.y);
    CHECK(output->GetDesc(&old_desc) == S_OK && old_desc.DesktopCoordinates.right == 800);
    CHECK(chain->ResizeTarget(&other) == S_OK && GetSystemMetrics(SM_CXSCREEN) == 1024 && GetClientRect(window, &r) && r.bottom == 768);
    CHECK(chain->SetFullscreenState(FALSE, nullptr) == S_OK && GetClientRect(window, &r) && r.right == 100);
    CHECK(GetSystemMetrics(SM_CXSCREEN) == usual);
    DestroyWindow(window);
}

static void unaligned_buffer_copy() {
    uint8_t src_data[16], dst_data[16];
    for (int i = 0; i < 16; i++) src_data[i] = 0x20 + i, dst_data[i] = 0xa0 + i;
    Buffer src = buffer(16, D3D11_BIND_VERTEX_BUFFER, src_data);
    Buffer dst = buffer(16, D3D11_BIND_VERTEX_BUFFER, dst_data);
    D3D11_BUFFER_DESC sd = {16, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, 0, 0};
    Buffer stage;
    CHECK(device->CreateBuffer(&sd, nullptr, &stage) == S_OK);
    D3D11_BOX box = {2, 0, 0, 7, 1, 1}; // 5 bytes starting at offset 2 -> offset 3
    context->CopySubresourceRegion(dst, 0, 3, 0, 0, src, 0, &box);
    context->CopyResource(stage, dst);
    D3D11_MAPPED_SUBRESOURCE map;
    CHECK(context->Map(stage, 0, D3D11_MAP_READ, 0, &map) == S_OK);
    auto *p = (uint8_t *)map.pData;
    CHECK(p[2] == 0xa2 && p[3] == 0x22 && p[4] == 0x23 && p[5] == 0x24 && p[6] == 0x25 && p[7] == 0x26 && p[8] == 0xa8);
    context->Unmap(stage, 0);
}

static void discard_does_not_pin_chunks() {
    Ptr<IDXGIDevice1> dxgi;
    Ptr<IDXGIAdapter> adapter;
    Ptr<IDXGIAdapter3> adapter3;
    CHECK(device->QueryInterface(__uuidof(IDXGIDevice1), (void **)&dxgi) == S_OK);
    CHECK(dxgi->GetAdapter(&adapter) == S_OK && adapter->QueryInterface(__uuidof(IDXGIAdapter3), (void **)&adapter3) == S_OK);
    auto used = [&]() {
        DXGI_QUERY_VIDEO_MEMORY_INFO info = {};
        CHECK(adapter3->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &info) == S_OK);
        return info.CurrentUsage;
    };
    D3D11_BUFFER_DESC small_desc = {256, D3D11_USAGE_DYNAMIC, D3D11_BIND_VERTEX_BUFFER, D3D11_CPU_ACCESS_WRITE, 0, 0};
    D3D11_BUFFER_DESC big_desc = {256 * 1024, D3D11_USAGE_DYNAMIC, D3D11_BIND_VERTEX_BUFFER, D3D11_CPU_ACCESS_WRITE, 0, 0};
    Buffer sink_small = buffer(256, D3D11_BIND_VERTEX_BUFFER), sink_big = buffer(256 * 1024, D3D11_BIND_VERTEX_BUFFER);
    Buffer kept[64], churn;
    CHECK(device->CreateBuffer(&big_desc, nullptr, &churn) == S_OK);
    for (int i = 0; i < 64; i++) CHECK(device->CreateBuffer(&small_desc, nullptr, &kept[i]) == S_OK);
    D3D11_QUERY_DESC qd = {D3D11_QUERY_EVENT, 0};
    Ptr<ID3D11Query> done;
    CHECK(device->CreateQuery(&qd, &done) == S_OK);
    auto finish = [&]() {
        context->End(done);
        BOOL ready = FALSE;
        while (context->GetData(done, &ready, sizeof(ready), 0) == S_FALSE) Sleep(0);
    };
    finish();
    UINT64 before = used();
    // Each kept buffer is discarded while in-flight, interspersed with 4 MiB of churn.
    // Sharing large chunks would pin 64 * 4 MiB = 256 MiB of GPU memory.
    for (int i = 0; i < 64; i++) {
        D3D11_MAPPED_SUBRESOURCE m;
        context->CopyResource(sink_small, kept[i]);
        CHECK(context->Map(kept[i], 0, D3D11_MAP_WRITE_DISCARD, 0, &m) == S_OK);
        ((uint32_t *)m.pData)[0] = i + 1;
        context->Unmap(kept[i], 0);
        for (int j = 0; j < 16; j++) {
            context->CopyResource(sink_big, churn);
            CHECK(context->Map(churn, 0, D3D11_MAP_WRITE_DISCARD, 0, &m) == S_OK);
            ((uint32_t *)m.pData)[0] = j;
            context->Unmap(churn, 0);
        }
        finish();
    }
    UINT64 after = used();
    CHECK(after < before + (128ULL << 20));
}

// --- Deferred contexts ---

static void deferred() {
    D3D11_FEATURE_DATA_THREADING threading = {};
    CHECK(device->CheckFeatureSupport(D3D11_FEATURE_THREADING, &threading, sizeof threading) == S_OK);
    CHECK(threading.DriverCommandLists && threading.DriverConcurrentCreates);

    Ptr<ID3D11DeviceContext> deferred_ctx;
    CHECK(device->CreateDeferredContext(0, &deferred_ctx) == S_OK);
    Ptr<ID3D11CommandList> none;
    CHECK(context->FinishCommandList(FALSE, &none) == E_FAIL);

    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), first = buffer(16, D3D11_BIND_CONSTANT_BUFFER),
           second = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Texture a = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Texture b = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Texture c = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> ra, rb, rc;
    CHECK(device->CreateRenderTargetView(a, nullptr, &ra) == S_OK);
    CHECK(device->CreateRenderTargetView(b, nullptr, &rb) == S_OK);
    CHECK(device->CreateRenderTargetView(c, nullptr, &rc) == S_OK);
    D3D11_BUFFER_DESC dynamic_desc = {16, D3D11_USAGE_DYNAMIC, D3D11_BIND_CONSTANT_BUFFER, D3D11_CPU_ACCESS_WRITE, 0, 0};
    Buffer dynamic_buffer;
    CHECK(device->CreateBuffer(&dynamic_desc, nullptr, &dynamic_buffer) == S_OK);
    D3D11_VIEWPORT v = {0, 0, 4, 4, 0, 1};
    float black[4] = {0, 0, 0, 1}, white[4] = {1, 1, 1, 1};
    float red[4] = {1, 0, 0, 1}, green[4] = {0, 1, 0, 1}, blue[4] = {0, 0, 1, 1};
    context->ClearRenderTargetView(ra, white);
    context->ClearRenderTargetView(rb, white);
    CHECK(read(a)[0] == 0xffffffff && read(b)[0] == 0xffffffff);

    // A deferred context keeps its own state, which the program can read back.
    deferred_ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    deferred_ctx->RSSetViewports(1, &v);
    deferred_ctx->VSSetShader(vs, nullptr, 0);
    deferred_ctx->PSSetShader(ps, nullptr, 0);
    deferred_ctx->VSSetConstantBuffers(0, 1, &place.p);
    deferred_ctx->PSSetConstantBuffers(0, 1, &first.p);
    deferred_ctx->OMSetRenderTargets(1, &ra.p, nullptr);
    deferred_ctx->ClearRenderTargetView(ra, black);
    deferred_ctx->UpdateSubresource(first, 0, nullptr, red, 0, 0);
    deferred_ctx->Draw(3, 0);
    deferred_ctx->PSSetConstantBuffers(0, 1, &second.p);
    deferred_ctx->UpdateSubresource(second, 0, nullptr, green, 0, 0);
    deferred_ctx->Draw(3, 0);
    deferred_ctx->OMSetRenderTargets(1, &rb.p, nullptr);
    deferred_ctx->ClearRenderTargetView(rb, white);
    // A dynamic buffer, filled through Map while the context only records.
    D3D11_MAPPED_SUBRESOURCE mapped = {};
    CHECK(deferred_ctx->Map(dynamic_buffer, 0, D3D11_MAP_READ, 0, &mapped) == E_INVALIDARG);
    CHECK(deferred_ctx->Map(dynamic_buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, &mapped) == S_OK);
    memcpy(mapped.pData, blue, sizeof blue);
    deferred_ctx->Unmap(dynamic_buffer, 0);
    deferred_ctx->PSSetConstantBuffers(0, 1, &dynamic_buffer.p);
    deferred_ctx->Draw(3, 0);
    // Nothing has been drawn yet.
    CHECK(read(a)[0] == 0xffffffff && read(b)[0] == 0xffffffff);

    Ptr<ID3D11CommandList> list;
    CHECK(deferred_ctx->FinishCommandList(FALSE, &list) == S_OK);
    CHECK(list && list->GetContextFlags() == 0);
    Ptr<ID3D11RenderTargetView> bound;
    deferred_ctx->OMGetRenderTargets(1, &bound.p, nullptr);
    CHECK(bound == nullptr);
    context->ExecuteCommandList(list, FALSE);
    D3D11_PRIMITIVE_TOPOLOGY topology;
    context->IAGetPrimitiveTopology(&topology);
    CHECK(topology == D3D11_PRIMITIVE_TOPOLOGY_UNDEFINED);
    CHECK(read(a)[0] == 0xff00ff00); // green, the last draw into a
    CHECK(read(b)[0] == 0xffff0000); // blue, from the buffer that was mapped

    // Each list supplies its own pipeline. TRUE preserves both contexts.
    deferred_ctx->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    deferred_ctx->RSSetViewports(1, &v);
    deferred_ctx->VSSetShader(vs, nullptr, 0);
    deferred_ctx->PSSetShader(ps, nullptr, 0);
    deferred_ctx->VSSetConstantBuffers(0, 1, &place.p);
    deferred_ctx->OMSetRenderTargets(1, &ra.p, nullptr);
    deferred_ctx->PSSetConstantBuffers(0, 1, &first.p);
    deferred_ctx->Draw(3, 0);
    Ptr<ID3D11CommandList> again;
    CHECK(deferred_ctx->FinishCommandList(TRUE, &again) == S_OK);
    CHECK(again->GetContextFlags() == 0);
    Ptr<ID3D11RenderTargetView> empty;
    deferred_ctx->OMGetRenderTargets(1, &empty.p, nullptr);
    CHECK(empty == ra);
    context->OMSetRenderTargets(1, &rc.p, nullptr);
    context->PSSetShader(ps, nullptr, 0);
    context->PSSetConstantBuffers(0, 1, &second.p);
    context->ExecuteCommandList(again, TRUE);
    CHECK(read(a)[0] == 0xff0000ff); // red
    Ptr<ID3D11RenderTargetView> kept_target;
    context->OMGetRenderTargets(1, &kept_target.p, nullptr);
    CHECK(kept_target == rc);
    Ptr<ID3D11Buffer> kept_buffer;
    context->PSGetConstantBuffers(0, 1, &kept_buffer.p);
    CHECK(kept_buffer == second);

    // A deferred context can execute a command list while it records.
    deferred_ctx->ExecuteCommandList(again, FALSE);
    Ptr<ID3D11CommandList> nested;
    CHECK(deferred_ctx->FinishCommandList(TRUE, &nested) == S_OK);
    context->ClearRenderTargetView(ra, white);
    CHECK(read(a)[0] == 0xffffffff);
    context->ExecuteCommandList(nested, FALSE);
    CHECK(read(a)[0] == 0xff0000ff);

    // Dispatches, clears of unordered access views and their buffers.
    Buffer out = buffer(64, D3D11_BIND_UNORDERED_ACCESS, nullptr, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS);
    auto view = raw_view(out, 64);
    Buffer cleared = buffer(64, D3D11_BIND_UNORDERED_ACCESS, nullptr, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS);
    auto cleared_view = raw_view(cleared, 64);
    Shader s{COMPUTE};
    s.raw_uav(0).temps(1).threads(1, 1, 1);
    s.op(STORE_RAW, {to(UAV, 0), imm(0), imm(1, 2, 3, 4)}).op(RET);
    auto cs = compute_shader(s);
    UINT fill[4] = {9, 9, 9, 9};
    deferred_ctx->ClearUnorderedAccessViewUint(cleared_view, fill);
    deferred_ctx->CSSetShader(cs, nullptr, 0);
    deferred_ctx->CSSetUnorderedAccessViews(0, 1, &view.p, nullptr);
    deferred_ctx->Dispatch(1, 1, 1);
    Ptr<ID3D11CommandList> compute;
    CHECK(deferred_ctx->FinishCommandList(FALSE, &compute) == S_OK);
    CHECK(read(out)[0] == 0 && read(cleared)[0] == 0);
    context->ExecuteCommandList(compute, FALSE);
    CHECK(read(out)[0] == 1 && read(out)[1] == 2 && read(out)[2] == 3 && read(out)[3] == 4);
    CHECK(read(cleared)[0] == 9);
    context->ClearState();
}

static void predicates() {
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer place = buffer(16, D3D11_BIND_CONSTANT_BUFFER), color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    Texture target = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    D3D11_QUERY_DESC qd = {D3D11_QUERY_OCCLUSION_PREDICATE, 0};
    Ptr<ID3D11Predicate> query;
    CHECK(device->CreatePredicate(&qd, &query) == S_OK);
    context->VSSetShader(vs, nullptr, 0), context->PSSetShader(ps, nullptr, 0);
    context->VSSetConstantBuffers(0, 1, &place.p), context->PSSetConstantBuffers(0, 1, &color.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(4, 4);
    set_color(place, 0, 0, 0, 0);
    float white[4] = {1, 1, 1, 1};
    context->ClearRenderTargetView(rtv, white);

    // A query that no pixel passes, because a scissor rectangle keeps them out.
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    rd.DepthClipEnable = rd.ScissorEnable = TRUE;
    Ptr<ID3D11RasterizerState> scissor;
    CHECK(device->CreateRasterizerState(&rd, &scissor) == S_OK);
    D3D11_RECT empty = {0, 0, 0, 0}, full = {0, 0, 4, 4};
    context->RSSetState(scissor);
    context->RSSetScissorRects(1, &empty);
    context->Begin(query);
    context->Draw(3, 0);
    context->End(query);
    context->RSSetScissorRects(1, &full);
    set_color(color, 1, 0, 0, 1);
    // The data of the query is FALSE. A value of FALSE skips the draw when they are equal.
    // Copies are predicated too, so predication goes off before reading the target back.
    context->SetPredication(query, FALSE);
    context->Draw(3, 0);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xffffffff);
    // With TRUE they differ, so the draw happens.
    context->SetPredication(query, TRUE);
    context->Draw(3, 0);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xff0000ff);

    // A query that counts the samples of a draw that covers the whole target.
    context->ClearRenderTargetView(rtv, white);
    context->Begin(query);
    context->Draw(3, 0);
    context->End(query);
    set_color(color, 0, 1, 0, 1);
    context->SetPredication(query, FALSE);
    context->Draw(3, 0);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xff00ff00);
    set_color(color, 0, 0, 1, 1);
    context->SetPredication(query, TRUE);
    context->Draw(3, 0);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xff00ff00);
    // Clears are predicated as well.
    context->SetPredication(query, TRUE);
    context->ClearRenderTargetView(rtv, white);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xff00ff00);
    context->SetPredication(query, FALSE);
    context->ClearRenderTargetView(rtv, white);
    context->SetPredication(nullptr, FALSE);
    CHECK(read(target)[0] == 0xffffffff);

    Ptr<ID3D11Predicate> got;
    BOOL value = FALSE;
    context->SetPredication(query, TRUE);
    context->GetPredication(&got.p, &value);
    CHECK(got == query && value == TRUE);
    context->SetPredication(nullptr, FALSE);
    context->RSSetState(nullptr);
    context->ClearState();
}

/// The swap chain reports which HDR color spaces it can show.
static void hdr_swap_chain() {
    WNDCLASSA wc = {0, DefWindowProcA, 0, 0, GetModuleHandle(NULL), 0, 0, 0, 0, "hdrswap"};
    RegisterClassA(&wc);
    HWND window = CreateWindowA("hdrswap", "", WS_POPUP, 10, 10, 320, 200, NULL, NULL, wc.hInstance, NULL);
    Ptr<IDXGIDevice1> dxgi;
    Ptr<IDXGIAdapter> adapter;
    Ptr<IDXGIFactory2> factory;
    CHECK(device->QueryInterface(__uuidof(IDXGIDevice1), (void **)&dxgi) == S_OK);
    CHECK(dxgi->GetAdapter(&adapter) == S_OK && adapter->GetParent(__uuidof(IDXGIFactory2), (void **)&factory) == S_OK);
    auto swap = [&](DXGI_FORMAT format) {
        DXGI_SWAP_CHAIN_DESC1 d = {};
        d.Format = format, d.SampleDesc.Count = 1, d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        d.BufferCount = 2, d.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
        Ptr<IDXGISwapChain1> one;
        CHECK(factory->CreateSwapChainForHwnd(device, window, &d, nullptr, nullptr, &one) == S_OK);
        Ptr<IDXGISwapChain3> three;
        CHECK(one->QueryInterface(__uuidof(IDXGISwapChain3), (void **)&three) == S_OK);
        return three;
    };
    const UINT PRESENT = DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT;
    const DXGI_COLOR_SPACE_TYPE HDR10 = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
    const DXGI_COLOR_SPACE_TYPE SCRGB = DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709;
    const DXGI_COLOR_SPACE_TYPE SRGB = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
    UINT support = 0;
    auto sdr = swap(DXGI_FORMAT_B8G8R8A8_UNORM);
    CHECK(sdr->CheckColorSpaceSupport(HDR10, &support) == S_OK && !support);
    CHECK(sdr->SetColorSpace1(HDR10) == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE);
    auto hdr = swap(DXGI_FORMAT_R10G10B10A2_UNORM);
    CHECK(hdr->CheckColorSpaceSupport(HDR10, &support) == S_OK && (support & PRESENT));
    CHECK(hdr->CheckColorSpaceSupport(SCRGB, &support) == S_OK && !support);
    CHECK(hdr->SetColorSpace1(HDR10) == S_OK && hdr->Present(0, 0) == S_OK);
    CHECK(hdr->SetColorSpace1(SRGB) == S_OK);
    auto wide = swap(DXGI_FORMAT_R16G16B16A16_FLOAT);
    CHECK(wide->CheckColorSpaceSupport(HDR10, &support) == S_OK && (support & PRESENT));
    CHECK(wide->CheckColorSpaceSupport(SCRGB, &support) == S_OK && (support & PRESENT));
    CHECK(wide->SetColorSpace1(SCRGB) == S_OK && wide->Present(0, 0) == S_OK);
    CHECK(wide->SetColorSpace1(SRGB) == S_OK);
    DestroyWindow(window);
}

/// Shaders of model 5 from tests/exe. The hull and domain shaders are compiled by FXC from:
///
///     cbuffer C : register(b0) { float edge; float scale; float pad0; float pad1; };
///     struct VSOut { float4 pos : SV_Position; float3 place : PLACE; };
///     struct Patch { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; };
///     Patch constants(InputPatch<VSOut, 3> p, uint id : SV_PrimitiveID) {
///         Patch o; o.edges[0] = o.edges[1] = o.edges[2] = edge; o.inside = edge; return o;
///     }
///     [domain("tri")] [partitioning("integer")] [outputtopology("triangle_cw")] [outputcontrolpoints(3)]
///     [patchconstantfunc("constants")]
///     VSOut hull(InputPatch<VSOut, 3> p, uint id : SV_OutputControlPointID, uint pid : SV_PrimitiveID) {
///         VSOut o = p[id]; o.place.y *= scale; o.place.z = 0.25 + pid * 0.25; return o;
///     }
///     [domain("tri")]
///     VSOut domain(Patch p, float3 at : SV_DomainLocation, const OutputPatch<VSOut, 3> patch) {
///         VSOut o;
///         o.pos = patch[0].pos * at.x + patch[1].pos * at.y + patch[2].pos * at.z;
///         o.place = patch[0].place * at.x + patch[1].place * at.y + patch[2].place * at.z;
///         return o;
///     }
static const char *folder;
static std::string file(const std::string &name) {
    std::string path = std::string(folder) + "/" + name, all;
    FILE *f = fopen(path.c_str(), "rb");
    CHECK(f);
    if (!f) return all;
    char part[4096];
    for (size_t n; (n = fread(part, 1, sizeof part, f)) > 0;) all.append(part, n);
    fclose(f);
    return all;
}

/// Triangle patches: the hull shader doubles PLACE.y and puts the patch number into PLACE.z, the
/// domain shader interpolates the control points over the patch, and the pixel shader writes PLACE
/// as the color.
static void tessellation() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 7}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xyz")}).temps(2);
    // Two clockwise triangles: (-1,-1), (-1,0), (0,-1) and (0,0), (0,1), (1,0). They cover the
    // lower left and upper right parts of the target and show their front.
    v.op(MOV, {rw(1, "x"), from(INPUTS, 0, "x")});
    v.op(IGE, {rw(0, "x"), r(1, "x"), imm(3)});
    v.op(AND, {rw(0, "x"), r(0, "x"), imm(1)});
    v.op(IMAD, {rw(0, "y"), r(0, "x"), imm(-3), r(1, "x")});
    v.op(IEQ, {rw(0, "z"), r(0, "y"), imm(2)});
    v.op(IEQ, {rw(0, "w"), r(0, "y"), imm(1)});
    v.op(AND, {rw(0, "z"), r(0, "z"), imm(1)});
    v.op(AND, {rw(0, "w"), r(0, "w"), imm(1)});
    v.op(ITOF, {rw(0), r(0)});
    v.op(ADD, {rw(1, "x"), r(0, "x"), r(0, "z")});
    v.op(ADD, {rw(1, "y"), r(0, "x"), r(0, "w")});
    v.op(ADD, {to(OUTPUT, 0, "xy"), r(1, "xy"), flt(-1, -1, 0, 0)});
    v.op(MOV, {to(OUTPUT, 0, "zw"), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), flt(0.25f, 0.25f, 0.25f, 0)}).op(RET);
    Shader p{PIXEL, {{"PLACE", 0, 0, 3, 0, 15}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string hs_code = file("tess_hs.dxbc"), ds_code = file("tess_ds.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    Statistics statistics;
    context->Draw(6, 0);
    auto s = statistics.end();
    CHECK(s.IAVertices == 6 && s.IAPrimitives == 2 && s.VSInvocations == 6 && s.HSInvocations == 2 && s.GSInvocations == 0);
    // All factors are 2: each side has a point in its middle, and there is one inside.
    CHECK(s.DSInvocations == 14 && s.CInvocations == 12 && s.PSInvocations > 0 && s.PSInvocations < 32);
    auto out = read(target);
    // The first patch is (0.25, 0.5, 0.25) and the second one is (0.25, 0.5, 0.5).
    auto color = [](uint32_t pixel, int green, int blue) {
        return abs((int)(pixel & 0xff) - 64) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && abs((int)(pixel >> 16 & 0xff) - blue) <= 2 && (pixel >> 24) == 255;
    };
    CHECK(color(out[6 * 8 + 1], 128, 64));
    CHECK(color(out[2 * 8 + 5], 128, 128));
    CHECK(out[1 * 8 + 1] == 0);
    // The second instance numbers its patches from zero again.
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(6, 2, 0, 0);
    auto again = read(target);
    CHECK(again[6 * 8 + 1] == out[6 * 8 + 1] && again[2 * 8 + 5] == out[2 * 8 + 5]);
    CHECK(again[1 * 8 + 1] == 0);
    // The hull shader reads its edge factor from the constant buffer. Zero divides the patch
    // into nothing, and one leaves PLACE.y alone.
    set_color(params, 0, 2, 0, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(6, 0);
    auto none = read(target);
    CHECK(none[6 * 8 + 1] == 0 && none[2 * 8 + 5] == 0);
    set_color(params, 2, 1, 0, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(6, 0);
    auto flat = read(target);
    CHECK(color(flat[6 * 8 + 1], 64, 64) && color(flat[2 * 8 + 5], 64, 128));

    // A hull shader whose patch constant function reads its own outputs. Compiled from:
    //
    //     Patch constants(InputPatch<VSOut, 3> p, OutputPatch<VSOut, 3> q, uint id : SV_PrimitiveID) {
    //         Patch o;
    //         for (uint i = 0; i < 3; i++) o.edges[i] = 1.0 + 4.0 * (p[i].place.x + q[i].place.y);
    //         o.inside = min(min(o.edges[0], o.edges[1]), o.edges[2]);
    //         o.center = q[1].place * (o.edges[0] * 0.25);
    //         return o;
    //     }
    //
    // The edges need a fork phase, and the inside factor and center need join phases. The domain
    // shader writes the center as the color.
    std::string join_hs_code = file("tess_join_hs.dxbc"), join_ds_code = file("tess_join_ds.dxbc");
    Ptr<ID3D11HullShader> join_hs;
    Ptr<ID3D11DomainShader> join_ds;
    CHECK(device->CreateHullShader(join_hs_code.data(), join_hs_code.size(), nullptr, &join_hs) == S_OK);
    CHECK(device->CreateDomainShader(join_ds_code.data(), join_ds_code.size(), nullptr, &join_ds) == S_OK);
    context->HSSetShader(join_hs, nullptr, 0);
    context->DSSetShader(join_ds, nullptr, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(6, 2, 0, 0);
    auto joined = read(target);
    CHECK(color(joined[6 * 8 + 1], 128, 64) && color(joined[2 * 8 + 5], 128, 64));
    CHECK(joined[1 * 8 + 1] == 0);
    uint32_t indirect_arguments[4] = {6, 2, 0, 0};
    Buffer indirect = buffer(16, 0, indirect_arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstancedIndirect(indirect, 0);
    auto indirect_out = read(target);
    CHECK(color(indirect_out[6 * 8 + 1], 128, 64) && color(indirect_out[2 * 8 + 5], 128, 64));
    CHECK(indirect_out[1 * 8 + 1] == 0);
    context->ClearState();
}

/// Isoline patches from tests/exe/iso_*hs.dxbc and iso_ds.dxbc. The hull reads the line density
/// and detail from its constant buffer, the domain shader maps the line coordinates across the
/// target and reads a patch constant, and the pixel shader writes the coordinates as the color.
/// Point, line and fractional odd partitioning are separate hull shaders of the same code.
static void isoline_tessellation() {
    std::string ds_code = file("iso_ds.dxbc");
    Ptr<ID3D11DomainShader> ds;
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    std::string point_code = file("iso_point_hs.dxbc");
    std::string line_code = file("iso_line_hs.dxbc");
    std::string frac_code = file("iso_frac_hs.dxbc");
    Ptr<ID3D11HullShader> point_hs, line_hs, frac_hs;
    CHECK(device->CreateHullShader(point_code.data(), point_code.size(), nullptr, &point_hs) == S_OK);
    CHECK(device->CreateHullShader(line_code.data(), line_code.size(), nullptr, &line_hs) == S_OK);
    CHECK(device->CreateHullShader(frac_code.data(), frac_code.size(), nullptr, &frac_hs) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    context->VSSetShader(vs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST);
    Texture narrow = texture(9, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Texture wide = texture(64, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> narrow_rtv, wide_rtv;
    CHECK(device->CreateRenderTargetView(narrow, nullptr, &narrow_rtv) == S_OK);
    CHECK(device->CreateRenderTargetView(wide, nullptr, &wide_rtv) == S_OK);
    auto draw = [&](ID3D11HullShader *hull, ID3D11Texture2D *target, ID3D11RenderTargetView *rtv,
                    float width, float height, float density, float detail) {
        context->HSSetShader(hull, nullptr, 0);
        context->OMSetRenderTargets(1, &rtv, nullptr);
        set_viewport(width, height);
        set_color(params, density, detail, 0, 0.25f);
        float zero[4] = {};
        context->ClearRenderTargetView(rtv, zero);
        context->Draw(2, 0);
        return read(target);
    };
    auto same = [](uint32_t pixel, int red, int green, int blue) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && abs((int)(pixel >> 16 & 0xff) - blue) <= 2 && (pixel >> 24) == 255;
    };
    auto soft = [](uint32_t pixel, int red, int green, int blue) {
        return abs((int)(pixel & 0xff) - red) <= 4 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && abs((int)(pixel >> 16 & 0xff) - blue) <= 2 && (pixel >> 24) == 255;
    };
    // A density of two draws lines at V=0 and V=0.5. A detail of two splits each line into two
    // segments. Points land at U=0, 0.5 and 1, and both lines land on pixel centers.
    auto points = draw(point_hs, narrow, narrow_rtv.p, 9, 8, 2, 2);
    int lit = 0;
    for (uint32_t pixel : points) {
        lit += pixel != 0;
    }
    CHECK(lit == 6);
    CHECK(same(points[0 * 9 + 0], 0, 0, 64) && same(points[0 * 9 + 4], 128, 0, 64)
          && same(points[0 * 9 + 8], 255, 0, 64));
    CHECK(same(points[4 * 9 + 0], 0, 128, 64) && same(points[4 * 9 + 4], 128, 128, 64)
          && same(points[4 * 9 + 8], 255, 128, 64));

    auto lines = draw(line_hs, narrow, narrow_rtv.p, 9, 8, 2, 2);
    lit = 0;
    for (int y = 0; y < 8; y++) {
        int row = 0;
        for (int x = 0; x < 9; x++) {
            uint32_t pixel = lines[y * 9 + x];
            bool inside = y == 0 || y == 4;
            if (inside) {
                if (pixel != 0) {
                    int red = (int)(x * 255.0 / 8.0 + 0.5);
                    CHECK(soft(pixel, red, y == 0 ? 0 : 128, 64));
                    row++;
                }
            } else {
                CHECK(pixel == 0);
            }
        }
        lit += row;
        if (y == 0 || y == 4) {
            CHECK(row >= 8);
        }
    }
    CHECK(lit >= 16);

    // The fractional odd factor 3.5 makes five segments. Their U values are 0, 0.05, 0.35, 0.65,
    // 0.95 and 1. Points show those positions as their red color.
    auto fractional = draw(frac_hs, wide, wide_rtv.p, 64, 8, 1, 3.5f);
    lit = 0;
    int expected[6] = {0, 13, 89, 166, 242, 255};
    bool seen[6] = {};
    for (uint32_t pixel : fractional) {
        if (pixel == 0) {
            continue;
        }
        lit++;
        CHECK(abs((int)(pixel >> 8 & 0xff)) <= 2 && abs((int)(pixel >> 16 & 0xff) - 64) <= 2
              && (pixel >> 24) == 255);
        bool known = false;
        for (int i = 0; i < 6; i++) {
            if (abs((int)(pixel & 0xff) - expected[i]) <= 2) {
                seen[i] = known = true;
            }
        }
        CHECK(known);
    }
    CHECK(lit == 6);
    for (bool value : seen) {
        CHECK(value);
    }
    // A density of zero culls the patch.
    auto none = draw(point_hs, narrow, narrow_rtv.p, 9, 8, 0, 2);
    for (uint32_t pixel : none) {
        CHECK(pixel == 0);
    }
    context->ClearState();
}

/// A geometry shader after isoline tessellation. The hull makes two line segments at V=0, and the
/// geometry shader gives each a thickness by turning it into a triangle strip. A thin line would
/// light about one row, while the strips light several.
static void geometry_after_isoline() {
    Texture target = texture(64, 32, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 1, 2, 0, 0.25f);
    std::string hs_code = file("iso_line_hs.dxbc"), ds_code = file("iso_ds.dxbc"), gs_code = file("gs_iso_line.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(64, 32);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    context->RSSetState(raster);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(2, 0);
    auto out = read(target);
    int lit = 0, above = 0, below = 0;
    for (int y = 0; y < 32; y++) {
        for (int x = 0; x < 64; x++) {
            uint32_t pixel = out[y * 64 + x];
            if (pixel == 0) {
                continue;
            }
            lit++;
            above += y <= 1;
            below += y >= 3;
            CHECK(abs((int)(pixel >> 8 & 0xff)) <= 2 && abs((int)(pixel >> 16 & 0xff) - 64) <= 2
                  && (pixel >> 24) == 255);
        }
    }
    CHECK(lit > 100 && above > 40 && below > 40);
    context->ClearState();
}

/// A geometry shader after isoline tessellation with point output. Each of the six points becomes
/// a quad with the point's color, which shows that every point reached the geometry shader once.
static void geometry_after_isoline_points() {
    Texture target = texture(64, 32, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0.25f);
    std::string hs_code = file("iso_point_hs.dxbc"), ds_code = file("iso_ds.dxbc"), gs_code = file("gs_iso_point.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(64, 32);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    context->RSSetState(raster);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(2, 0);
    auto out = read(target);
    const int expected[6][2] = {{0, 0}, {128, 0}, {255, 0}, {0, 128}, {128, 128}, {255, 128}};
    bool seen[6] = {};
    int lit = 0;
    for (uint32_t pixel : out) {
        if (pixel == 0) {
            continue;
        }
        lit++;
        CHECK(abs((int)(pixel >> 16 & 0xff) - 64) <= 2 && (pixel >> 24) == 255);
        bool known = false;
        for (int i = 0; i < 6; i++) {
            if (abs((int)(pixel & 0xff) - expected[i][0]) <= 2 && abs((int)(pixel >> 8 & 0xff) - expected[i][1]) <= 2) {
                seen[i] = known = true;
            }
        }
        CHECK(known);
    }
    CHECK(lit > 20);
    for (bool value : seen) {
        CHECK(value);
    }
    context->ClearState();
}

/// A geometry shader after point output from triangle and quad tessellation. Every unique domain
/// point becomes a quad with the point's color, which shows that all points reached the shader.
static void geometry_after_points() {
    Texture target = texture(64, 32, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0.25f);
    std::string tri_hs_code = file("tess_point_tri_hs.dxbc"), tri_ds_code = file("tess_point_tri_ds.dxbc");
    std::string quad_hs_code = file("tess_point_quad_hs.dxbc"), quad_ds_code = file("tess_point_quad_ds.dxbc");
    std::string gs_code = file("gs_iso_point.dxbc");
    Ptr<ID3D11HullShader> tri_hs, quad_hs;
    Ptr<ID3D11DomainShader> tri_ds, quad_ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(tri_hs_code.data(), tri_hs_code.size(), nullptr, &tri_hs) == S_OK);
    CHECK(device->CreateHullShader(quad_hs_code.data(), quad_hs_code.size(), nullptr, &quad_hs) == S_OK);
    CHECK(device->CreateDomainShader(tri_ds_code.data(), tri_ds_code.size(), nullptr, &tri_ds) == S_OK);
    CHECK(device->CreateDomainShader(quad_ds_code.data(), quad_ds_code.size(), nullptr, &quad_ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(64, 32);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    context->RSSetState(raster);
    const int tri_expected[7][2] = {
        {255, 0}, {0, 255}, {0, 0}, {128, 128}, {128, 0}, {0, 128}, {85, 85},
    };
    const int quad_expected[9][2] = {
        {0, 0}, {128, 0}, {255, 0}, {0, 128}, {128, 128}, {255, 128}, {0, 255}, {128, 255}, {255, 255},
    };
    auto draw = [&](ID3D11HullShader *hs, ID3D11DomainShader *ds, D3D11_PRIMITIVE_TOPOLOGY topology,
                    UINT count, const int expected[][2], int expected_count, int at_least) {
        context->HSSetShader(hs, nullptr, 0);
        context->DSSetShader(ds, nullptr, 0);
        context->IASetPrimitiveTopology(topology);
        float zero[4] = {};
        context->ClearRenderTargetView(rtv, zero);
        context->Draw(count, 0);
        bool seen[9] = {};
        int lit = 0;
        for (uint32_t pixel : read(target)) {
            if (pixel == 0) {
                continue;
            }
            lit++;
            CHECK(abs((int)(pixel >> 16 & 0xff) - 64) <= 2 && (pixel >> 24) == 255);
            bool known = false;
            for (int i = 0; i < expected_count; i++) {
                if (abs((int)(pixel & 0xff) - expected[i][0]) <= 2 && abs((int)(pixel >> 8 & 0xff) - expected[i][1]) <= 2) {
                    seen[i] = known = true;
                }
            }
            CHECK(known);
        }
        CHECK(lit > at_least);
        for (int i = 0; i < expected_count; i++) {
            CHECK(seen[i]);
        }
    };
    draw(tri_hs, tri_ds, D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST, 3, tri_expected, 7, 30);
    draw(quad_hs, quad_ds, D3D11_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST, 4, quad_expected, 9, 40);
    context->ClearState();
}

/// A geometry shader after triangle tessellation reads SV_PrimitiveID. Direct3D numbers patches,
/// not the triangles inside one, so all triangles of the two patches must show two colors.
static void geometry_after_tessellation_ids() {
    Texture target = texture(64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 7}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xyz")}).temps(2);
    // Two clockwise triangles: (-1,-1), (-1,0), (0,-1) and (0,0), (0,1), (1,0).
    v.op(MOV, {rw(1, "x"), from(INPUTS, 0, "x")});
    v.op(IGE, {rw(0, "x"), r(1, "x"), imm(3)});
    v.op(AND, {rw(0, "x"), r(0, "x"), imm(1)});
    v.op(IMAD, {rw(0, "y"), r(0, "x"), imm(-3), r(1, "x")});
    v.op(IEQ, {rw(0, "z"), r(0, "y"), imm(2)});
    v.op(IEQ, {rw(0, "w"), r(0, "y"), imm(1)});
    v.op(AND, {rw(0, "z"), r(0, "z"), imm(1)});
    v.op(AND, {rw(0, "w"), r(0, "w"), imm(1)});
    v.op(ITOF, {rw(0), r(0)});
    v.op(ADD, {rw(1, "x"), r(0, "x"), r(0, "z")});
    v.op(ADD, {rw(1, "y"), r(0, "x"), r(0, "w")});
    v.op(ADD, {to(OUTPUT, 0, "xy"), r(1, "xy"), flt(-1, -1, 0, 0)});
    v.op(MOV, {to(OUTPUT, 0, "zw"), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), flt(0.25f, 0.25f, 0.25f, 0)}).op(RET);
    Shader p{PIXEL, {{"COLOR", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0);
    std::string hs_code = file("tess_hs.dxbc"), ds_code = file("tess_tri_ds.dxbc");
    std::string gs_code = file("gs_tess_primitive_id.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(64, 64);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(6, 0);
    auto out = read(target);
    int lit = 0, first = 0, second = 0;
    for (uint32_t pixel : out) {
        if (pixel == 0) {
            continue;
        }
        lit++;
        CHECK((pixel >> 24) == 255);
        int red = pixel & 0xff, green = pixel >> 8 & 0xff, blue = pixel >> 16 & 0xff;
        bool low = abs(red - 32) <= 3 && abs(green - 32) <= 3 && abs(blue - 32) <= 3;
        bool high = abs(red - 159) <= 3 && abs(green - 32) <= 3 && abs(blue - 32) <= 3;
        CHECK(low || high);
        first += low;
        second += high;
    }
    CHECK(lit > 800);
    CHECK(first > 200 && second > 200);
    context->ClearState();
}

/// A geometry shader after triangle tessellation. The hull makes the edge and inside factors two,
/// the domain shader gives every vertex its barycentric location as PLACE, and the geometry shader
/// keeps each input triangle but fills it with the average of its three corners. Six triangles
/// must reach it. Without the geometry shader the target stays clear.
static void geometry_after_triangles() {
    Texture target = texture(64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 7}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xyz")}).temps(2);
    // The first three vertices are the lower left triangle (-1,-1), (-1,0), (0,-1).
    v.op(MOV, {rw(1, "x"), from(INPUTS, 0, "x")});
    v.op(IGE, {rw(0, "x"), r(1, "x"), imm(3)});
    v.op(AND, {rw(0, "x"), r(0, "x"), imm(1)});
    v.op(IMAD, {rw(0, "y"), r(0, "x"), imm(-3), r(1, "x")});
    v.op(IEQ, {rw(0, "z"), r(0, "y"), imm(2)});
    v.op(IEQ, {rw(0, "w"), r(0, "y"), imm(1)});
    v.op(AND, {rw(0, "z"), r(0, "z"), imm(1)});
    v.op(AND, {rw(0, "w"), r(0, "w"), imm(1)});
    v.op(ITOF, {rw(0), r(0)});
    v.op(ADD, {rw(1, "x"), r(0, "x"), r(0, "z")});
    v.op(ADD, {rw(1, "y"), r(0, "x"), r(0, "w")});
    v.op(ADD, {to(OUTPUT, 0, "xy"), r(1, "xy"), flt(-1, -1, 0, 0)});
    // A nonzero place keeps the shader simpler to read than a constant one.
    v.op(MOV, {to(OUTPUT, 0, "zw"), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), flt(0.25f, 0.25f, 0.25f, 0)}).op(RET);
    Shader p{PIXEL, {{"COLOR", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0);
    std::string hs_code = file("tess_hs.dxbc"), ds_code = file("tess_tri_ds.dxbc");
    std::string gs_code = file("gs_tess_tri.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(64, 64);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(3, 0);
    auto out = read(target);
    int lit = 0, colors = 0, counts[64] = {};
    uint32_t seen[64] = {};
    for (uint32_t pixel : out) {
        if (pixel == 0) {
            continue;
        }
        lit++;
        CHECK((pixel >> 24) == 255);
        int match = -1;
        for (int i = 0; i < colors; i++) {
            if (abs((int)(pixel & 0xff) - (int)(seen[i] & 0xff)) <= 2
                && abs((int)(pixel >> 8 & 0xff) - (int)(seen[i] >> 8 & 0xff)) <= 2
                && abs((int)(pixel >> 16 & 0xff) - (int)(seen[i] >> 16 & 0xff)) <= 2) {
                match = i;
                break;
            }
        }
        if (match < 0) {
            CHECK(colors < 64);
            if (colors < 64) {
                seen[colors] = pixel & 0xffffff;
                counts[colors] = 1;
                colors++;
            }
        } else {
            counts[match]++;
        }
    }
    CHECK(lit > 300);
    CHECK(colors == 6);
    for (int i = 0; i < colors; i++) {
        CHECK(counts[i] > 50);
    }
    context->ClearState();
}

/// A geometry shader after quad tessellation. The hull uses factors of two, the domain shader
/// covers the target and gives each vertex its quad location, and the geometry shader fills every
/// input triangle with the average of its corners. Eight different triangles must reach it.
static void geometry_after_quads() {
    Texture target = texture(64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 7}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xyz")}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)});
    v.op(MOV, {to(OUTPUT, 1, "xyz"), flt(0.25f, 0.25f, 0.25f, 0)}).op(RET);
    Shader p{PIXEL, {{"COLOR", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string hs_code = file("tess_quad_tri_hs.dxbc"), ds_code = file("tess_quad_tri_ds.dxbc");
    std::string gs_code = file("gs_tess_tri.dxbc");
    Ptr<ID3D11HullShader> hs;
    Ptr<ID3D11DomainShader> ds;
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateHullShader(hs_code.data(), hs_code.size(), nullptr, &hs) == S_OK);
    CHECK(device->CreateDomainShader(ds_code.data(), ds_code.size(), nullptr, &ds) == S_OK);
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->HSSetShader(hs, nullptr, 0);
    context->DSSetShader(ds, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    context->RSSetState(raster);
    set_viewport(64, 64);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(4, 0);
    auto out = read(target);
    int lit = 0, colors = 0, counts[64] = {};
    uint32_t seen[64] = {};
    for (uint32_t pixel : out) {
        if (pixel == 0) {
            continue;
        }
        lit++;
        CHECK((pixel >> 24) == 255);
        int match = -1;
        for (int i = 0; i < colors; i++) {
            if (abs((int)(pixel & 0xff) - (int)(seen[i] & 0xff)) <= 2
                && abs((int)(pixel >> 8 & 0xff) - (int)(seen[i] >> 8 & 0xff)) <= 2
                && abs((int)(pixel >> 16 & 0xff) - (int)(seen[i] >> 16 & 0xff)) <= 2) {
                match = i;
                break;
            }
        }
        if (match < 0) {
            CHECK(colors < 64);
            if (colors < 64) {
                seen[colors] = pixel & 0xffffff;
                counts[colors] = 1;
                colors++;
            }
        } else {
            counts[match]++;
        }
    }
    CHECK(lit > 3000);
    CHECK(colors == 8);
    for (int i = 0; i < colors; i++) {
        CHECK(counts[i] > 50);
    }
    context->ClearState();
}

/// Triangle and quad patches with point output, from tests/exe/tess_point_*. All factors are two,
/// so a triangle gives seven points and a quad nine. Each point adds its domain coordinate to the
/// target, which shows whether the tessellator made a point once or several times.
static void tessellation_points() {
    Texture target = texture(32, 32, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    Buffer params = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(params, 2, 2, 0, 0.25f);
    context->VSSetShader(vs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->HSSetConstantBuffers(0, 1, &params.p);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(32, 32);
    D3D11_BLEND_DESC bd = {};
    bd.RenderTarget[0] = {TRUE, D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_OP_ADD,
                          D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_OP_ADD, D3D11_COLOR_WRITE_ENABLE_ALL};
    Ptr<ID3D11BlendState> add;
    CHECK(device->CreateBlendState(&bd, &add) == S_OK);
    context->OMSetBlendState(add, nullptr, ~0u);
    std::string tri_hs_code = file("tess_point_tri_hs.dxbc"), tri_ds_code = file("tess_point_tri_ds.dxbc");
    std::string quad_hs_code = file("tess_point_quad_hs.dxbc"), quad_ds_code = file("tess_point_quad_ds.dxbc");
    Ptr<ID3D11HullShader> tri_hs, quad_hs;
    Ptr<ID3D11DomainShader> tri_ds, quad_ds;
    CHECK(device->CreateHullShader(tri_hs_code.data(), tri_hs_code.size(), nullptr, &tri_hs) == S_OK);
    CHECK(device->CreateHullShader(quad_hs_code.data(), quad_hs_code.size(), nullptr, &quad_hs) == S_OK);
    CHECK(device->CreateDomainShader(tri_ds_code.data(), tri_ds_code.size(), nullptr, &tri_ds) == S_OK);
    CHECK(device->CreateDomainShader(quad_ds_code.data(), quad_ds_code.size(), nullptr, &quad_ds) == S_OK);
    const int tri_expected[7][2] = {
        {255, 0}, {0, 255}, {0, 0}, {128, 128}, {128, 0}, {0, 128}, {85, 85},
    };
    const int quad_expected[9][2] = {
        {0, 0}, {128, 0}, {255, 0}, {0, 128}, {128, 128}, {255, 128}, {0, 255}, {128, 255}, {255, 255},
    };
    auto check = [&](const std::vector<uint32_t> &out, const int expected[][2], int count) {
        bool seen[9] = {};
        for (uint32_t pixel : out) {
            if (pixel == 0) {
                continue;
            }
            int red = pixel & 0xff, green = pixel >> 8 & 0xff, blue = pixel >> 16 & 0xff;
            CHECK(abs(blue - 64) <= 2 && (pixel >> 24) == 255);
            bool known = false;
            for (int i = 0; i < count; i++) {
                if (abs(red - expected[i][0]) <= 2 && abs(green - expected[i][1]) <= 2) {
                    seen[i] = known = true;
                }
            }
            CHECK(known);
        }
        for (int i = 0; i < count; i++) {
            CHECK(seen[i]);
        }
    };
    auto count = [&](const std::vector<uint32_t> &out, int expected) {
        std::vector<uint32_t> colors;
        for (uint32_t pixel : out) {
            if (pixel == 0) {
                continue;
            }
            CHECK(abs((int)(pixel >> 16 & 0xff) - 64) <= 2 && (pixel >> 24) == 255);
            uint32_t color = pixel & 0xffffff;
            bool seen = false;
            for (uint32_t other : colors) {
                seen |= other == color;
            }
            if (!seen) {
                colors.push_back(color);
            }
        }
        CHECK((int)colors.size() == expected);
    };
    float zero[4] = {};
    context->HSSetShader(tri_hs, nullptr, 0);
    context->DSSetShader(tri_ds, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(3, 0);
    check(read(target), tri_expected, 7);
    context->HSSetShader(quad_hs, nullptr, 0);
    context->DSSetShader(quad_ds, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(4, 0);
    check(read(target), quad_expected, 9);
    // A factor of three makes twelve points on a triangle and sixteen on a quad.
    set_color(params, 3, 3, 0, 0.25f);
    context->HSSetShader(tri_hs, nullptr, 0);
    context->DSSetShader(tri_ds, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(3, 0);
    count(read(target), 12);
    context->HSSetShader(quad_hs, nullptr, 0);
    context->DSSetShader(quad_ds, nullptr, 0);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(4, 0);
    count(read(target), 16);
    context->ClearState();
}

/// A geometry shader from tests/exe/gs_quad.dxbc, compiled by FXC from a triangle stream that turns
/// each point into a quad and also writes one vertex after a cut. The vertex shader here puts its
/// outputs in the opposite registers to the geometry shader's input signature, so they have to be
/// linked by semantics. The highest input register is also above the last output register, so the
/// whole input signature has to be captured. The last draw is indexed.
static void geometry_shaders() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15},
              {"TEXCOORD", 1, 0, 3, 2, 3}, {"TEXCOORD", 2, 0, 3, 3, 3}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).op(101, {to(OUTPUT, 2, "xy")})
        .op(101, {to(OUTPUT, 3, "xy")}).temps(1);
    v.op(IEQ, {rw(0, "x"), from(INPUTS, 0, "x"), imm(0)});
    v.op(MOVC, {to(OUTPUT, 1), r(0, "xxxx"), flt(-0.5f, -0.5f, 0, 1), flt(0.5f, 0.5f, 0, 1)});
    v.op(MOVC, {to(OUTPUT, 0, "xy"), r(0, "xxxx"), flt(0.25f, 0.25f, 0, 0), flt(0.75f, 0.5f, 0, 0)});
    v.op(MOV, {to(OUTPUT, 2, "xy"), flt(0, 0, 0, 0)});
    v.op(MOV, {to(OUTPUT, 3, "xy"), flt(0, 0.125f, 0, 0)});
    v.op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string gs_code = file("gs_quad.dxbc");
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    // The quads are counterclockwise, so Direct3D's default clockwise front face is culled.
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_FRONT};
    Ptr<ID3D11RasterizerState> rs;
    CHECK(device->CreateRasterizerState(&rd, &rs) == S_OK);
    context->RSSetState(rs);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    Statistics statistics;
    context->Draw(2, 0);
    auto s = statistics.end();
    CHECK(s.IAVertices == 2 && s.IAPrimitives == 2 && s.VSInvocations == 2 && s.GSInvocations == 2 && s.GSPrimitives == 4);
    CHECK(s.CInvocations == 4 && s.CPrimitives == 4 && s.PSInvocations == 8 && s.HSInvocations + s.DSInvocations + s.CSInvocations == 0);
    auto out = read(target);
    auto color = [](uint32_t pixel, int red, int green) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255;
    };
    // The first point is at (-0.5, -0.5), and the second at (0.5, 0.5). Each quad covers four pixels.
    CHECK(color(out[5 * 8 + 1], 64, 96) && color(out[6 * 8 + 2], 64, 96));
    CHECK(color(out[1 * 8 + 5], 191, 159) && color(out[2 * 8 + 6], 191, 159));
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 8);
    uint16_t indices[2] = {1, 1};
    Buffer index = buffer(8, D3D11_BIND_INDEX_BUFFER, indices);
    context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawIndexed(2, 0, 0);
    out = read(target);
    CHECK(color(out[1 * 8 + 5], 191, 159) && color(out[2 * 8 + 6], 191, 159));
    lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 4);
    uint32_t arguments[4] = {2, 1, 0, 0};
    Buffer indirect = buffer(16, 0, arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstancedIndirect(indirect, 0);
    out = read(target);
    CHECK(color(out[5 * 8 + 1], 64, 96) && color(out[1 * 8 + 5], 191, 159));
    lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 8);
    context->ClearState();
}

/// A geometry shader from tests/exe/gs_points.dxbc that writes two points for each input point.
static void geometry_point_output() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(1);
    v.op(IEQ, {rw(0, "x"), from(INPUTS, 0, "x"), imm(0)});
    v.op(MOVC, {to(OUTPUT, 1), r(0, "xxxx"), flt(-0.375f, -0.375f, 0, 1), flt(0.375f, 0.375f, 0, 1)});
    v.op(MOVC, {to(OUTPUT, 0, "xy"), r(0, "xxxx"), flt(0.25f, 0.25f, 0, 0), flt(0.75f, 0.75f, 0, 0)});
    v.op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string gs_code = file("gs_points.dxbc");
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShader(gs_code.data(), gs_code.size(), nullptr, &gs) == S_OK);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(2, 0);
    auto out = read(target);
    auto color = [](uint32_t pixel, int red, int green) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255;
    };
    CHECK(color(out[5 * 8 + 2], 0, 64) && color(out[4 * 8 + 3], 128, 64));
    CHECK(color(out[2 * 8 + 5], 64, 191) && color(out[1 * 8 + 6], 191, 191));
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 4);
    context->ClearState();
}

/// Geometry shaders from tests/exe/gs_tri_adj.dxbc and gs_line_adj.dxbc. Each invocation writes one
/// point from a vertex that is only present when adjacency is loaded, colored by another one.
static void geometry_adjacency() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(1);
    v.op(ITOF, {rw(0, "x"), from(INPUTS, 0, "x")});
    v.op(MAD, {to(OUTPUT, 0, "xy"), r(0, "xxxx"), flt(0.125f, 0, 0, 0), flt(0, 0.5f, 0, 0)});
    v.op(MAD, {to(OUTPUT, 1, "xy"), r(0, "xxxx"), flt(0.25f, 0, 0, 0), flt(-0.875f, -0.875f, 0, 0)})
        .op(MOV, {to(OUTPUT, 1, "zw"), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string tri_code = file("gs_tri_adj.dxbc"), line_code = file("gs_line_adj.dxbc");
    Ptr<ID3D11GeometryShader> tri, line;
    CHECK(device->CreateGeometryShader(tri_code.data(), tri_code.size(), nullptr, &tri) == S_OK);
    CHECK(device->CreateGeometryShader(line_code.data(), line_code.size(), nullptr, &line) == S_OK);
    context->VSSetShader(vs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    float zero[4] = {};
    auto draw = [&](D3D11_PRIMITIVE_TOPOLOGY topology, ID3D11GeometryShader *gs, UINT count) {
        context->ClearRenderTargetView(rtv, zero);
        context->IASetPrimitiveTopology(topology);
        context->GSSetShader(gs, nullptr, 0);
        context->Draw(count, 0);
        return read(target);
    };
    auto color = [](uint32_t pixel, int red) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - 128) <= 2
            && (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255;
    };
    auto lit = [](const std::vector<uint32_t> &pixels) {
        int count = 0;
        for (uint32_t pixel : pixels) {
            count += pixel != 0;
        }
        return count;
    };
    auto out = draw(D3D11_PRIMITIVE_TOPOLOGY_LINELIST_ADJ, line, 4);
    CHECK(color(out[7 * 8 + 2], 32) && lit(out) == 1);
    out = draw(D3D11_PRIMITIVE_TOPOLOGY_LINESTRIP_ADJ, line, 5);
    CHECK(color(out[7 * 8 + 2], 32) && color(out[7 * 8 + 3], 64) && lit(out) == 2);
    out = draw(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ, tri, 6);
    CHECK(color(out[7 * 8 + 4], 64) && lit(out) == 1);
    out = draw(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP_ADJ, tri, 8);
    CHECK(color(out[7 * 8 + 4], 64) && color(out[7 * 8 + 6], 128) && lit(out) == 2);
    context->ClearState();
}

/// A geometry shader from tests/exe/gs_inst.dxbc that runs twice for each input point. Two vertex
/// buffer vertices and two draw instances therefore produce eight points.
static void geometry_instances() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}, {"SV_InstanceID", 0, 8, 1, 1, 0x101}},
             {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6}).op(96, {to(INPUTS, 1, "x")}, {8});
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(2);
    v.op(ITOF, {rw(0, "x"), from(INPUTS, 0, "x")}).op(ITOF, {rw(0, "y"), from(INPUTS, 1, "x")});
    v.op(MAD, {rw(1, "x"), r(0, "x"), flt(0.5f), flt(-0.875f)});
    v.op(MAD, {rw(1, "x"), r(0, "y"), flt(1.0f), r(1, "x")});
    v.op(MAD, {rw(1, "y"), r(0, "x"), flt(0.125f), flt(0.125f)});
    v.op(MAD, {rw(1, "y"), r(0, "y"), flt(0.25f), r(1, "y")});
    v.op(MOV, {to(OUTPUT, 0, "x"), r(1, "y")}).op(MOV, {to(OUTPUT, 0, "y"), flt(0.5f)});
    v.op(MOV, {to(OUTPUT, 1, "x"), r(1, "x")}).op(MOV, {to(OUTPUT, 1, "y"), flt(-0.875f)});
    v.op(MOV, {to(OUTPUT, 1, "zw"), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string code = file("gs_inst.dxbc");
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShader(code.data(), code.size(), nullptr, &gs) == S_OK);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(2, 2, 0, 0);
    auto out = read(target);
    auto color = [](uint32_t pixel, int red, int green) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255;
    };
    for (int col = 0; col < 8; col++) {
        CHECK(color(out[7 * 8 + col], col & 1 ? 255 : 0, 32 * (col / 2 + 1)));
    }
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 8);
    auto check_lit = [&](int first, int last) {
        auto out = read(target);
        int lit = 0;
        for (int i = 0; i < 64; i++) {
            lit += out[i] != 0;
        }
        CHECK(lit == last - first);
        for (int col = 0; col < 8; col++) {
            if (col >= first && col < last) {
                CHECK(color(out[7 * 8 + col], col & 1 ? 255 : 0, 32 * (col / 2 + 1)));
            } else {
                CHECK(out[7 * 8 + col] == 0);
            }
        }
        for (int i = 0; i < 56; i++) {
            CHECK(out[i] == 0);
        }
    };
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(2, 2, 0, 1);
    check_lit(4, 8);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawInstanced(2, 2, 1, 0);
    check_lit(2, 8);
    uint16_t ids[2] = {0, 1};
    Buffer index = buffer(sizeof ids, D3D11_BIND_INDEX_BUFFER, ids);
    context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->DrawIndexedInstanced(2, 2, 0, 1, 0);
    check_lit(2, 8);
    context->ClearState();
}

/// A geometry shader from tests/exe/gs_streams.dxbc writes two streams. Only stream 0 reaches the
/// rasterizer, and its outputs are the first set of entries in the output signature.
static void geometry_streams() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader v{VERTEX, {}, {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(1);
    v.op(MOV, {to(OUTPUT, 1), flt(0.375f, 0.375f, 0, 1)});
    v.op(MOV, {to(OUTPUT, 0, "xy"), flt(0.25f, 0.5f, 0, 0)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto vs = vertex_shader(v);
    auto ps = pixel_shader(p);
    std::string code = file("gs_streams.dxbc");
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShader(code.data(), code.size(), nullptr, &gs) == S_OK);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(1, 0);
    auto out = read(target);
    auto color = [](uint32_t pixel, int red, int green) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255;
    };
    CHECK(color(out[2 * 8 + 5], 64, 128));
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 1);
    context->ClearState();
}

/// Stream output from a geometry shader writes complete output primitives only. The shader emits a
/// quad as a triangle strip, cuts it, and emits one more vertex that must not be written.
static void geometry_stream_output() {
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
             {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(1);
    v.op(IEQ, {rw(0, "x"), from(INPUTS, 0, "x"), imm(0)});
    v.op(MOVC, {to(OUTPUT, 1), r(0, "xxxx"), flt(-0.5f, -0.5f, 0, 1), flt(0.5f, 0.5f, 0, 1)});
    v.op(MOVC, {to(OUTPUT, 0, "xy"), r(0, "xxxx"), flt(0.25f, 0.25f, 0, 0), flt(0.75f, 0.5f, 0, 0)});
    v.op(RET);
    auto vs = vertex_shader(v);
    std::string code = file("gs_quad.dxbc");
    Buffer colors = buffer(12 * 8, D3D11_BIND_STREAM_OUTPUT);
    Buffer places = buffer(12 * 8, D3D11_BIND_STREAM_OUTPUT);
    D3D11_SO_DECLARATION_ENTRY declarations[] = {
        {0, "TEXCOORD", 0, 0, 2, 0},
        {0, "SV_Position", 0, 0, 2, 1},
    };
    UINT strides[2] = {8, 8};
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 2, strides, 2,
                                                      0xffffffffu, nullptr, &gs) == S_OK);
    Ptr<ID3D11Query> stats;
    D3D11_QUERY_DESC stats_desc = {D3D11_QUERY_SO_STATISTICS, 0};
    CHECK(device->CreateQuery(&stats_desc, &stats) == S_OK);
    ID3D11Buffer *targets[] = {colors, places};
    UINT offsets[] = {0, 0};
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->SOSetTargets(2, targets, offsets);
    context->Begin(stats);
    context->Draw(2, 0);
    context->End(stats);
    D3D11_QUERY_DATA_SO_STATISTICS answer = {};
    HRESULT result;
    while ((result = context->GetData(stats, &answer, sizeof answer, 0)) == S_FALSE) Sleep(0);
    CHECK(result == S_OK);
    CHECK(answer.NumPrimitivesWritten == 4 && answer.PrimitivesStorageNeeded == 4);
    auto colors_out = read(colors);
    auto places_out = read(places);
    const float expected_positions[12][2] = {
        {-0.7f, -0.7f}, {-0.3f, -0.7f}, {-0.7f, -0.3f}, {-0.3f, -0.7f}, {-0.3f, -0.3f}, {-0.7f, -0.3f},
        {0.3f, 0.3f}, {0.7f, 0.3f}, {0.3f, 0.7f}, {0.7f, 0.3f}, {0.7f, 0.7f}, {0.3f, 0.7f},
    };
    for (int i = 0; i < 12; i++) {
        float u = i < 6 ? 0.25f : 0.75f, v_coord = i < 6 ? 0.25f : 0.5f;
        CHECK(colors_out[i * 2] == bits(u) && colors_out[i * 2 + 1] == bits(v_coord));
        CHECK(places_out[i * 2] == bits(expected_positions[i][0]) && places_out[i * 2 + 1] == bits(expected_positions[i][1]));
    }
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto ps = pixel_shader(p);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    Ptr<ID3D11GeometryShader> draws;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 2, strides, 2, 0,
                                                      nullptr, &draws) == S_OK);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    context->PSSetShader(ps, nullptr, 0);
    context->RSSetState(raster);
    set_viewport(8, 8);
    float zero[4] = {};
    UINT reset[] = {0, 0};
    context->SOSetTargets(2, targets, reset);
    context->GSSetShader(draws, nullptr, 0);
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(2, 0);
    auto again = read(colors);
    auto again_places = read(places);
    for (int i = 0; i < 12; i++) {
        float u = i < 6 ? 0.25f : 0.75f, v_coord = i < 6 ? 0.25f : 0.5f;
        CHECK(again[i * 2] == bits(u) && again[i * 2 + 1] == bits(v_coord));
        CHECK(again_places[i * 2] == bits(expected_positions[i][0]) &&
              again_places[i * 2 + 1] == bits(expected_positions[i][1]));
    }
    auto out = read(target);
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    CHECK(lit == 8);
    context->ClearState();
}

/// A geometry shader writes two output streams with different signatures. Each stream reaches only
/// the buffers named by its own declarations.
static void geometry_stream_output_streams() {
    Shader v{VERTEX, {}, {{"TEXCOORD", 0, 0, 3, 0, 3}, {"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(103, {to(OUTPUT, 1)}, {1}).op(101, {to(OUTPUT, 0, "xy")}).temps(1);
    v.op(MOV, {to(OUTPUT, 1), flt(0.375f, 0.375f, 0, 1)});
    v.op(MOV, {to(OUTPUT, 0, "xy"), flt(0.25f, 0.5f, 0, 0)}).op(RET);
    auto vs = vertex_shader(v);
    std::string code = file("gs_streams.dxbc");
    Buffer uv = buffer(8, D3D11_BIND_STREAM_OUTPUT);
    Buffer place = buffer(8, D3D11_BIND_STREAM_OUTPUT);
    Buffer color0 = buffer(16, D3D11_BIND_STREAM_OUTPUT);
    Buffer color1 = buffer(16, D3D11_BIND_STREAM_OUTPUT);
    D3D11_SO_DECLARATION_ENTRY declarations[] = {
        {0, "TEXCOORD", 0, 0, 2, 0},
        {0, "SV_Position", 0, 0, 2, 1},
        {1, "COLOR", 0, 0, 4, 2},
        {1, "COLOR", 1, 0, 4, 3},
    };
    UINT strides[4] = {8, 8, 16, 16};
    Ptr<ID3D11GeometryShader> gs;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 4, strides, 4,
                                                      0xffffffffu, nullptr, &gs) == S_OK);
    D3D11_QUERY_DESC stats_desc = {D3D11_QUERY_SO_STATISTICS, 0};
    D3D11_QUERY_DESC stream0_desc = {D3D11_QUERY_SO_STATISTICS_STREAM0, 0};
    D3D11_QUERY_DESC stream1_desc = {D3D11_QUERY_SO_STATISTICS_STREAM1, 0};
    Ptr<ID3D11Query> stats, stream0, stream1;
    CHECK(device->CreateQuery(&stats_desc, &stats) == S_OK);
    CHECK(device->CreateQuery(&stream0_desc, &stream0) == S_OK);
    CHECK(device->CreateQuery(&stream1_desc, &stream1) == S_OK);
    ID3D11Buffer *targets[] = {uv, place, color0, color1};
    UINT offsets[] = {0, 0, 0, 0};
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_POINTLIST);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(gs, nullptr, 0);
    context->SOSetTargets(4, targets, offsets);
    context->Begin(stats);
    context->Begin(stream0);
    context->Begin(stream1);
    context->Draw(1, 0);
    context->End(stats);
    context->End(stream0);
    context->End(stream1);
    auto wait = [&](ID3D11Query *query) {
        D3D11_QUERY_DATA_SO_STATISTICS answer = {};
        HRESULT result;
        while ((result = context->GetData(query, &answer, sizeof answer, 0)) == S_FALSE) Sleep(0);
        CHECK(result == S_OK);
        return answer;
    };
    auto all = wait(stats), first = wait(stream0), one = wait(stream1);
    CHECK(all.NumPrimitivesWritten == 2 && all.PrimitivesStorageNeeded == 2);
    CHECK(first.NumPrimitivesWritten == 1 && first.PrimitivesStorageNeeded == 1);
    CHECK(one.NumPrimitivesWritten == 1 && one.PrimitivesStorageNeeded == 1);
    auto uv_out = read(uv), place_out = read(place), color0_out = read(color0), color1_out = read(color1);
    CHECK(uv_out[0] == bits(0.25f) && uv_out[1] == bits(0.5f));
    CHECK(place_out[0] == bits(0.375f) && place_out[1] == bits(0.375f));
    CHECK(color0_out[0] == bits(1.0f) && color0_out[1] == bits(0.0f) && color0_out[2] == bits(0.0f) &&
          color0_out[3] == bits(1.0f));
    CHECK(color1_out[0] == bits(0.0f) && color1_out[1] == bits(1.0f) && color1_out[2] == bits(0.0f) &&
          color1_out[3] == bits(1.0f));
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 3}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xy"), from(INPUTS, 0, "xy")}).op(MOV, {to(OUTPUT, 0, "z"), flt(0)})
        .op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    auto ps = pixel_shader(p);
    Ptr<ID3D11GeometryShader> draws;
    CHECK(device->CreateGeometryShaderWithStreamOutput(code.data(), code.size(), declarations, 4, strides, 4, 0,
                                                      nullptr, &draws) == S_OK);
    context->PSSetShader(ps, nullptr, 0);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    context->GSSetShader(draws, nullptr, 0);
    context->SOSetTargets(4, targets, offsets);
    float zero[4] = {};
    context->ClearRenderTargetView(rtv, zero);
    context->Draw(1, 0);
    auto out = read(target);
    int lit = 0;
    for (int i = 0; i < 64; i++) {
        lit += out[i] != 0;
    }
    uint32_t pixel = out[2 * 8 + 5];
    CHECK(lit == 1 && abs((int)(pixel & 0xff) - 64) <= 2 && abs((int)(pixel >> 8 & 0xff) - 128) <= 2 &&
          (pixel >> 16 & 0xff) == 0 && (pixel >> 24) == 255);
    context->ClearState();
}

/// Draws adjacency topologies without a geometry shader. The instance at index 0 is moved beyond
/// the viewport, so only the instance at index 1 may cover the target.
static void adjacency_without_geometry_shader() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    const float places[] = {
        -4, -2, 0,  100, 100, 0,  4, -2, 0,  100, 100, 0,  0, 4, 0,  100, 100, 0,
        -4, -2, 0,  100, 100, 0,  4, -2, 0,  100, 100, 0,  0, 4, 0,  100, 100, 0,
    };
    Buffer vertices = buffer(sizeof places, D3D11_BIND_VERTEX_BUFFER, places);
    uint16_t indices[12] = {0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11};
    Buffer index = buffer(sizeof indices, D3D11_BIND_INDEX_BUFFER, indices);
    Shader v{VERTEX, {{"POSITION", 0, 0, 3, 0, 15}, {"SV_InstanceID", 0, 8, 1, 1, 0x101}},
             {{"SV_Position", 0, 1, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0, "xyz")}).op(96, {to(INPUTS, 1, "x")}, {8});
    v.op(103, {to(OUTPUT, 1)}, {1}).temps(1);
    v.op(IEQ, {rw(0, "x"), from(INPUTS, 1, "x"), imm(0)});
    v.op(MOVC, {rw(0, "x"), r(0, "xxxx"), flt(100), flt(0)});
    v.op(ADD, {rw(0, "x"), r(0, "x"), from(INPUTS, 0, "x")});
    v.op(MOV, {to(OUTPUT, 1, "x"), r(0, "x")}).op(MOV, {to(OUTPUT, 1, "y"), from(INPUTS, 0, "y")});
    v.op(MOV, {to(OUTPUT, 1, "z"), from(INPUTS, 0, "z")}).op(MOV, {to(OUTPUT, 1, "w"), flt(1)}).op(RET);
    Shader p{PIXEL, {}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), flt(0, 1, 0, 1)}).op(RET);
    std::string code = v.build();
    Ptr<ID3D11VertexShader> vs;
    CHECK(device->CreateVertexShader(code.data(), code.size(), nullptr, &vs) == S_OK);
    D3D11_INPUT_ELEMENT_DESC element = {
        "POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0,
    };
    Ptr<ID3D11InputLayout> layout;
    CHECK(device->CreateInputLayout(&element, 1, code.data(), code.size(), &layout) == S_OK);
    auto ps = pixel_shader(p);
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE};
    Ptr<ID3D11RasterizerState> raster;
    CHECK(device->CreateRasterizerState(&rd, &raster) == S_OK);
    ID3D11Buffer *buffers[] = {vertices};
    UINT strides[] = {12}, offsets[] = {0};
    context->IASetInputLayout(layout);
    context->IASetVertexBuffers(0, 1, buffers, strides, offsets);
    context->IASetIndexBuffer(index, DXGI_FORMAT_R16_UINT, 0);
    context->VSSetShader(vs, nullptr, 0);
    context->GSSetShader(nullptr, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->RSSetState(raster);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    float zero[4] = {};
    auto draw = [&](bool indexed, D3D11_PRIMITIVE_TOPOLOGY topology, UINT count) {
        context->ClearRenderTargetView(rtv, zero);
        context->IASetPrimitiveTopology(topology);
        if (indexed) {
            context->DrawIndexedInstanced(count, 2, 0, 0, 0);
        } else {
            context->DrawInstanced(count, 2, 0, 0);
        }
        auto out = read(target);
        for (int i = 0; i < 64; i++) {
            CHECK(out[i] == 0xff00ff00);
        }
    };
    draw(false, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ, 12);
    draw(false, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP_ADJ, 8);
    draw(true, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ, 12);
    draw(true, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP_ADJ, 8);
    uint32_t indirect_arguments[4] = {12, 2, 0, 0};
    Buffer indirect = buffer(16, 0, indirect_arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    context->ClearRenderTargetView(rtv, zero);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST_ADJ);
    context->DrawInstancedIndirect(indirect, 0);
    auto indirect_out = read(target);
    for (int i = 0; i < 64; i++) {
        CHECK(indirect_out[i] == 0xff00ff00);
    }
    const float lines[] = {-0.75f, 0.625f, 0, -0.75f, -0.625f, 0, 0, -0.625f, 0, 0.75f, -0.625f, 0, 0.75f, 0.625f, 0};
    Buffer line_vertices = buffer(sizeof lines, D3D11_BIND_VERTEX_BUFFER, lines);
    ID3D11Buffer *line_buffers[] = {line_vertices};
    context->IASetVertexBuffers(0, 1, line_buffers, strides, offsets);
    auto draw_lines = [&](D3D11_PRIMITIVE_TOPOLOGY topology, UINT count) {
        context->ClearRenderTargetView(rtv, zero);
        context->IASetPrimitiveTopology(topology);
        context->DrawInstanced(count, 2, 0, 0);
        auto out = read(target);
        int lit = 0;
        for (int i = 0; i < 64; i++) {
            if (out[i] != 0) {
                CHECK(out[i] == 0xff00ff00);
                CHECK(i / 8 == 6);
                lit++;
            }
        }
        CHECK(lit > 0);
    };
    draw_lines(D3D11_PRIMITIVE_TOPOLOGY_LINELIST_ADJ, 4);
    draw_lines(D3D11_PRIMITIVE_TOPOLOGY_LINESTRIP_ADJ, 5);
    context->ClearState();
}

/// Calls whose arguments are in a buffer, which changes before the program asks for the numbers.
static void statistics_of_indirect_calls() {
    Texture target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(target, nullptr, &rtv) == S_OK);
    auto vs = vertex_shader(cover());
    auto ps = pixel_shader(plain());
    Buffer color = buffer(16, D3D11_BIND_CONSTANT_BUFFER);
    set_color(color, 1, 1, 1, 1);
    context->VSSetShader(vs, nullptr, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->PSSetConstantBuffers(0, 1, &color.p);
    context->IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    context->OMSetRenderTargets(1, &rtv.p, nullptr);
    set_viewport(8, 8);
    uint32_t arguments[8] = {3, 2, 0, 0, 3, 4, 5}, zeros[8] = {};
    Buffer indirect = buffer(32, 0, arguments, D3D11_RESOURCE_MISC_DRAWINDIRECT_ARGS);
    Shader c{COMPUTE};
    c.op(155, {}, {2, 3, 1}).op(RET);
    auto cs = compute_shader(c);
    context->CSSetShader(cs, nullptr, 0);
    Statistics all;
    context->DrawInstancedIndirect(indirect, 0);
    context->Draw(3, 0);
    // Without a pixel shader no pixels count.
    context->PSSetShader(nullptr, nullptr, 0);
    context->Draw(3, 0);
    context->PSSetShader(ps, nullptr, 0);
    context->DispatchIndirect(indirect, 16);
    context->Dispatch(2, 1, 1);
    auto s = all.end();
    context->UpdateSubresource(indirect, 0, nullptr, zeros, 0, 0);
    CHECK(s.IAVertices == 12 && s.IAPrimitives == 4 && s.VSInvocations == 12 && s.CInvocations == 4 && s.GSInvocations == 0);
    CHECK(s.PSInvocations == 3 * 64 && s.CSInvocations == 60 * 6 + 2 * 6);
    // Nothing that comes after the end counts.
    context->Draw(3, 0);
    D3D11_QUERY_DATA_PIPELINE_STATISTICS same;
    CHECK(context->GetData(all.query, &same, sizeof same, 0) == S_OK && !memcmp(&s, &same, sizeof s));
    context->ClearState();
}

/// Runs something with another device in place of the usual one.
template <class F> static void with(ID3D11Device *other, ID3D11DeviceContext *its, F f) {
    std::swap(device, other), std::swap(context, its);
    f();
    std::swap(device, other), std::swap(context, its);
}
static void fill_target(ID3D11Texture2D *t, float red) {
    Ptr<ID3D11RenderTargetView> rtv;
    CHECK(device->CreateRenderTargetView(t, nullptr, &rtv) == S_OK);
    float color[4] = {red, 0, 0, 1};
    context->ClearRenderTargetView(rtv, color);
}
struct Turns { IDXGIKeyedMutex *mutex; ID3D11Device *device; ID3D11DeviceContext *context; ID3D11Texture2D *texture; HRESULT result; };
static DWORD WINAPI take_turn(void *p) {
    Turns &t = *(Turns *)p;
    t.result = t.mutex->AcquireSync(1, 10000);
    Ptr<ID3D11RenderTargetView> rtv;
    t.device->CreateRenderTargetView(t.texture, nullptr, &rtv);
    float blue[4] = {0, 0, 1, 1};
    t.context->ClearRenderTargetView(rtv, blue);
    return t.mutex->ReleaseSync(2);
}
static void shared_resources() {
    Ptr<ID3D11Device> other;
    Ptr<ID3D11DeviceContext> its;
    CHECK(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &other, nullptr, &its) == S_OK);
    {
        // The old kind of handles. Both devices write and read in turn.
        std::vector<uint32_t> first(64 * 64, 0xff00ff00);
        Texture mine = texture(64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE, first.data(), 256, 1, 1, 1, D3D11_RESOURCE_MISC_SHARED);
        Texture yours, usual = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
        Ptr<IDXGIResource> resource, not_shared;
        HANDLE handle = nullptr;
        CHECK(mine->QueryInterface(__uuidof(IDXGIResource), (void **)&resource) == S_OK && resource->GetSharedHandle(&handle) == S_OK && handle);
        DXGI_USAGE usage = 0;
        CHECK(resource->GetUsage(&usage) == S_OK && usage == (DXGI_USAGE_RENDER_TARGET_OUTPUT | DXGI_USAGE_SHADER_INPUT));
        HANDLE none = nullptr;
        CHECK(usual->QueryInterface(__uuidof(IDXGIResource), (void **)&not_shared) == S_OK && not_shared->GetSharedHandle(&none) == E_INVALIDARG);
        void *mutex = nullptr;
        CHECK(mine->QueryInterface(__uuidof(IDXGIKeyedMutex), &mutex) == E_NOINTERFACE);
        CHECK(other->OpenSharedResource(handle, __uuidof(ID3D11Texture2D), (void **)&yours) == S_OK && yours.p != mine.p);
        D3D11_TEXTURE2D_DESC d = {};
        yours->GetDesc(&d);
        CHECK(d.Width == 64 && d.MiscFlags == D3D11_RESOURCE_MISC_SHARED);
        with(other, its, [&] { CHECK(read(yours)[5] == 0xff00ff00); });
        int wrong = 0;
        for (int i = 1; i <= 60; i++) {
            fill_target(mine, i / 255.f);
            context->Flush();
            with(other, its, [&] { wrong += read(yours)[64 * 63 + 63] != (0xff000000 | i); fill_target(yours, (i + 100) / 255.f); });
            its->Flush();
            wrong += read(mine)[64 * 31 + 7] != (0xff000000u | (i + 100));
        }
        CHECK(wrong == 0);
        void *bad = nullptr;
        CHECK(other->OpenSharedResource((HANDLE)(uintptr_t)0x1234, __uuidof(ID3D11Texture2D), &bad) == E_INVALIDARG && !bad);
        // A buffer
        uint32_t numbers[4] = {1, 2, 3, 4}, more[4] = {5, 6, 7, 8};
        Buffer b = buffer(16, D3D11_BIND_VERTEX_BUFFER, numbers, D3D11_RESOURCE_MISC_SHARED), its_buffer;
        Ptr<IDXGIResource> r;
        CHECK(b->QueryInterface(__uuidof(IDXGIResource), (void **)&r) == S_OK && r->GetSharedHandle(&handle) == S_OK);
        CHECK(other->OpenSharedResource(handle, __uuidof(ID3D11Buffer), (void **)&its_buffer) == S_OK);
        with(other, its, [&] { CHECK(read(its_buffer)[2] == 3); });
        context->UpdateSubresource(b, 0, nullptr, more, 0, 0);
        context->Flush();
        with(other, its, [&] { CHECK(read(its_buffer)[2] == 7); });
    }
    {
        // Handles that programs close, with a name, and devices that take turns on two threads.
        UINT misc = D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;
        Texture mine = texture(64, 64, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET, nullptr, 0, 1, 1, 1, misc), yours, named;
        Ptr<ID3D11Device1> newer;
        CHECK(other->QueryInterface(__uuidof(ID3D11Device1), (void **)&newer) == S_OK);
        Ptr<IDXGIResource1> resource;
        HANDLE handle = nullptr, second = nullptr;
        CHECK(mine->QueryInterface(__uuidof(IDXGIResource1), (void **)&resource) == S_OK && resource->GetSharedHandle(&handle) == E_INVALIDARG);
        const DWORD access = DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE;
        CHECK(resource->CreateSharedHandle(nullptr, access, L"Suttung picture", &handle) == S_OK);
        CHECK(resource->CreateSharedHandle(nullptr, access, L"Suttung picture", &second) == DXGI_ERROR_NAME_ALREADY_EXISTS);
        CHECK(newer->OpenSharedResource1(handle, __uuidof(ID3D11Texture2D), (void **)&yours) == S_OK);
        CHECK(newer->OpenSharedResourceByName(L"Suttung picture", access, __uuidof(ID3D11Texture2D), (void **)&named) == S_OK);
        CHECK(CloseHandle(handle) && !CloseHandle(handle));
        Ptr<IDXGIKeyedMutex> my_turn, your_turn;
        CHECK(mine->QueryInterface(__uuidof(IDXGIKeyedMutex), (void **)&my_turn) == S_OK);
        CHECK(yours->QueryInterface(__uuidof(IDXGIKeyedMutex), (void **)&your_turn) == S_OK);
        CHECK(my_turn->AcquireSync(5, 10) == (HRESULT)WAIT_TIMEOUT && my_turn->ReleaseSync(0) == DXGI_ERROR_INVALID_CALL);
        CHECK(my_turn->AcquireSync(0, INFINITE) == S_OK && your_turn->AcquireSync(0, 10) == (HRESULT)WAIT_TIMEOUT);
        fill_target(mine, 1);
        Turns turns = {your_turn, other, its, yours, E_FAIL};
        HANDLE thread = CreateThread(nullptr, 0, take_turn, &turns, 0, nullptr);
        Sleep(20);
        CHECK(my_turn->ReleaseSync(1) == S_OK && my_turn->AcquireSync(2, 10000) == S_OK);
        CHECK(read(mine)[100] == 0xffff0000);
        WaitForSingleObject(thread, INFINITE);
        CloseHandle(thread);
        CHECK(turns.result == S_OK && my_turn->ReleaseSync(0) == S_OK);
    }
    // No counters, and no errors because of that.
    D3D11_COUNTER_INFO info = {D3D11_COUNTER_DEVICE_DEPENDENT_0, 9, 9};
    D3D11_COUNTER_DESC wanted = {D3D11_COUNTER_DEVICE_DEPENDENT_0, 0};
    ID3D11Counter *counter = nullptr;
    device->CheckCounterInfo(&info);
    CHECK(info.LastDeviceDependentCounter == 0 && info.NumSimultaneousCounters == 0);
    CHECK(device->CreateCounter(&wanted, &counter) == DXGI_ERROR_UNSUPPORTED && !counter);
    its->ClearState();
}

int main(int argc, char **argv) {
    folder = argc > 1 ? argv[1] : ".";
    D3D_FEATURE_LEVEL level, wanted[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0};
    HRESULT result = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, wanted, 2, D3D11_SDK_VERSION, &device, &level, &context);
    if (result == DXGI_ERROR_UNSUPPORTED) {
        puts("no graphics card");
        return 43;
    }
    CHECK(result == S_OK);
    arithmetic();
    control_flow();
    buffers_in_shaders();
    textures_in_shaders();
    doubles();
    atomic_textures();
    stream_output();
    adjacency_stream_output();
    vertices();
    unaligned_buffer_copy();
    discard_does_not_pin_chunks();
    layers();
    geometry_shaders();
    geometry_point_output();
    geometry_adjacency();
    geometry_instances();
    geometry_streams();
    geometry_stream_output();
    geometry_stream_output_streams();
    adjacency_without_geometry_shader();
    depth_and_stencil();
    depth_stencil_readback();
    blending_and_samples();
    levels_and_slices();
    order_of_commands();
    views_with_srgb();
    targets_and_back();
    objects();
    deferred();
    predicates();
    statistics_of_indirect_calls();
    shared_resources();
    swap_chain();
    hdr_swap_chain();
    tessellation();
    isoline_tessellation();
    geometry_after_isoline();
    geometry_after_isoline_points();
    geometry_after_points();
    geometry_after_triangles();
    geometry_after_quads();
    geometry_after_tessellation_ids();
    tessellation_points();
    CHECK(context->Release() == 0);
    CHECK(device->Release() == 0);
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
