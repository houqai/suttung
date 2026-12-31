// Direct3D 12: root signatures, descriptors, copies, drawing, queues and swap chains.
// gcc returns structures from methods in another way than Windows does.
#define WIDL_EXPLICIT_AGGREGATE_RETURNS
#include <math.h>
#include <windows.h>
#include <d3d12.h>
#include <d3d12sdklayers.h>
#include <dxgi1_5.h>
#include <algorithm>
#include <cstdio>
#include <functional>
#include "shader.h"

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))

/// Lets go of an object at the end of the block.
template <class T> struct Ptr {
    T *p = nullptr;
    Ptr() = default;
    Ptr(Ptr &&o) : p(o.p) { o.p = nullptr; }
    Ptr &operator=(Ptr &&o) {
        std::swap(p, o.p);
        return *this;
    }
    ~Ptr() { if (p) p->Release(); }
    T **operator&() { return &p; }
    T *operator->() { return p; }
    operator T *() { return p; }
};
#undef OUT
#define OUT(object) __uuidof(*(object).p), (void **)&(object)

static ID3D12Device *device;
static ID3D12CommandQueue *queue;
static ID3D12DescriptorHeap *visible;
static UINT step;

using Resource = Ptr<ID3D12Resource>;
using List = Ptr<ID3D12GraphicsCommandList>;
using Pipeline = Ptr<ID3D12PipelineState>;
using RootSignature = Ptr<ID3D12RootSignature>;

// --- Helpers ---

static void wait_for(ID3D12CommandQueue *q) {
    Ptr<ID3D12Fence> fence;
    CHECK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, OUT(fence)) == S_OK);
    CHECK(q->Signal(fence, 1) == S_OK);
    CHECK(fence->SetEventOnCompletion(1, NULL) == S_OK && fence->GetCompletedValue() == 1);
}
/// Records commands and runs them.
static void run(const std::function<void(ID3D12GraphicsCommandList *)> &record) {
    Ptr<ID3D12CommandAllocator> allocator;
    List list;
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, OUT(allocator)) == S_OK);
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, OUT(list)) == S_OK);
    list->SetDescriptorHeaps(1, &visible);
    record(list);
    CHECK(list->Close() == S_OK);
    ID3D12CommandList *all[] = {list};
    queue->ExecuteCommandLists(1, all);
    wait_for(queue);
}
static D3D12_RESOURCE_DESC buffer_desc(UINT64 size, D3D12_RESOURCE_FLAGS flags = D3D12_RESOURCE_FLAG_NONE) {
    return {D3D12_RESOURCE_DIMENSION_BUFFER, 0, size, 1, 1, 1, DXGI_FORMAT_UNKNOWN, {1, 0}, D3D12_TEXTURE_LAYOUT_ROW_MAJOR, flags};
}
static Resource resource(D3D12_HEAP_TYPE heap, const D3D12_RESOURCE_DESC &desc) {
    D3D12_HEAP_PROPERTIES properties = {heap};
    Resource r;
    CHECK(device->CreateCommittedResource(&properties, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(r)) == S_OK);
    return r;
}
static Resource upload(const void *data, UINT size) {
    Resource r = resource(D3D12_HEAP_TYPE_UPLOAD, buffer_desc(size));
    void *p;
    CHECK(r->Map(0, nullptr, &p) == S_OK);
    memcpy(p, data, size);
    r->Unmap(0, nullptr);
    return r;
}
static Resource storage(UINT size) {
    return resource(D3D12_HEAP_TYPE_DEFAULT, buffer_desc(size, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS));
}
static Resource texture(UINT w, UINT h, DXGI_FORMAT format, D3D12_RESOURCE_FLAGS flags, UINT16 mips = 1, UINT16 array = 1, UINT samples = 1) {
    return resource(D3D12_HEAP_TYPE_DEFAULT,
                    {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, w, h, array, mips, format, {samples, 0}, D3D12_TEXTURE_LAYOUT_UNKNOWN, flags});
}
static std::vector<uint32_t> words(ID3D12Resource *readback, UINT size) {
    uint32_t *p;
    CHECK(readback->Map(0, nullptr, (void **)&p) == S_OK);
    std::vector<uint32_t> v(p, p + size / 4);
    readback->Unmap(0, nullptr);
    return v;
}
static std::vector<uint32_t> read(ID3D12Resource *b) {
    D3D12_RESOURCE_DESC d;
    b->GetDesc(&d);
    Resource back = resource(D3D12_HEAP_TYPE_READBACK, buffer_desc(d.Width));
    run([&](auto *list) { list->CopyResource(back, b); });
    return words(back, d.Width);
}
/// One level of a texture, without the gaps between rows.
static std::vector<uint32_t> read_texture(ID3D12Resource *t, UINT sub = 0) {
    D3D12_RESOURCE_DESC d;
    t->GetDesc(&d);
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT print;
    UINT rows;
    UINT64 row, total;
    device->GetCopyableFootprints(&d, sub, 1, 0, &print, &rows, &row, &total);
    CHECK(print.Footprint.RowPitch % 256 == 0 && total == print.Footprint.RowPitch * (rows - 1) + row);
    Resource back = resource(D3D12_HEAP_TYPE_READBACK, buffer_desc(total));
    run([&](auto *list) {
        D3D12_TEXTURE_COPY_LOCATION to = {back, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}, from = {t, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        to.PlacedFootprint = print, from.SubresourceIndex = sub;
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    });
    auto all = words(back, total);
    std::vector<uint32_t> v;
    for (UINT y = 0; y < rows; y++) {
        auto start = all.begin() + y * print.Footprint.RowPitch / 4;
        v.insert(v.end(), start, start + row / 4);
    }
    return v;
}
static D3D12_CPU_DESCRIPTOR_HANDLE cpu(UINT i) {
    D3D12_CPU_DESCRIPTOR_HANDLE h;
    visible->GetCPUDescriptorHandleForHeapStart(&h);
    return {h.ptr + i * step};
}
static D3D12_GPU_DESCRIPTOR_HANDLE gpu(UINT i) {
    D3D12_GPU_DESCRIPTOR_HANDLE h;
    visible->GetGPUDescriptorHandleForHeapStart(&h);
    return {h.ptr + i * step};
}
static Ptr<ID3D12DescriptorHeap> heap(D3D12_DESCRIPTOR_HEAP_TYPE type, UINT count) {
    D3D12_DESCRIPTOR_HEAP_DESC d = {type, count};
    Ptr<ID3D12DescriptorHeap> h;
    CHECK(device->CreateDescriptorHeap(&d, OUT(h)) == S_OK);
    return h;
}
static D3D12_CPU_DESCRIPTOR_HANDLE start(ID3D12DescriptorHeap *h) {
    D3D12_CPU_DESCRIPTOR_HANDLE handle;
    h->GetCPUDescriptorHandleForHeapStart(&handle);
    return handle;
}
static void raw_view(ID3D12Resource *b, UINT size, UINT slot) {
    D3D12_UNORDERED_ACCESS_VIEW_DESC d = {DXGI_FORMAT_R32_TYPELESS, D3D12_UAV_DIMENSION_BUFFER};
    d.Buffer = {0, size / 4, 0, 0, D3D12_BUFFER_UAV_FLAG_RAW};
    device->CreateUnorderedAccessView(b, nullptr, &d, cpu(slot));
}

static D3D12_ROOT_PARAMETER table(const D3D12_DESCRIPTOR_RANGE *ranges, UINT count) {
    D3D12_ROOT_PARAMETER p = {D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE};
    p.DescriptorTable = {count, ranges};
    return p;
}
static D3D12_ROOT_PARAMETER numbers(UINT reg, UINT count, UINT space = 0) {
    D3D12_ROOT_PARAMETER p = {D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS};
    p.Constants = {reg, space, count};
    return p;
}
static D3D12_ROOT_PARAMETER address(D3D12_ROOT_PARAMETER_TYPE type, UINT reg, UINT space = 0) {
    D3D12_ROOT_PARAMETER p = {type};
    p.Descriptor = {reg, space};
    return p;
}
static RootSignature root(std::initializer_list<D3D12_ROOT_PARAMETER> parameters, const D3D12_STATIC_SAMPLER_DESC *sampler = nullptr) {
    D3D12_ROOT_SIGNATURE_DESC d = {(UINT)parameters.size(), parameters.begin(), sampler ? 1u : 0u, sampler,
                                   D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT};
    Ptr<ID3DBlob> blob, error;
    CHECK(D3D12SerializeRootSignature(&d, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &error) == S_OK && !error.p);
    RootSignature r;
    CHECK(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), OUT(r)) == S_OK);
    return r;
}
static Pipeline compute(ID3D12RootSignature *root, const Shader &s) {
    std::string code = s.build();
    D3D12_COMPUTE_PIPELINE_STATE_DESC d = {root, {code.data(), code.size()}};
    Pipeline p;
    CHECK(device->CreateComputePipelineState(&d, OUT(p)) == S_OK);
    return p;
}

// --- Tests ---

static void features() {
    D3D12_FEATURE_DATA_D3D12_OPTIONS options = {};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)) == S_OK);
    CHECK(options.ResourceBindingTier == 3 && options.ResourceHeapTier == 2 && (!options.TiledResourcesTier || options.TiledResourcesTier == D3D12_TILED_RESOURCES_TIER_2));
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, 4) == E_INVALIDARG);
    D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_11_0};
    D3D12_FEATURE_DATA_FEATURE_LEVELS level = {2, levels};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_FEATURE_LEVELS, &level, sizeof(level)) == S_OK);
    CHECK(level.MaxSupportedFeatureLevel == D3D_FEATURE_LEVEL_12_0);
    D3D12_FEATURE_DATA_FORMAT_INFO info = {DXGI_FORMAT_D24_UNORM_S8_UINT};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_FORMAT_INFO, &info, sizeof(info)) == S_OK && info.PlaneCount == 2);

    // Two levels of a texture with 3 texels in a row.
    D3D12_RESOURCE_DESC d = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 100, 4, 1, 2, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}};
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT prints[2];
    UINT rows[2];
    UINT64 sizes[2], total;
    device->GetCopyableFootprints(&d, 0, 2, 0, prints, rows, sizes, &total);
    CHECK(prints[0].Footprint.RowPitch == 512 && prints[1].Offset == 2048 && prints[1].Footprint.RowPitch == 256);
    CHECK(rows[0] == 4 && rows[1] == 2 && sizes[0] == 400 && sizes[1] == 200 && total == 2048 + 256 + 200);
    D3D12_RESOURCE_ALLOCATION_INFO allocation;
    device->GetResourceAllocationInfo(&allocation, 0, 1, &d);
    CHECK(allocation.SizeInBytes == 65536 && allocation.Alignment == 65536);

    // Private data, and the device of an object.
    Ptr<ID3D12Fence> fence;
    CHECK(device->CreateFence(5, D3D12_FENCE_FLAG_NONE, OUT(fence)) == S_OK && fence->GetCompletedValue() == 5);
    Ptr<ID3D12Device> same;
    CHECK(fence->GetDevice(OUT(same)) == S_OK && same.p == device);
    HANDLE event = CreateEventA(NULL, FALSE, FALSE, NULL);
    CHECK(fence->SetEventOnCompletion(5, event) == S_OK && WaitForSingleObject(event, 1000) == WAIT_OBJECT_0);
    CHECK(fence->SetEventOnCompletion(7, event) == S_OK && WaitForSingleObject(event, 20) == WAIT_TIMEOUT);
    CHECK(fence->Signal(7) == S_OK && WaitForSingleObject(event, 1000) == WAIT_OBJECT_0);
    // A fence may go back. Then it counts again, also for those who have waited since before.
    CHECK(fence->SetEventOnCompletion(9, event) == S_OK && fence->Signal(1) == S_OK && fence->GetCompletedValue() == 1);
    HANDLE two = CreateEventA(NULL, FALSE, FALSE, NULL);
    CHECK(fence->SetEventOnCompletion(2, two) == S_OK && WaitForSingleObject(two, 20) == WAIT_TIMEOUT);
    CHECK(fence->Signal(2) == S_OK && WaitForSingleObject(two, 1000) == WAIT_OBJECT_0 && fence->GetCompletedValue() == 2);
    CHECK(WaitForSingleObject(event, 20) == WAIT_TIMEOUT);
    CHECK(fence->Signal(9) == S_OK && WaitForSingleObject(event, 1000) == WAIT_OBJECT_0 && fence->GetCompletedValue() == 9);
    CHECK(queue->Signal(fence, 0) == S_OK && queue->Signal(fence, 3) == S_OK);
    CHECK(fence->SetEventOnCompletion(3, NULL) == S_OK && fence->GetCompletedValue() == 3);
    CHECK(fence->Signal(UINT64_MAX) == S_OK && fence->GetCompletedValue() == UINT64_MAX);
    CloseHandle(two), CloseHandle(event);
}

/// Every way of passing something to a shader.
static void arguments() {
    // u0 (table) = t0 (address) + b0 (numbers) + b1 (address) + t3 (table)
    Shader s{COMPUTE};
    s.constants(0, 1).constants(1, 1).structured(0, 16).structured(3, 16).raw_uav(0).temps(2).threads(1, 1, 1);
    s.op(LD_STRUCTURED, {rw(0), imm(1), imm(0), from(TEXTURE, 0)}).op(LD_STRUCTURED, {rw(1), imm(0), imm(0), from(TEXTURE, 3)});
    s.op(IADD, {rw(0), r(0), r(1)}).op(IADD, {rw(0), r(0), cb(0, 0)}).op(IADD, {rw(0), r(0), cb(1, 0)});
    s.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    D3D12_DESCRIPTOR_RANGE ranges[] = {
        {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 2, 2, 0, D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND},
        {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 0, D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND},
    };
    RootSignature signature = root({table(ranges, 2), numbers(0, 4), address(D3D12_ROOT_PARAMETER_TYPE_CBV, 1),
                                    address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0)});
    Pipeline pipeline = compute(signature, s);
    uint32_t constants[80] = {}, data[] = {9, 9, 9, 9, 1, 2, 3, 4};
    constants[64] = 100, constants[67] = 400;
    Resource cbv = upload(constants, sizeof(constants)), srv = upload(data, sizeof(data)), out = storage(256);
    // The descriptors are copied from a heap that shaders cannot see, after the commands are noted.
    auto hidden = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_BUFFER, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    view.Buffer = {1, 1, 16};
    device->CreateShaderResourceView(srv, &view, start(hidden));
    raw_view(out, 256, 6);
    run([&](auto *list) {
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootDescriptorTable(0, gpu(4));
        uint32_t two[] = {20, 30};
        list->SetComputeRoot32BitConstant(1, 10, 0);
        list->SetComputeRoot32BitConstants(1, 2, two, 1);
        list->SetComputeRoot32BitConstant(1, 40, 3);
        list->SetComputeRootConstantBufferView(2, cbv->GetGPUVirtualAddress() + 256);
        list->SetComputeRootShaderResourceView(3, srv->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
        device->CopyDescriptorsSimple(1, cpu(5), start(hidden), D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
    });
    auto v = read(out);
    CHECK(v[0] == 112 && v[1] == 24 && v[2] == 36 && v[3] == 448);

    // Two commands from a buffer, of which the counter allows one.
    uint32_t commands[] = {1, 1, 1, 0, 1, 1, 1, 0, 1};
    Resource source = upload(commands, sizeof(commands));
    D3D12_INDIRECT_ARGUMENT_DESC argument = {D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH};
    D3D12_COMMAND_SIGNATURE_DESC sd = {16, 1, &argument};
    Ptr<ID3D12CommandSignature> indirect;
    CHECK(device->CreateCommandSignature(&sd, nullptr, OUT(indirect)) == S_OK);
    Shader counter{COMPUTE};
    counter.raw_uav(0).threads(1, 1, 1).op(ATOMIC_IADD, {to(UAV, 0), imm(16), imm(1)}).op(RET);
    Pipeline count = compute(signature, counter);
    auto indirectly = [&](bool limited) {
        run([&](auto *list) {
            list->SetComputeRootSignature(signature);
            list->SetPipelineState(count);
            list->SetComputeRootDescriptorTable(0, gpu(4));
            list->ExecuteIndirect(indirect, 2, source, 0, limited ? source.p : nullptr, 32);
        });
        return read(out)[4];
    };
    CHECK(indirectly(false) == 2);
    CHECK(indirectly(true) == 3);
}

/// Shader model 5.1 has ranges of registers in spaces.
static void spaces() {
    // u4 in space 2 = b5 in space 1 + t7 in space 3, which is the second one of the range t6..t8
    auto three = [](File file, uint32_t a, uint32_t b, uint32_t c, uint32_t selection = 0) { return operand(selection, file, {a, b, c}); };
    Shader s{COMPUTE};
    s.model = 0x51;
    s.op(89, {three(CONSTANT, 0, 5, 5, swizzle("xyzw"))}, {1, 1});
    s.op(162, {three(TEXTURE, 0, 6, 8)}, {4, 3}).op(157, {three(UAV, 0, 4, 4)}, {2}).temps(1).threads(1, 1, 1);
    s.op(LD_STRUCTURED, {rw(0, "x"), imm(0), imm(0), operand(swizzle("x"), TEXTURE, {0, 7})});
    s.op(IADD, {rw(0, "x"), r(0, "x"), operand(swizzle("x"), CONSTANT, {0, 5, 0})});
    s.op(STORE_RAW, {operand(mask("x"), UAV, {0, 4}), imm(8), r(0, "x")}).op(RET);
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 3, 6, 3, 1};
    RootSignature signature = root({table(&range, 1), numbers(5, 1, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 4, 2)});
    Pipeline pipeline = compute(signature, s);
    uint32_t data[] = {1000, 2000};
    Resource srv = upload(data, sizeof(data)), out = storage(64);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_BUFFER, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    view.Buffer = {1, 1, 4};
    device->CreateShaderResourceView(srv, &view, cpu(12));
    run([&](auto *list) {
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootDescriptorTable(0, gpu(10));
        list->SetComputeRoot32BitConstant(1, 7, 0);
        list->SetComputeRootUnorderedAccessView(2, out->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    CHECK(read(out)[2] == 2007);
}

static void copies() {
    // Parts of buffers that do not start or end at a multiple of 4.
    uint8_t bytes[32];
    for (int i = 0; i < 32; i++) bytes[i] = i;
    Resource from = upload(bytes, 32), to = storage(32);
    run([&](auto *list) {
        list->CopyBufferRegion(to, 0, from, 4, 6);
        list->CopyBufferRegion(to, 9, from, 1, 5);
    });
    auto v = read(to);
    CHECK(v[0] == 0x07060504 && v[1] == 0x0908 && v[2] == 0x03020100 && v[3] == 0x0504);

    // Buffers in a heap share its memory.
    D3D12_HEAP_DESC hd = {0x20000, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS};
    Ptr<ID3D12Heap> shared;
    CHECK(device->CreateHeap(&hd, OUT(shared)) == S_OK);
    D3D12_RESOURCE_DESC large = buffer_desc(0x20000), small = buffer_desc(32);
    Resource all, part, outside;
    CHECK(device->CreatePlacedResource(shared, 0, &large, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(all)) == S_OK);
    CHECK(device->CreatePlacedResource(shared, 0x10000, &small, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(part)) == S_OK);
    CHECK(device->CreatePlacedResource(shared, 0x10000, &large, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(outside)) == E_INVALIDARG);
    run([&](auto *list) { list->CopyBufferRegion(all, 0x10000, from, 0, 32); });
    CHECK(read(part)[1] == 0x07060504);

    // Two textures in one heap can share the heap's memory.
    D3D12_HEAP_DESC heap_desc = {0x10000, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
    Ptr<ID3D12Heap> mixed;
    CHECK(device->CreateHeap(&heap_desc, OUT(mixed)) == S_OK);
    Resource picture, same_picture, alias_buffer;
    D3D12_RESOURCE_DESC picture_desc = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 4, 4, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM,
                                        {1, 0}, D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET};
    D3D12_RESOURCE_DESC alias_desc = buffer_desc(64);
    CHECK(device->CreatePlacedResource(mixed, 0, &picture_desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(picture)) == S_OK);
    CHECK(device->CreatePlacedResource(mixed, 0, &picture_desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(same_picture)) == S_OK);
    CHECK(device->CreatePlacedResource(mixed, 0, &alias_desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(alias_buffer)) == S_OK);
    auto picture_rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(picture, nullptr, start(picture_rtv));
    run([&](auto *list) {
        float color[4] = {0.2f, 0.4f, 0.6f, 0.8f};
        list->ClearRenderTargetView(start(picture_rtv), color, 0, nullptr);
    });
    CHECK(read_texture(picture) == read_texture(same_picture));
    auto raw = read(alias_buffer);
    bool shares_memory = false;
    for (uint32_t word : raw) shares_memory |= word != 0;
    CHECK(shares_memory);

    // Programs put the next resource right behind a texture, as far away as GetResourceAllocationInfo says.
    for (auto [w, h, mips, format] : {std::tuple(450u, 450u, 1, DXGI_FORMAT_R32G32B32A32_FLOAT), {300u, 180u, 1, DXGI_FORMAT_R8G8B8A8_UNORM},
                                      {520u, 130u, 5, DXGI_FORMAT_R16G16B16A16_FLOAT}}) {
        D3D12_RESOURCE_DESC wide = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, w, h, 1, UINT16(mips), format, {1, 0},
                                    D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET};
        D3D12_RESOURCE_ALLOCATION_INFO room;
        device->GetResourceAllocationInfo(&room, 0, 1, &wide);
        D3D12_HEAP_DESC exact = {room.SizeInBytes, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
        D3D12_HEAP_DESC roomy = {room.SizeInBytes + 0x100000, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
        Ptr<ID3D12Heap> tight, neighbours;
        CHECK(device->CreateHeap(&exact, OUT(tight)) == S_OK && device->CreateHeap(&roomy, OUT(neighbours)) == S_OK);
        Resource alone, first, next;
        CHECK(device->CreatePlacedResource(tight, 0, &wide, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(alone)) == S_OK);
        CHECK(device->CreatePlacedResource(neighbours, 0, &wide, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(first)) == S_OK);
        D3D12_RESOURCE_DESC behind = buffer_desc(0x100000);
        CHECK(device->CreatePlacedResource(neighbours, room.SizeInBytes, &behind, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(next)) == S_OK);
        auto views = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 5);
        UINT size = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV);
        run([&](auto *list) {
            for (UINT i = 0; i < UINT(mips); i++) {
                D3D12_RENDER_TARGET_VIEW_DESC view = {format, D3D12_RTV_DIMENSION_TEXTURE2D};
                view.Texture2D.MipSlice = i;
                D3D12_CPU_DESCRIPTOR_HANDLE to = {start(views).ptr + i * size};
                device->CreateRenderTargetView(first, &view, to);
                float white[4] = {1, 1, 1, 1};
                list->ClearRenderTargetView(to, white, 0, nullptr);
            }
        });
        size_t written = 0;
        for (uint32_t word : read(next)) written += word != 0;
        CHECK(written == 0);
    }

    // A pass waits for the one before it that writes to the same resource, also if that is in a heap.
    {
        const UINT SIDE = 4096, ROUNDS = 24;
        D3D12_RESOURCE_DESC big = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, SIDE, SIDE, 1, 1, DXGI_FORMAT_R32_UINT, {1, 0},
                                   D3D12_TEXTURE_LAYOUT_UNKNOWN, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET};
        D3D12_RESOURCE_ALLOCATION_INFO room;
        device->GetResourceAllocationInfo(&room, 0, 1, &big);
        D3D12_HEAP_DESC desc = {room.SizeInBytes, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
        Ptr<ID3D12Heap> memory;
        Resource canvas;
        CHECK(device->CreateHeap(&desc, OUT(memory)) == S_OK);
        CHECK(device->CreatePlacedResource(memory, 0, &big, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(canvas)) == S_OK);
        auto view = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
        device->CreateRenderTargetView(canvas, nullptr, start(view));
        Resource seen = resource(D3D12_HEAP_TYPE_READBACK, buffer_desc(ROUNDS * 512));
        run([&](auto *list) {
            for (UINT i = 0; i < ROUNDS; i++) {
                float value[4] = {float(i + 1)};
                D3D12_RECT all = {0, 0, LONG(SIDE), LONG(SIDE)};
                list->ClearRenderTargetView(start(view), value, 1, &all);
                D3D12_TEXTURE_COPY_LOCATION to = {seen, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}, from = {canvas, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
                to.PlacedFootprint = {i * 512, {DXGI_FORMAT_R32_UINT, 1, 1, 1, 256}};
                D3D12_BOX last = {SIDE - 1, SIDE - 1, 0, SIDE, SIDE, 1};
                list->CopyTextureRegion(&to, 0, 0, 0, &from, &last);
            }
        });
        auto values = words(seen, ROUNDS * 512);
        UINT wrong = 0;
        for (UINT i = 0; i < ROUNDS; i++) wrong += values[i * 128] != i + 1;
        CHECK(wrong == 0);
    }

    // A region from the middle of a buffer to the second slice of an array, and to another format.
    std::vector<uint32_t> texels(256 / 4 * 4);
    for (size_t i = 0; i < texels.size(); i++) texels[i] = i;
    Resource source = upload(texels.data(), texels.size() * 4);
    Resource array = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_NONE, 1, 2);
    Resource other = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    run([&](auto *list) {
        D3D12_TEXTURE_COPY_LOCATION a = {array, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {source, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.SubresourceIndex = 1, b.PlacedFootprint = {0, {DXGI_FORMAT_R32_UINT, 4, 4, 1, 256}};
        list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
        D3D12_BOX box = {1, 1, 0, 3, 2, 1};
        list->CopyTextureRegion(&a, 2, 3, 0, &b, &box);
        D3D12_TEXTURE_COPY_LOCATION c = {other, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        list->CopyTextureRegion(&c, 0, 0, 0, &a, nullptr);
    });
    auto t = read_texture(array, 1);
    CHECK(t[1] == 1 && t[4] == 64 && t[11] == 131 && t[14] == 65 && t[15] == 66);
    CHECK(read_texture(other) == t && read_texture(array, 0)[5] == 0);

    // Depth and stencil are copied one by one.
    Resource depth = texture(4, 4, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto dsv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    device->CreateDepthStencilView(depth, nullptr, start(dsv));
    run([&](auto *list) {
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.5, 0, 0, nullptr);
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_STENCIL, 0, 7, 0, nullptr);
    });
    CHECK(read_texture(depth, 0)[15] == bits(0.5) && read_texture(depth, 1)[3] == 0x07070707);
}

/// Predication skips work when the 64-bit value in a buffer equals the chosen operation.
static void predication() {
    uint64_t zeros = 0, ones = 1;
    Resource off = upload(&zeros, 8), on = upload(&ones, 8);
    uint32_t before[] = {7, 7}, after[] = {9, 9};
    Resource old = upload(before, 8), replacement = upload(after, 8), target = storage(8);
    auto copy = [&](ID3D12Resource *condition, D3D12_PREDICATION_OP operation) {
        run([&](auto *list) {
            list->CopyBufferRegion(target, 0, old, 0, 8);
            if (condition) list->SetPredication(condition, 0, operation);
            list->CopyBufferRegion(target, 0, replacement, 0, 8);
            list->SetPredication(nullptr, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
        });
        return read(target)[0];
    };
    CHECK(copy(nullptr, D3D12_PREDICATION_OP_EQUAL_ZERO) == 9);
    CHECK(copy(off, D3D12_PREDICATION_OP_EQUAL_ZERO) == 7);
    CHECK(copy(off, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == 9);
    CHECK(copy(on, D3D12_PREDICATION_OP_EQUAL_ZERO) == 9);
    CHECK(copy(on, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == 7);
    run([&](auto *list) {
        list->SetPredication(off, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
        list->ClearState(nullptr);
        list->CopyBufferRegion(target, 0, replacement, 0, 8);
    });
    CHECK(read(target)[0] == 9);

    // The value is taken when SetPredication runs, so a later copy into the buffer changes nothing.
    // This buffer is in a default heap, so its value first has to be written by the command list.
    Resource predicate = storage(8);
    run([&](auto *list) {
        list->CopyBufferRegion(predicate, 0, on, 0, 8);
        list->CopyBufferRegion(target, 0, old, 0, 8);
        list->SetPredication(predicate, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
        list->CopyBufferRegion(predicate, 0, off, 0, 8);
        list->CopyBufferRegion(target, 0, replacement, 0, 8);
        list->SetPredication(nullptr, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
    });
    CHECK(read(target)[0] == 9);

    // Clears are predicated.
    float white[4] = {1, 1, 1, 1}, green[4] = {0, 1, 0, 1};
    Resource colour = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(colour, nullptr, start(rtv));
    auto clear = [&](ID3D12Resource *condition, D3D12_PREDICATION_OP operation) {
        run([&](auto *list) {
            list->ClearRenderTargetView(start(rtv), white, 0, nullptr);
            if (condition) list->SetPredication(condition, 0, operation);
            list->ClearRenderTargetView(start(rtv), green, 0, nullptr);
            list->SetPredication(nullptr, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
        });
        return read_texture(colour)[0];
    };
    CHECK(clear(off, D3D12_PREDICATION_OP_EQUAL_ZERO) == bits(1.0f));
    CHECK(clear(on, D3D12_PREDICATION_OP_EQUAL_ZERO) == 0);
    CHECK(clear(off, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == 0);
    CHECK(clear(on, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == bits(1.0f));

    // A compute dispatch is predicated too.
    Shader s{COMPUTE};
    s.raw_uav(0).temps(1).threads(1, 1, 1);
    s.op(STORE_RAW, {to(UAV, 0), imm(0), imm(1)}).op(RET);
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline pipeline = compute(signature, s);
    uint32_t empty[4] = {};
    Resource begin = upload(empty, sizeof(empty)), out = storage(16);
    auto dispatch = [&](ID3D12Resource *condition, D3D12_PREDICATION_OP operation) {
        run([&](auto *list) {
            list->CopyBufferRegion(out, 0, begin, 0, 16);
            list->SetComputeRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
            if (condition) list->SetPredication(condition, 0, operation);
            list->Dispatch(1, 1, 1);
            list->SetPredication(nullptr, 0, D3D12_PREDICATION_OP_EQUAL_ZERO);
        });
        return read(out)[0];
    };
    CHECK(dispatch(off, D3D12_PREDICATION_OP_EQUAL_ZERO) == 0);
    CHECK(dispatch(on, D3D12_PREDICATION_OP_EQUAL_ZERO) == 1);
    CHECK(dispatch(off, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == 1);
    CHECK(dispatch(on, D3D12_PREDICATION_OP_NOT_EQUAL_ZERO) == 0);
}

/// Clears of part of a target only change the rectangles that are named.
static void partial_clears() {
    float white[4] = {1, 1, 1, 1}, red[4] = {1, 0, 0, 1};
    Resource colour = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(colour, nullptr, start(rtv));
    D3D12_RECT parts[] = {{1, 1, 3, 3}, {0, 0, 1, 1}};
    run([&](auto *list) {
        list->ClearRenderTargetView(start(rtv), white, 0, nullptr);
        list->ClearRenderTargetView(start(rtv), red, 2, parts);
        // Rectangles outside or empty change nothing.
        D3D12_RECT nothing[] = {{-4, -4, 0, 0}, {4, 4, 8, 8}, {2, 2, 2, 2}};
        list->ClearRenderTargetView(start(rtv), red, 3, nothing);
    });
    auto t = read_texture(colour);
    auto texel = [&](int x, int y) { return &t[(y * 4 + x) * 4]; };
    CHECK(texel(0, 0)[0] == bits(1.0f) && texel(0, 0)[1] == 0 && texel(0, 0)[3] == bits(1.0f));
    CHECK(texel(2, 2)[0] == bits(1.0f) && texel(2, 2)[1] == 0);
    CHECK(texel(3, 0)[0] == bits(1.0f) && texel(3, 0)[1] == bits(1.0f));
    CHECK(texel(3, 3)[0] == bits(1.0f) && texel(3, 3)[1] == bits(1.0f));
    CHECK(texel(0, 3)[1] == bits(1.0f));

    Resource plain = texture(4, 4, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto pdsv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    device->CreateDepthStencilView(plain, nullptr, start(pdsv));
    D3D12_RECT middle[] = {{1, 1, 3, 3}};
    run([&](auto *list) {
        list->ClearDepthStencilView(start(pdsv), D3D12_CLEAR_FLAG_DEPTH, 0.5f, 0, 0, nullptr);
        list->ClearDepthStencilView(start(pdsv), D3D12_CLEAR_FLAG_DEPTH, 0.25f, 0, 1, middle);
    });
    auto pd = read_texture(plain);
    CHECK(pd[0] == bits(0.5f) && pd[5] == bits(0.25f) && pd[10] == bits(0.25f) && pd[15] == bits(0.5f));

    // Depth and stencil can be cleared in different parts, one without the other.
    Resource depth = texture(4, 4, DXGI_FORMAT_D32_FLOAT_S8X24_UINT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto dsv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    device->CreateDepthStencilView(depth, nullptr, start(dsv));
    run([&](auto *list) {
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.5f, 0, 0, nullptr);
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_STENCIL, 0, 3, 0, nullptr);
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_STENCIL, 0, 7, 1, middle);
        list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.25f, 0, 1, middle);
    });
    auto d = read_texture(depth, 0), s = read_texture(depth, 1);
    CHECK(d[0] == bits(0.5f) && d[5] == bits(0.25f) && d[10] == bits(0.25f) && d[15] == bits(0.5f));
    CHECK(s[0] == 0x03030303 && s[1] == 0x03070703 && s[2] == 0x03070703 && s[3] == 0x03030303);

    // Every slice of an array gets the same part cleared.
    Resource layers = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 2);
    D3D12_RENDER_TARGET_VIEW_DESC ad = {};
    ad.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    ad.ViewDimension = D3D12_RTV_DIMENSION_TEXTURE2DARRAY;
    ad.Texture2DArray = {0, 0, 2, 0};
    auto lrtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(layers, &ad, start(lrtv));
    run([&](auto *list) {
        list->ClearRenderTargetView(start(lrtv), white, 0, nullptr);
        list->ClearRenderTargetView(start(lrtv), red, 1, middle);
    });
    for (UINT slice = 0; slice < 2; slice++) {
        auto v = read_texture(layers, slice);
        CHECK(v[0] == bits(1.0f) && v[4] == bits(1.0f) && v[(1 * 4 + 1) * 4] == bits(1.0f) && v[(1 * 4 + 1) * 4 + 1] == 0);
        CHECK(v[(1 * 4 + 3) * 4 + 1] == bits(1.0f));
    }

    // Multisampled targets keep their samples, and the result resolves as usual.
    Resource mixed = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 4);
    Resource resolved = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    auto mrtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(mixed, nullptr, start(mrtv));
    run([&](auto *list) {
        list->ClearRenderTargetView(start(mrtv), white, 0, nullptr);
        list->ClearRenderTargetView(start(mrtv), red, 1, middle);
        list->ResolveSubresource(resolved, 0, mixed, 0, DXGI_FORMAT_R32G32B32A32_FLOAT);
    });
    auto m = read_texture(resolved);
    CHECK(m[0] == bits(1.0f) && m[1] == bits(1.0f) && m[(1 * 4 + 1) * 4] == bits(1.0f) && m[(1 * 4 + 1) * 4 + 1] == 0);
    CHECK(m[(2 * 4 + 2) * 4 + 1] == 0 && m[(3 * 4 + 3) * 4 + 1] == bits(1.0f));

    // Clearing an unordered access texture also takes rectangles.
    Resource values = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    device->CreateUnorderedAccessView(values, nullptr, nullptr, cpu(60));
    run([&](auto *list) {
        uint32_t zero[4] = {}, nine[4] = {9, 9, 9, 9};
        list->ClearUnorderedAccessViewUint(gpu(60), cpu(60), values, zero, 0, nullptr);
        list->ClearUnorderedAccessViewUint(gpu(60), cpu(60), values, nine, 2, parts);
    });
    auto u = read_texture(values);
    CHECK(u[0] == 9 && u[5] == 9 && u[10] == 9 && u[15] == 0 && u[3] == 0 && u[12] == 0);

    // Every slice of an array gets the same part.
    Resource arrays = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, 1, 2);
    D3D12_UNORDERED_ACCESS_VIEW_DESC ud = {};
    ud.Format = DXGI_FORMAT_R32_UINT;
    ud.ViewDimension = D3D12_UAV_DIMENSION_TEXTURE2DARRAY;
    ud.Texture2DArray = {0, 0, 2, 0};
    device->CreateUnorderedAccessView(arrays, nullptr, &ud, cpu(61));
    run([&](auto *list) {
        uint32_t zero[4] = {}, five[4] = {5, 5, 5, 5};
        list->ClearUnorderedAccessViewUint(gpu(61), cpu(61), arrays, zero, 0, nullptr);
        list->ClearUnorderedAccessViewUint(gpu(61), cpu(61), arrays, five, 1, middle);
    });
    for (UINT slice = 0; slice < 2; slice++) {
        auto v = read_texture(arrays, slice);
        CHECK(v[0] == 0 && v[5] == 5 && v[10] == 5 && v[15] == 0);
    }
}

/// Indirect commands that also change root arguments, vertex buffers and index buffers.
static void indirect_arguments() {
    // --- Root constants and a number that grows with each command ---
    Shader add{COMPUTE};
    add.constants(0, 1).constants(1, 1).raw_uav(0).temps(1).threads(1, 1, 1);
    add.op(STORE_RAW, {to(UAV, 0, "x"), cb(0, 0, "x"), cb(0, 0, "y")});
    add.op(STORE_RAW, {to(UAV, 0, "x"), cb(0, 0, "z"), cb(1, 0, "x")});
    add.op(RET);
    RootSignature signature = root({numbers(0, 3), numbers(1, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline pipeline = compute(signature, add);
    uint32_t zero_words[4] = {};
    Resource zero = upload(zero_words, sizeof(zero_words));
    struct AddCommand { uint32_t offset, value, other, dims[3]; };
    AddCommand commands[2] = {{0, 11, 8, {1, 1, 1}}, {4, 22, 12, {1, 1, 1}}};
    Resource command_buffer = upload(commands, sizeof(commands));
    // Type 11 is D3D12_INDIRECT_ARGUMENT_TYPE_INCREMENTING_CONSTANT, which the headers here lack.
    uint32_t raw_arguments[3][4] = {};
    raw_arguments[0][0] = D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT;
    raw_arguments[0][1] = 0, raw_arguments[0][2] = 0, raw_arguments[0][3] = 3;
    raw_arguments[1][0] = 11, raw_arguments[1][1] = 1, raw_arguments[1][2] = 0;
    raw_arguments[2][0] = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH;
    D3D12_COMMAND_SIGNATURE_DESC description = {
        sizeof(AddCommand), 3, (const D3D12_INDIRECT_ARGUMENT_DESC *)raw_arguments
    };
    Ptr<ID3D12CommandSignature> changing;
    CHECK(device->CreateCommandSignature(&description, signature, OUT(changing)) == S_OK);
    Resource output = storage(16);
    run([&](auto *list) {
        list->CopyBufferRegion(output, 0, zero, 0, 16);
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootUnorderedAccessView(2, output->GetGPUVirtualAddress());
        list->ExecuteIndirect(changing, 2, command_buffer, 0, nullptr, 0);
    });
    auto values = read(output);
    CHECK(values[0] == 11 && values[1] == 22 && values[2] == 0 && values[3] == 1);
    // The constants and the incrementing constant are cleared after the command.
    run([&](auto *list) {
        list->CopyBufferRegion(output, 0, zero, 0, 16);
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootUnorderedAccessView(2, output->GetGPUVirtualAddress());
        list->ExecuteIndirect(changing, 2, command_buffer, 0, nullptr, 0);
        list->Dispatch(1, 1, 1);
    });
    values = read(output);
    CHECK(values[0] == 0 && values[1] == 22 && values[2] == 0 && values[3] == 1);

    // A count in a buffer in a default heap, written by the command list itself, stops the second command.
    uint32_t counted_arguments[2][4] = {};
    counted_arguments[0][0] = D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT;
    counted_arguments[0][1] = 0, counted_arguments[0][2] = 0, counted_arguments[0][3] = 3;
    counted_arguments[1][0] = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH;
    D3D12_COMMAND_SIGNATURE_DESC counted_description = {
        sizeof(AddCommand), 2, (const D3D12_INDIRECT_ARGUMENT_DESC *)counted_arguments
    };
    Ptr<ID3D12CommandSignature> limited;
    CHECK(device->CreateCommandSignature(&counted_description, signature, OUT(limited)) == S_OK);
    uint32_t one = 1;
    Resource one_buffer = upload(&one, 4), number = storage(4), second_output = storage(16);
    run([&](auto *list) {
        list->CopyBufferRegion(second_output, 0, zero, 0, 16);
        list->CopyBufferRegion(number, 0, one_buffer, 0, 4);
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootUnorderedAccessView(2, second_output->GetGPUVirtualAddress());
        list->ExecuteIndirect(limited, 2, command_buffer, 0, number, 0);
    });
    values = read(second_output);
    CHECK(values[0] == 11 && values[1] == 0 && values[2] == 0 && values[3] == 0);

    // --- Vertex buffers and index buffers from commands ---
    Shader v{VERTEX, {{"PLACE", 0, 0, 3, 0, 0xf0f}, {"PARTS", 0, 0, 1, 1, 0xf0f}},
            {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(86, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 1)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    RootSignature graphics = root({numbers(0, 4)});
    D3D12_INPUT_ELEMENT_DESC elements[] = {
        {"PLACE", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0},
        {"PARTS", 0, DXGI_FORMAT_R10G10B10A2_UINT, 0, D3D12_APPEND_ALIGNED_ELEMENT},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC gd = {graphics, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    gd.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, gd.SampleMask = ~0u;
    gd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, gd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    gd.InputLayout = {elements, 2};
    gd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    gd.NumRenderTargets = 1, gd.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, gd.SampleDesc.Count = 1;
    Pipeline drawing;
    CHECK(device->CreateGraphicsPipelineState(&gd, OUT(drawing)) == S_OK);
    struct Vertex { float place[4]; uint32_t parts; };
    Vertex vertices[6] = {};
    float corners[3][2] = {{-1, 1}, {3, 1}, {-1, -3}};
    for (int i = 0; i < 3; i++) {
        float place[4] = {corners[i][0], corners[i][1], 0, 1};
        memcpy(vertices[i].place, place, sizeof(place));
        vertices[i].parts = 1 | 1u << 30;
        place[0] += 5;
        memcpy(vertices[i + 3].place, place, sizeof(place));
    }
    Resource everything = upload(vertices, sizeof(vertices));
    uint16_t forward[3] = {0, 1, 2}, backward[3] = {3, 4, 5};
    Resource good = upload(forward, sizeof(forward)), bad = upload(backward, sizeof(backward));
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    D3D12_VERTEX_BUFFER_VIEW full_view = {everything->GetGPUVirtualAddress(), 3 * sizeof(Vertex), sizeof(Vertex)};
    D3D12_VERTEX_BUFFER_VIEW off_view = {everything->GetGPUVirtualAddress() + 3 * sizeof(Vertex), 3 * sizeof(Vertex), sizeof(Vertex)};
    D3D12_VERTEX_BUFFER_VIEW all_view = {everything->GetGPUVirtualAddress(), sizeof(vertices), sizeof(Vertex)};
    D3D12_INDEX_BUFFER_VIEW good_view = {good->GetGPUVirtualAddress(), sizeof(forward), DXGI_FORMAT_R16_UINT};
    D3D12_INDEX_BUFFER_VIEW bad_view = {bad->GetGPUVirtualAddress(), sizeof(backward), DXGI_FORMAT_R16_UINT};
    float black[4] = {};
    auto begin = [&](ID3D12GraphicsCommandList *list, const D3D12_VERTEX_BUFFER_VIEW &view, const D3D12_INDEX_BUFFER_VIEW *index) {
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
        list->ClearRenderTargetView(rt, black, 0, nullptr);
        list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
        list->SetGraphicsRootSignature(graphics);
        list->SetPipelineState(drawing);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->IASetVertexBuffers(0, 1, &view);
        if (index) list->IASetIndexBuffer(index);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT rect = {0, 0, 4, 4};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
    };
    auto red = [&](const std::vector<uint32_t> &image) {
        return image[0] == bits(1.0f) && image[1] == 0 && image[2] == 0 && image[3] == bits(1.0f);
    };
    struct VertexCommand {
        D3D12_VERTEX_BUFFER_VIEW view;
        UINT index_count, instance_count, start_index, base_vertex, start_instance;
    };
    static_assert(sizeof(VertexCommand) == 40, "the stride must match the packed arguments");
    VertexCommand vertex_commands[2] = {};
    vertex_commands[0].view = off_view, vertex_commands[1].view = full_view;
    for (auto &command : vertex_commands) command.index_count = 3, command.instance_count = 1;
    Resource vertex_source = upload(vertex_commands, sizeof(vertex_commands));
    D3D12_INDIRECT_ARGUMENT_DESC vertex_arguments[2] = {};
    vertex_arguments[0].Type = D3D12_INDIRECT_ARGUMENT_TYPE_VERTEX_BUFFER_VIEW;
    vertex_arguments[0].VertexBuffer.Slot = 0;
    vertex_arguments[1].Type = D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED;
    D3D12_COMMAND_SIGNATURE_DESC vertex_description = {sizeof(VertexCommand), 2, vertex_arguments};
    Ptr<ID3D12CommandSignature> vertex_change;
    CHECK(device->CreateCommandSignature(&vertex_description, nullptr, OUT(vertex_change)) == S_OK);
    run([&](auto *list) {
        begin(list, off_view, &good_view);
        list->ExecuteIndirect(vertex_change, 2, vertex_source, 0, nullptr, 0);
    });
    CHECK(red(read_texture(target)));
    run([&](auto *list) {
        begin(list, off_view, &good_view);
        list->ExecuteIndirect(vertex_change, 2, vertex_source, 0, nullptr, 0);
        list->ClearRenderTargetView(start(rtv), black, 0, nullptr);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    auto image = read_texture(target);
    CHECK(!red(image));

    struct IndexCommand {
        D3D12_INDEX_BUFFER_VIEW view;
        UINT index_count, instance_count, start_index, base_vertex, start_instance;
    };
    static_assert(sizeof(IndexCommand) == 40, "the stride must match the packed arguments");
    IndexCommand index_commands[2] = {};
    index_commands[0].view = bad_view, index_commands[1].view = good_view;
    for (auto &command : index_commands) command.index_count = 3, command.instance_count = 1;
    Resource index_source = upload(index_commands, sizeof(index_commands));
    D3D12_INDIRECT_ARGUMENT_DESC index_arguments[2] = {};
    index_arguments[0].Type = D3D12_INDIRECT_ARGUMENT_TYPE_INDEX_BUFFER_VIEW;
    index_arguments[1].Type = D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED;
    D3D12_COMMAND_SIGNATURE_DESC index_description = {sizeof(IndexCommand), 2, index_arguments};
    Ptr<ID3D12CommandSignature> index_change;
    CHECK(device->CreateCommandSignature(&index_description, nullptr, OUT(index_change)) == S_OK);
    run([&](auto *list) {
        begin(list, all_view, &bad_view);
        list->ExecuteIndirect(index_change, 2, index_source, 0, nullptr, 0);
    });
    CHECK(red(read_texture(target)));
    run([&](auto *list) {
        begin(list, all_view, &bad_view);
        list->ExecuteIndirect(index_change, 2, index_source, 0, nullptr, 0);
        list->ClearRenderTargetView(start(rtv), black, 0, nullptr);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    image = read_texture(target);
    CHECK(!red(image));

    // --- Root shader resource and unordered access views from commands ---
    Shader reader{COMPUTE};
    reader.structured(0, 4).raw_uav(0).temps(1).threads(1, 1, 1);
    reader.op(LD_STRUCTURED, {rw(0), imm(0), imm(0), from(TEXTURE, 0)});
    reader.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    RootSignature views = root({address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline loading = compute(views, reader);
    uint32_t eleven = 11, twenty_two = 22;
    Resource input0 = upload(&eleven, 4), input1 = upload(&twenty_two, 4);
    Resource output0 = storage(16), output1 = storage(16);
    struct ViewCommand { uint64_t srv, uav; uint32_t dims[3]; uint32_t padding; };
    static_assert(sizeof(ViewCommand) == 32, "the stride must leave room for the arguments");
    ViewCommand view_commands[2] = {};
    view_commands[0].srv = input0->GetGPUVirtualAddress(), view_commands[0].uav = output0->GetGPUVirtualAddress();
    view_commands[1].srv = input1->GetGPUVirtualAddress(), view_commands[1].uav = output1->GetGPUVirtualAddress();
    for (auto &command : view_commands) command.dims[0] = command.dims[1] = command.dims[2] = 1;
    Resource view_source = upload(view_commands, sizeof(view_commands));
    D3D12_INDIRECT_ARGUMENT_DESC view_arguments[3] = {};
    view_arguments[0].Type = D3D12_INDIRECT_ARGUMENT_TYPE_SHADER_RESOURCE_VIEW;
    view_arguments[0].ShaderResourceView.RootParameterIndex = 0;
    view_arguments[1].Type = D3D12_INDIRECT_ARGUMENT_TYPE_UNORDERED_ACCESS_VIEW;
    view_arguments[1].UnorderedAccessView.RootParameterIndex = 1;
    view_arguments[2].Type = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH;
    D3D12_COMMAND_SIGNATURE_DESC view_description = {sizeof(ViewCommand), 3, view_arguments};
    Ptr<ID3D12CommandSignature> view_change;
    CHECK(device->CreateCommandSignature(&view_description, views, OUT(view_change)) == S_OK);
    run([&](auto *list) {
        list->CopyBufferRegion(output0, 0, zero, 0, 16);
        list->CopyBufferRegion(output1, 0, zero, 0, 16);
        list->SetComputeRootSignature(views);
        list->SetPipelineState(loading);
        list->ExecuteIndirect(view_change, 2, view_source, 0, nullptr, 0);
    });
    CHECK(read(output0)[0] == 11 && read(output1)[0] == 22);
    // The views are null after the command; a new dispatch may still use the buffers it binds itself.
    run([&](auto *list) {
        list->CopyBufferRegion(output0, 0, zero, 0, 16);
        list->CopyBufferRegion(output1, 0, zero, 0, 16);
        list->SetComputeRootSignature(views);
        list->SetPipelineState(loading);
        list->ExecuteIndirect(view_change, 2, view_source, 0, nullptr, 0);
        list->SetComputeRootUnorderedAccessView(1, output0->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    CHECK(read(output0)[0] == 0 && read(output1)[0] == 22);
}

/// Triangles that cover everything, with a color from the vertices and a texture.
static void drawing() {
    Shader v{VERTEX, {{"POSITION", 0, 0, 3, 0, 0xf0f}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(MOV, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.dcl_sampler(0).texture(0, 3).op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).temps(1);
    p.op(SAMPLE_L, {rw(0), from(INPUTS, 1), from(TEXTURE, 0), sampler(0), flt(0)});
    p.op(ADD, {to(OUTPUT, 0), r(0), from(INPUTS, 1)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    D3D12_STATIC_SAMPLER_DESC sampler = {D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_WRAP, D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                                         D3D12_TEXTURE_ADDRESS_MODE_WRAP, 0, 1, D3D12_COMPARISON_FUNC_NEVER,
                                         D3D12_STATIC_BORDER_COLOR_OPAQUE_WHITE, 0, 100, 0, 0, D3D12_SHADER_VISIBILITY_PIXEL};
    RootSignature signature = root({table(&range, 1)}, &sampler);
    D3D12_INPUT_ELEMENT_DESC elements[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, D3D12_APPEND_ALIGNED_ELEMENT, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
    d.SampleMask = ~0u;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.RasterizerState.DepthClipEnable = TRUE;
    d.DepthStencilState.DepthEnable = TRUE, d.DepthStencilState.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ALL;
    d.DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_LESS;
    d.InputLayout = {elements, 2};
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.DSVFormat = DXGI_FORMAT_D32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    Ptr<ID3DBlob> cached;
    CHECK(pipeline->GetCachedBlob(&cached) == S_OK && cached->GetBufferSize());

    // Two triangles with different depths. The nearer one comes first.
    float vertices[2][3][8];
    float corners[3][2] = {{-1, 1}, {3, 1}, {-1, -3}};
    for (int t = 0; t < 2; t++) for (int i = 0; i < 3; i++) {
        float all[8] = {corners[i][0], corners[i][1], t ? 0.75f : 0.25f, 1, t ? 0.75f : 0.25f, 0.25, 0, 0};
        memcpy(vertices[t][i], all, sizeof(all));
    }
    Resource vertex = upload(vertices, sizeof(vertices));
    uint16_t order[] = {9, 9, 0, 1, 2, 3, 4, 5};
    Resource index = upload(order, sizeof(order));
    float texels[256 / 4 + 8] = {};
    texels[0] = 10, texels[4] = 20; // the first row has 10 and 20 in red
    Resource source = upload(texels, sizeof(texels));
    Resource picture = texture(2, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    Resource depth = texture(4, 4, DXGI_FORMAT_R32_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1), dsv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    D3D12_DEPTH_STENCIL_VIEW_DESC dd = {DXGI_FORMAT_D32_FLOAT, D3D12_DSV_DIMENSION_TEXTURE2D};
    device->CreateDepthStencilView(depth, &dd, start(dsv));
    device->CreateShaderResourceView(picture, nullptr, cpu(20));

    D3D12_QUERY_HEAP_DESC qd = {D3D12_QUERY_HEAP_TYPE_OCCLUSION, 3};
    Ptr<ID3D12QueryHeap> counts, times;
    CHECK(device->CreateQueryHeap(&qd, OUT(counts)) == S_OK);
    qd.Type = D3D12_QUERY_HEAP_TYPE_TIMESTAMP;
    CHECK(device->CreateQueryHeap(&qd, OUT(times)) == S_OK);
    Resource results = resource(D3D12_HEAP_TYPE_READBACK, buffer_desc(64));

    run([&](auto *list) {
        D3D12_TEXTURE_COPY_LOCATION a = {picture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {source, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.SubresourceIndex = 0, b.PlacedFootprint = {0, {DXGI_FORMAT_R32G32B32A32_FLOAT, 2, 1, 1, 256}};
        list->EndQuery(times, D3D12_QUERY_TYPE_TIMESTAMP, 0);
        list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
        float color[4] = {1, 2, 3, 4};
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv), ds = start(dsv);
        list->ClearRenderTargetView(rt, color, 0, nullptr);
        list->ClearDepthStencilView(ds, D3D12_CLEAR_FLAG_DEPTH, 1, 0, 0, nullptr);
        list->OMSetRenderTargets(1, &rt, FALSE, &ds);
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetGraphicsRootDescriptorTable(0, gpu(20));
        D3D12_VERTEX_BUFFER_VIEW vb = {vertex->GetGPUVirtualAddress(), sizeof(vertices), 32};
        D3D12_INDEX_BUFFER_VIEW ib = {index->GetGPUVirtualAddress() + 4, 12, DXGI_FORMAT_R16_UINT};
        list->IASetVertexBuffers(0, 1, &vb);
        list->IASetIndexBuffer(&ib);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT rect = {0, 0, 4, 2};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->BeginQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 0);
        list->DrawInstanced(3, 1, 0, 0); // 8 pixels
        list->EndQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 0);
        list->BeginQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 1);
        list->DrawIndexedInstanced(3, 1, 3, 0, 0); // behind the first one
        list->EndQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 1);
        // A query over two passes: the lower half, and after clearing the whole target.
        rect.bottom = 4;
        list->RSSetScissorRects(1, &rect);
        list->BeginQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 2);
        list->DrawIndexedInstanced(3, 1, 3, 0, 0);
        list->ClearDepthStencilView(ds, D3D12_CLEAR_FLAG_DEPTH, 1, 0, 0, nullptr);
        rect = {0, 0, 1, 1};
        list->RSSetScissorRects(1, &rect);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
        list->EndQuery(counts, D3D12_QUERY_TYPE_OCCLUSION, 2);
        list->EndQuery(times, D3D12_QUERY_TYPE_TIMESTAMP, 1);
        list->ResolveQueryData(counts, D3D12_QUERY_TYPE_OCCLUSION, 0, 3, results, 0);
        list->ResolveQueryData(times, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, results, 24);
    });
    auto r = words(results, 40);
    CHECK(r[0] == 8 && r[2] == 0 && r[4] == 8 + 1);
    CHECK((r[6] || r[7]) && ((uint64_t)r[9] << 32 | r[8]) >= ((uint64_t)r[7] << 32 | r[6]));
    auto t = read_texture(target);
    CHECK(t[0] == bits(10.25) && t[1] == bits(0.25));
    CHECK(t[4 * 15] == bits(20.75) && t[4 * 15 + 1] == bits(0.25));
    CHECK(read_texture(depth)[0] == bits(0.25) && read_texture(depth)[1] == bits(1));
}

/// Shaders of model 6 from tests/exe/dxil. Those with "_66" name their resources in the newer way.
static const char *folder;
static std::string file(const std::string &name) {
    std::string path = std::string(folder) + "/" + name + ".dxil", all;
    FILE *f = fopen(path.c_str(), "rb");
    CHECK(f);
    if (!f) return all;
    char part[4096];
    for (size_t n; (n = fread(part, 1, sizeof(part), f)) > 0;) all.append(part, n);
    fclose(f);
    return all;
}
static std::string dxbc_file(const std::string &name) {
    std::string path = std::string(folder) + "/../" + name + ".dxbc", all;
    FILE *f = fopen(path.c_str(), "rb");
    CHECK(f);
    if (!f) return all;
    char part[4096];
    for (size_t n; (n = fread(part, 1, sizeof(part), f)) > 0;) all.append(part, n);
    fclose(f);
    return all;
}
static Pipeline compute(ID3D12RootSignature *root, const std::string &name) {
    std::string code = file(name);
    D3D12_COMPUTE_PIPELINE_STATE_DESC d = {root, {code.data(), code.size()}};
    Pipeline p;
    CHECK(device->CreateComputePipelineState(&d, OUT(p)) == S_OK);
    return p;
}
/// A texture with one texel, for the shader and as a view in the visible heap.
static Resource texel(float red, UINT slot) {
    float all[64] = {red};
    Resource source = upload(all, sizeof(all)), t = texture(1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    run([&](auto *list) {
        D3D12_TEXTURE_COPY_LOCATION a = {t, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {source, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.SubresourceIndex = 0, b.PlacedFootprint = {0, {DXGI_FORMAT_R32G32B32A32_FLOAT, 1, 1, 1, 256}};
        list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
    });
    device->CreateShaderResourceView(t, nullptr, cpu(slot));
    return t;
}
/// What cs_jumps in shaders6.hlsl calculates. Threads that return early leave a zero.
/// In HLSL 2018, "&&" always calculates both sides.
static uint32_t jumps(uint32_t x, uint32_t y, uint32_t z, const uint32_t *raw) {
    uint32_t sum = z, steps = 0;
    for (uint32_t i = 0; i < x + 2; i++) {
        for (uint32_t j = 0; j < y + 2; j++) {
            uint32_t k = raw[sum & 15];
            while ((k > 3) & (++steps < 200)) {
                if (k == 7) { sum += 2; break; }
                if (k == 9 && steps > 9) return 0;
                k = raw[(k + j) & 15];
                if (k == 11) continue;
                sum ^= k;
            }
            if (sum > 100) break;
            switch (k) {
            case 0: case 1: sum++; break;
            case 2: sum += raw[2]; continue;
            default: if (sum & 1) sum += 5; break;
            }
            sum += 3;
        }
        if ((sum & 15) == 5) { sum += 1000 + i; break; }
        do sum += raw[(sum + i) & 15]; while (((sum & 4) != 0) & (++steps < 200));
    }
    if (sum > 30 && (z == 1 || raw[3] == 2)) sum += 5000;
    return sum;
}
/// A geometry shader that copies triangles to other layers.
static void layers_6(const std::string &version) {
    RootSignature signature = root({});
    std::string vs = file("vs_slice" + version), gs = file("gs_slice" + version), ps = file("ps_slice" + version);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    d.GS = {gs.data(), gs.size()};
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
    d.SampleMask = ~0u;
    d.RasterizerState = {D3D12_FILL_MODE_SOLID, D3D12_CULL_MODE_NONE};
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline p;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(p)) == S_OK);
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 3);
    auto view = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(view));
    run([&](auto *list) {
        float black[4] = {};
        D3D12_CPU_DESCRIPTOR_HANDLE to = start(view);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT scissor = {0, 0, 4, 4};
        list->ClearRenderTargetView(to, black, 0, nullptr);
        list->OMSetRenderTargets(1, &to, FALSE, nullptr);
        list->RSSetViewports(1, &viewport), list->RSSetScissorRects(1, &scissor);
        list->SetGraphicsRootSignature(signature), list->SetPipelineState(p);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->DrawInstanced(3, 3, 0, 0);
    });
    for (UINT layer = 0; layer < 3; layer++) {
        auto texels = read_texture(target, layer);
        CHECK(texels[0] == bits(0.125f) && texels[1] == bits(0.875f) && texels[2] == bits(float(layer)) && texels[3] == bits(1.0f));
    }
}
static void doubles_6(const std::string &version) {
    D3D12_ROOT_PARAMETER all[] = {address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
                                  address(D3D12_ROOT_PARAMETER_TYPE_UAV, 1), address(D3D12_ROOT_PARAMETER_TYPE_CBV, 0)};
    for (auto &p : all) p.Descriptor.RegisterSpace = 6;
    RootSignature signature = root({all[0], all[1], all[2], all[3]});
    Pipeline p = compute(signature, "cs_double" + version);
    struct { double a, b; int whole; uint32_t pad; } wide = {1.0 / 3, 12345.678, -3, 0};
    double constants[32] = {1e-5, 0, 0, 0, -4115.226};
    Resource from = upload(&wide, sizeof(wide)), set = upload(constants, 256), to = storage(64), flags = storage(64);
    run([&](auto *list) {
        list->SetComputeRootSignature(signature), list->SetPipelineState(p);
        list->SetComputeRootShaderResourceView(0, from->GetGPUVirtualAddress());
        list->SetComputeRootUnorderedAccessView(1, to->GetGPUVirtualAddress());
        list->SetComputeRootUnorderedAccessView(2, flags->GetGPUVirtualAddress());
        list->SetComputeRootConstantBufferView(3, set->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    auto v = read(to), f = read(flags);
    auto *d = (const double *)v.data();
    double a = wide.a, b = wide.b, sum = 0;
    for (int i = 0; i < 10; i++) sum += 0.1 * i;
    CHECK(d[0] == a + b && fabs(d[1] - (a - b * 1e-5)) < 1e-15 && d[2] == a / b && d[3] == fma(a, b, -4115.226) && d[4] == b - 3);
    CHECK(fabs(d[5] - sum) < 1e-14 && d[6] == -a && d[7] == -b);
    CHECK(f[0] == (2 | 4 | 8) && f[1] == bits(float(a / 3)) && f[2] == uint32_t(-30864) && f[3] == 333);
}
/// Atomic functions with 64 bits that need a lock.
static void long_sums_6(const std::string &version) {
    D3D12_FEATURE_DATA_D3D12_OPTIONS9 options;
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS9, &options, sizeof(options)) == S_OK);
    if (version.empty() || !options.AtomicInt64OnGroupSharedSupported) return;
    D3D12_ROOT_PARAMETER one = address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0);
    one.Descriptor.RegisterSpace = 7;
    RootSignature signature = root({one});
    Pipeline p = compute(signature, "cs_longsum" + version);
    uint64_t begin[8] = {0, 0, 0, 0, 0, ~0ull};
    Resource from = upload(begin, sizeof(begin)), to = storage(64);
    const uint64_t GROUPS = 8, THREADS = GROUPS * 128;
    run([&](auto *list) {
        list->CopyBufferRegion(to, 0, from, 0, 64);
        list->SetComputeRootSignature(signature), list->SetPipelineState(p);
        list->SetComputeRootUnorderedAccessView(0, to->GetGPUVirtualAddress());
        list->Dispatch(GROUPS, 1, 1);
    });
    auto words = read(to);
    auto *v = (const uint64_t *)words.data();
    uint64_t sum = 0;
    for (uint64_t x = 0; x < GROUPS * 32; x++) sum += 4 * (0xffffffffull + x);
    CHECK(v[0] == sum && v[4] == sum); // nothing is lost
    CHECK(v[2] < sum && v[2] >= sum - (0xffffffffull + GROUPS * 32)); // the last old value
    CHECK(v[3] == THREADS * 0x100000001ull);
    CHECK(v[5] == (-int64_t(GROUPS * 32 - 1) * 0x100000000ll & 0x7fffffffffffffffll));
}
/// Views of texel buffers may start anywhere, also where Metal does not allow it.
static void parts_6(const std::string &version) {
    D3D12_DESCRIPTOR_RANGE ranges[] = {{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 4, 0, 5, 0}, {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 5, 4}};
    RootSignature signature = root({table(ranges, 2)});
    Pipeline p = compute(signature, "cs_parts" + version);
    uint32_t data[32];
    for (int i = 0; i < 32; i++) data[i] = 100 + i;
    Resource from = upload(data, sizeof(data)), to = storage(64);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {DXGI_FORMAT_R32_UINT, D3D12_SRV_DIMENSION_BUFFER, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    for (UINT i = 0; i < 4; i++) {
        view.Buffer = {5 * i + 1, 3};
        device->CreateShaderResourceView(from, &view, cpu(20 + i));
    }
    D3D12_UNORDERED_ACCESS_VIEW_DESC out = {DXGI_FORMAT_R32_UINT, D3D12_UAV_DIMENSION_BUFFER};
    out.Buffer.FirstElement = 3, out.Buffer.NumElements = 7;
    device->CreateUnorderedAccessView(to, nullptr, &out, cpu(24));
    raw_view(to, 64, 25);
    run([&](auto *list) {
        uint32_t ones[4] = {1, 1, 1, 1}, fives[4] = {5, 5, 5, 5};
        list->ClearUnorderedAccessViewUint(gpu(25), cpu(25), to, ones, 0, nullptr);
        list->ClearUnorderedAccessViewUint(gpu(24), cpu(24), to, fives, 0, nullptr);
        list->SetComputeRootSignature(signature), list->SetPipelineState(p);
        list->SetComputeRootDescriptorTable(0, gpu(20));
        list->Dispatch(1, 1, 1);
    });
    auto v = read(to);
    CHECK(v[0] == 1 && v[2] == 1 && v[10] == 1 && v[15] == 1); // nothing outside of the view has changed
    CHECK(v[3] == 3116 && v[4] == 0 && v[5] == 0);
    CHECK(v[6] == 101 && v[7] == 107 && v[8] == 113 && v[9] == 5);
}
/// A geometry shader that makes something else than it gets.
static void squares_6(const std::string &version) {
    RootSignature signature = root({});
    std::string vs = file("vs_spot" + version), gs = file("gs_squares" + version), ps = file("ps_square" + version);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    d.GS = {gs.data(), gs.size()};
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15;
    d.SampleMask = ~0u;
    d.RasterizerState = {D3D12_FILL_MODE_SOLID, D3D12_CULL_MODE_BACK};
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_POINT;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline p;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(p)) == S_OK);
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto view = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(view));
    run([&](auto *list) {
        float black[4] = {};
        D3D12_CPU_DESCRIPTOR_HANDLE to = start(view);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT scissor = {0, 0, 4, 4};
        list->ClearRenderTargetView(to, black, 0, nullptr);
        list->OMSetRenderTargets(1, &to, FALSE, nullptr);
        list->RSSetViewports(1, &viewport), list->RSSetScissorRects(1, &scissor);
        list->SetGraphicsRootSignature(signature), list->SetPipelineState(p);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
        list->DrawInstanced(4, 2, 0, 0);
    });
    auto texels = read_texture(target);
    for (UINT y = 0; y < 4; y++) {
        for (UINT x = 0; x < 4; x++) {
            const uint32_t *t = &texels[(y * 4 + x) * 4];
            bool is_empty = x == 2;
            CHECK(t[0] == (is_empty ? 0 : bits(x * 0.5f + 1)) && t[1] == (is_empty ? 0 : bits(float(x))));
            CHECK(t[2] == (is_empty ? 0 : bits(float(y & 1))) && t[3] == (is_empty ? 0 : bits(1.0f)));
        }
    }
}
/// Geometry shaders after vertex shaders and after tessellation, whose vertices are drawn and go to a buffer.
static void echoes_6(const std::string &version) {
    // Two triangles that cover the whole target, or three lines.
    float places[6][3] = {{-1, 1, 0}, {1, 1, 0}, {-1, -1, 0}, {1, 1, 0}, {1, -1, 0}, {-1, -1, 0}};
    Resource vertices = upload(places, sizeof(places));
    RootSignature signature = root({numbers(3, 2)});
    D3D12_INPUT_ELEMENT_DESC element = {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT};
    D3D12_SO_DECLARATION_ENTRY entries[] = {{0, "COLOR", 0, 0, 3, 0}, {0, "SV_Position", 0, 0, 2, 0}};
    UINT stride = 20;
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto view = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(view));
    struct Vertex { float id, corner, before, x, y; };
    std::vector<uint32_t> memory, texels;
    // Returns the vertices, for a buffer with room for so many.
    auto draw = [&](const char *tessellation, const char *geometry, D3D_PRIMITIVE_TOPOLOGY topology, UINT instances, UINT room, bool is_drawn) {
        std::string vs = file("vs_patch" + version), ps = file("ps_color" + version), hs, ds;
        std::string gs = file(std::string("gs_echo_") + geometry + version);
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
        if (tessellation) {
            hs = file(std::string("hs_") + tessellation + version), ds = file(std::string("ds_") + tessellation + version);
            d.HS = {hs.data(), hs.size()}, d.DS = {ds.data(), ds.size()};
        }
        d.GS = {gs.data(), gs.size()};
        d.StreamOutput = {entries, 2, &stride, 1, is_drawn ? 0 : D3D12_SO_NO_RASTERIZED_STREAM};
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.InputLayout = {&element, 1}, d.SampleDesc.Count = 1;
        d.PrimitiveTopologyType = tessellation ? D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH : D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        if (is_drawn) d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT;
        else d.PS = {};
        Pipeline pipeline;
        CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
        const UINT SIZE = 1 << 16;
        Resource out = storage(SIZE);
        run([&](auto *list) {
            float black[4] = {}, factors[2] = {2, 3};
            D3D12_CPU_DESCRIPTOR_HANDLE to = start(view);
            list->ClearRenderTargetView(to, black, 0, nullptr);
            if (is_drawn) list->OMSetRenderTargets(1, &to, FALSE, nullptr);
            D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
            D3D12_RECT scissor = {0, 0, 4, 4};
            list->RSSetViewports(1, &viewport), list->RSSetScissorRects(1, &scissor);
            list->SetGraphicsRootSignature(signature), list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 2, factors, 0);
            D3D12_VERTEX_BUFFER_VIEW vb = {vertices->GetGPUVirtualAddress(), sizeof(places), 12};
            list->IASetVertexBuffers(0, 1, &vb), list->IASetPrimitiveTopology(topology);
            UINT64 at = out->GetGPUVirtualAddress();
            D3D12_STREAM_OUTPUT_BUFFER_VIEW stream = {at, room * stride + 8, at + SIZE - 4};
            list->SOSetTargets(0, 1, &stream);
            list->DrawInstanced(6, instances, 0, 0);
        });
        memory = read(out), texels = read_texture(target);
        CHECK(memory.back() % stride == 0);
        const Vertex *first = (const Vertex *)memory.data();
        return std::vector<Vertex>(first, first + memory.back() / stride);
    };
    auto is_covered = [&] {
        for (int i = 0; i < 16; i++) {
            // The diagonal belongs to one of both.
            int x = i % 4, y = i / 4;
            if (x + y < 3 && texels[i * 4] != bits(1.0f)) return false;
            if (x + y > 3 && texels[i * 4] != bits(2.0f)) return false;
        }
        return true;
    };
    auto area = [](const std::vector<Vertex> &all, float id) {
        float sum = 0;
        for (size_t i = 0; i + 2 < all.size(); i += 3) {
            const Vertex *v = &all[i];
            if (v->id == id) sum -= ((v[1].x - v->x) * (v[2].y - v->y) - (v[2].x - v->x) * (v[1].y - v->y)) / 2;
        }
        return sum;
    };

    auto all = draw(nullptr, "triangle", D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, 2, 1000, true);
    CHECK(all.size() == 18 && texels[0] == bits(1.0f) && texels[15 * 4] == bits(2.0f));
    const float IDS[] = {1, 2, 2, 1, 2, 2};
    const int FIRSTS[] = {0, 3, 3, 0, 3, 3};
    for (size_t i = 0; i < all.size(); i++) {
        int from = FIRSTS[i / 3] + i % 3;
        CHECK(all[i].id == IDS[i / 3] && all[i].corner == i % 3 && all[i].before == from && all[i].x == places[from][0] && all[i].y == places[from][1] + i / 9);
    }
    // Only whole triangles, and no drawing.
    all = draw(nullptr, "triangle", D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, 2, 8, false);
    CHECK(all.size() == 6 && all[5].id == 2 && memory[6 * 5] == 0 && texels[0] == 0);

    all = draw("triangle", "triangle", D3D_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST, 1, 1000, true);
    CHECK(all.size() > 9 && all.size() % 9 == 0 && is_covered());
    CHECK(fabsf(area(all, 1) - 2) < 0.001f && fabsf(area(all, 2) - 4) < 0.001f);
    for (auto &v : all) CHECK(v.before == (v.id == 1 ? 22 : 155));

    all = draw("point", "point", D3D_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST, 1, 1000, true);
    CHECK(all.size() > 9 && all.size() % 3 == 0 && all[0].id == 1 && all.back().id == 2);

    // Three patches with 2 lines of 3 parts, and those of the second patch twice.
    all = draw("line", "line", D3D_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST, 1, 1000, true);
    CHECK(all.size() == 2 * (6 + 12 + 6));
    float lengths[4] = {};
    for (size_t i = 0; i + 1 < all.size(); i += 2) {
        CHECK(all[i].corner == 0 && all[i + 1].corner == 1);
        lengths[int(all[i].id) & 3] += hypotf(all[i + 1].x - all[i].x, all[i + 1].y - all[i].y);
    }
    CHECK(fabsf(lengths[1] - 4) < 0.001f && fabsf(lengths[2] - 4 * sqrtf(8)) < 0.001f && fabsf(lengths[3] - 4) < 0.001f);
}
static void model_6(const std::string &version) {
    layers_6(version);
    squares_6(version), echoes_6(version);
    parts_6(version);
    doubles_6(version);
    long_sums_6(version);
    // --- Calculating ---
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 1)});
    auto dispatch = [&](const char *name, ID3D12Resource *a, ID3D12Resource *b) {
        Pipeline p = compute(signature, name + version);
        run([&](auto *list) {
            list->SetComputeRootSignature(signature);
            list->SetPipelineState(p);
            list->SetComputeRootUnorderedAccessView(0, a->GetGPUVirtualAddress());
            list->SetComputeRootUnorderedAccessView(1, b->GetGPUVirtualAddress());
            list->Dispatch(1, 1, 1);
        });
    };
    float in[4] = {1, 2, 0.5, -1};
    Resource source = upload(in, sizeof(in)), numbers_ = storage(64), raw = storage(64);
    run([&](auto *list) { list->CopyBufferRegion(numbers_, 0, source, 0, 16); });
    dispatch("cs_arithmetic", numbers_, raw);
    auto v = read(numbers_), w = read(raw);
    CHECK(v[4] == 15363 && v[5] == 16387 && v[6] == 14343 && v[7] == 48134);
    uint32_t wanted[16] = {0, 2, 4, 6, 4, 1, 3, 5, 4, 4, 2, 4, 4, 3, 5, 3};
    CHECK(!memcmp(w.data(), wanted, sizeof(wanted)));

    // --- Threads that run together ---
    dispatch("cs_groups", numbers_, raw);
    v = read(numbers_);
    for (uint32_t i = 0; i < 15; i++) CHECK(v[i] == 120 + (i > 3 ? i - 3 : 0) + i + 1);

    // With 64 bits.
    auto long_of = [](uint64_t i) { return i << 32 | (0xffffffffu - i); };
    dispatch("cs_waves", numbers_, raw);
    auto longs = read(raw);
    uint64_t sum = 0;
    for (uint64_t i = 0; i < 16; sum += long_of(i++)) CHECK(i > 7 || !memcmp(&longs[i * 2], &sum, 8));
    dispatch("cs_wavesums", numbers_, raw);
    longs = read(raw);
    uint64_t results[8] = {sum, long_of(0), long_of(15), uint64_t(-12), 3, 0xfffffffffull, long_of(5), 2 + 4 + 8};
    CHECK(!memcmp(longs.data(), results, sizeof(results)));
    dispatch("cs_waveproducts", numbers_, raw);
    longs = read(raw);
    uint64_t product = 1;
    for (uint64_t i = 0; i < 16; ++i) {
        if (i < 7) CHECK(!memcmp(&longs[i * 2], &product, 8));
        product *= (i << 32) | (2 * i + 1);
    }
    CHECK(!memcmp(&longs[14], &product, 8));

    // --- Loops in loops ---
    unsigned left = 0;
    for (uint32_t seed = 1; seed <= 20; seed++) {
        uint32_t data[16], state = seed;
        for (auto &d : data) d = (state = state * 1103515245 + 12345) >> 16 & 15;
        Resource from = upload(data, sizeof(data)), sums = storage(256);
        run([&](auto *list) { list->CopyBufferRegion(raw, 0, from, 0, 64); });
        dispatch("cs_jumps", sums, raw);
        auto got = read(sums);
        for (uint32_t n = 0; n < 64; n++) {
            uint32_t right = jumps(n & 3, n >> 2 & 3, n >> 4, data);
            left += right == 0;
            CHECK(got[n] == right);
        }
    }
    CHECK(left > 0 && left < 640); // some return early, but not most

    // --- Numbers of 16 bits ---
    struct Small {
        uint16_t a[4], b[2];
        int16_t c;
        uint16_t d;
    } small[8] = {};
    const uint16_t SEVEN = 0x4700, SEVEN_AND_A_HALF = 0x4780;
    for (int i = 0; i < 8; i++) small[i].b[0] = 100, small[i].b[1] = 2, small[i].c = 10 + i, small[i].d = i == 3 ? SEVEN : 0;
    RootSignature for_small = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 10), address(D3D12_ROOT_PARAMETER_TYPE_SRV, 13), numbers(2, 4)});
    Pipeline small_pipeline = compute(for_small, "cs_small" + version);
    Resource small_in = upload(small, sizeof(small)), small_out = storage(sizeof(small));
    run([&](auto *list) {
        uint32_t constants[4] = {0, 0, 0xffff, bits(7.5)};
        list->SetComputeRootSignature(for_small);
        list->SetPipelineState(small_pipeline);
        list->SetComputeRootUnorderedAccessView(0, small_out->GetGPUVirtualAddress());
        list->SetComputeRootShaderResourceView(1, small_in->GetGPUVirtualAddress());
        list->SetComputeRoot32BitConstants(2, 4, constants, 0);
        list->Dispatch(1, 1, 1);
    });
    auto packed = read(small_out);
    memcpy(small, packed.data(), sizeof(small));
    const uint16_t TEN = 0x4900, ELEVEN = 0x4980, NINE = 0x4880;
    for (int i = 0; i < 8; i++) {
        int c = -(10 + i) / 3 + 7;
        for (auto a : small[i].a) CHECK(a == SEVEN_AND_A_HALF);
        CHECK(small[i].b[0] == 49 && small[i].b[1] == 3 && small[i].c == c);
        CHECK(small[i].d == (c == 4 ? ELEVEN : c == 3 ? TEN : NINE));
    }

    // --- Atomic functions on textures ---
    D3D12_DESCRIPTOR_RANGE counts_range = {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 2, 0, 0};
    RootSignature with_texture = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), table(&counts_range, 1)});
    Pipeline atomics = compute(with_texture, "cs_atomics" + version);
    Resource counts = texture(2, 2, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS), highest = storage(64);
    device->CreateUnorderedAccessView(counts, nullptr, nullptr, cpu(40));
    run([&](auto *list) {
        uint32_t zero[4] = {};
        list->ClearUnorderedAccessViewUint(gpu(40), cpu(40), counts, zero, 0, nullptr);
        list->SetComputeRootSignature(with_texture);
        list->SetPipelineState(atomics);
        list->SetComputeRootUnorderedAccessView(0, highest->GetGPUVirtualAddress());
        list->SetComputeRootDescriptorTable(1, gpu(40));
        list->Dispatch(1, 1, 1);
    });
    auto t = read_texture(counts);
    CHECK(t[0] == 24 && t[1] == 88 && t[2] == 24 && t[3] == 88);
    CHECK(read(highest)[0] == 88);

    // --- Views of arrays for shaders that have declared a single texture, as TSR of Unreal does it ---
    float layered[2][4][64] = {}; // with rows of 256 bytes
    for (int i = 0; i < 64; i++) layered[i / 32][i / 8 % 4][i % 8] = (float)i;
    Resource layered_bytes = upload(layered, sizeof(layered));
    Resource stack = texture(8, 4, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, 1, 2);
    run([&](auto *list) {
        for (UINT i = 0; i < 2; i++) {
            D3D12_TEXTURE_COPY_LOCATION to = {stack, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
            D3D12_TEXTURE_COPY_LOCATION from = {layered_bytes, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
            to.SubresourceIndex = i, from.PlacedFootprint = {i * 1024, {DXGI_FORMAT_R32_FLOAT, 8, 4, 1, 256}};
            list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
        }
    });
    D3D12_SHADER_RESOURCE_VIEW_DESC slice_view = {DXGI_FORMAT_R32_FLOAT, D3D12_SRV_DIMENSION_TEXTURE2DARRAY, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    slice_view.Texture2DArray = {0, 1, 1, 1, 0, 0};
    for (int i = 0; i < 5; i++) device->CreateShaderResourceView(stack, &slice_view, cpu(40 + i));
    D3D12_UNORDERED_ACCESS_VIEW_DESC slice_out = {DXGI_FORMAT_R32_FLOAT, D3D12_UAV_DIMENSION_TEXTURE2DARRAY};
    slice_out.Texture2DArray = {0, 1, 1, 0};
    Resource painted = texture(8, 4, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, 1, 2);
    device->CreateUnorderedAccessView(painted, nullptr, &slice_out, cpu(45));
    D3D12_DESCRIPTOR_RANGE slice_ranges[] = {
        {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 5, 0, 4, 0}, {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 4, 5},
    };
    D3D12_STATIC_SAMPLER_DESC nearest = {D3D12_FILTER_MIN_MAG_MIP_POINT};
    nearest.AddressU = nearest.AddressV = nearest.AddressW = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    nearest.RegisterSpace = 4;
    RootSignature with_slices = root({table(slice_ranges, 2), numbers(0, 8), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 1, 4)}, &nearest);
    Pipeline sees = compute(with_slices, "cs_slices" + version);
    Resource seen = storage(32);
    run([&](auto *list) {
        list->SetComputeRootSignature(with_slices);
        list->SetPipelineState(sees);
        list->SetComputeRootDescriptorTable(0, gpu(40));
        list->SetComputeRoot32BitConstant(1, 1, 4);
        list->SetComputeRootUnorderedAccessView(2, seen->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    auto sv = read(seen);
    CHECK(sv[0] == 53 && sv[1] == 53 && sv[2] == 53 && sv[3] == 53 && sv[4] == 53);
    CHECK(read_texture(painted, 1)[3 * 8 + 6] == bits(99.0f));

    // --- More textures that a shader reads and writes than Metal takes as arguments ---
    D3D12_DESCRIPTOR_RANGE many_range = {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 13, 0, 3, 0};
    RootSignature with_many = root({table(&many_range, 1)});
    Pipeline changes = compute(with_many, "cs_many" + version);
    Resource many[13];
    for (int i = 0; i < 13; i++) {
        Resource r = texture(4, 1, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        device->CreateUnorderedAccessView(r, nullptr, nullptr, cpu(40 + i));
        std::swap(many[i].p, r.p);
    }
    run([&](auto *list) {
        for (int i = 0; i < 13; i++) {
            uint32_t start[4] = {i + 1u};
            list->ClearUnorderedAccessViewUint(gpu(40 + i), cpu(40 + i), many[i], start, 0, nullptr);
        }
        D3D12_RESOURCE_BARRIER barrier = {D3D12_RESOURCE_BARRIER_TYPE_UAV};
        list->ResourceBarrier(1, &barrier);
        list->SetComputeRootSignature(with_many);
        list->SetPipelineState(changes);
        list->SetComputeRootDescriptorTable(0, gpu(40));
        list->Dispatch(1, 1, 1);
    });
    uint32_t added = 0;
    for (uint32_t i = 0; i < 12; i++) {
        added += i + 1;
        auto t = read_texture(many[i]);
        CHECK(t[0] == added * 2 + i && t[3] == added * 2 + i);
    }
    CHECK(read_texture(many[12])[0] == 13 + 4 * added);

    // --- Choosing textures with a calculated number ---
    Resource pictures[5];
    for (int i = 0; i < 5; i++) {
        Resource r = texel(1 << i, 50 + i);
        std::swap(pictures[i].p, r.p);
    }
    std::string vs = file("vs_corners" + version), ps = file("ps_loop" + version);
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, UINT_MAX, 0, 1, 0};
    D3D12_STATIC_SAMPLER_DESC sampler = {D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_WRAP, D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                                         D3D12_TEXTURE_ADDRESS_MODE_WRAP};
    sampler.MaxLOD = 100, sampler.ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER;
    RootSignature drawing = root({numbers(0, 8), table(&range, 1)}, &sampler);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {drawing, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    auto draw = [&](uint32_t count) {
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {}, factor[4] = {1, 1, 1, 1};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(drawing);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 4, factor, 0);
            list->SetGraphicsRoot32BitConstant(0, count, 4);
            list->SetGraphicsRootDescriptorTable(1, gpu(50));
            list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
            D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
            D3D12_RECT rect = {0, 0, 4, 4};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            list->DrawInstanced(4, 1, 0, 0);
        });
        auto all = read_texture(target);
        // In the lower left and the upper right triangle.
        return std::pair<float, float>(*(float *)&all[4 * 12], *(float *)&all[4 * 3]);
    };
    CHECK((draw(3) == std::pair<float, float>(2 + 4, 2 + 8)));
    CHECK((draw(1) == std::pair<float, float>(2, 2))); // a case of the switch

    // --- Choosing from the whole heap ---
    if (version.empty()) return;
    D3D12_ROOT_PARAMETER first = numbers(1, 1);
    D3D12_ROOT_SIGNATURE_DESC sd = {1, &first, 0, nullptr, (D3D12_ROOT_SIGNATURE_FLAGS)0x400}; // CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
    Ptr<ID3DBlob> blob;
    RootSignature direct;
    CHECK(D3D12SerializeRootSignature(&sd, D3D_ROOT_SIGNATURE_VERSION_1, &blob, nullptr) == S_OK);
    CHECK(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), OUT(direct)) == S_OK);
    Pipeline choice = compute(direct, "cs_heap" + version);
    Resource out = storage(64);
    D3D12_UNORDERED_ACCESS_VIEW_DESC ud = {DXGI_FORMAT_UNKNOWN, D3D12_UAV_DIMENSION_BUFFER};
    ud.Buffer = {0, 16, 4, 0, D3D12_BUFFER_UAV_FLAG_NONE};
    device->CreateUnorderedAccessView(out, nullptr, &ud, cpu(49));
    run([&](auto *list) {
        // The second texture is drawn to right before, which nothing tells to Metal.
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
        float color[4] = {77};
        list->ClearRenderTargetView(rt, color, 0, nullptr);
        device->CreateShaderResourceView(target, nullptr, cpu(51));
        list->SetComputeRootSignature(direct);
        list->SetPipelineState(choice);
        list->SetComputeRoot32BitConstant(0, 49, 0);
        list->Dispatch(4, 1, 1);
    });
    v = read(out);
    CHECK(v[0] == 101 && v[1] == 177 && v[2] == 104 && v[3] == 108);

    // --- Atomic functions with 64 bits ---
    D3D12_FEATURE_DATA_D3D12_OPTIONS9 typed;
    D3D12_FEATURE_DATA_D3D12_OPTIONS11 from_heap;
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS9, &typed, sizeof(typed)) == S_OK);
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS11, &from_heap, sizeof(from_heap)) == S_OK);
    CHECK(typed.AtomicInt64OnTypedResourceSupported == from_heap.AtomicInt64OnDescriptorHeapResourceSupported);
    if (!from_heap.AtomicInt64OnDescriptorHeapResourceSupported) return;
    D3D12_DESCRIPTOR_RANGE picture_range = {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 2, 0};
    D3D12_ROOT_PARAMETER best = address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), raw_best = address(D3D12_ROOT_PARAMETER_TYPE_UAV, 1);
    best.Descriptor.RegisterSpace = raw_best.Descriptor.RegisterSpace = 1;
    RootSignature bound = root({best, raw_best, table(&picture_range, 1)});
    Pipeline with_registers = compute(bound, "cs_long" + version), out_of_heap = compute(direct, "cs_longheap" + version),
             copying = compute(bound, "cs_longcopy" + version);
    for (int i = 0; i < 2; i++) {
        uint32_t start_with[16] = {0, 0, ~0u, ~0u};
        Resource begin = upload(start_with, sizeof(start_with)), best_of = storage(64);
        Resource picture = texture(2, 2, i ? DXGI_FORMAT_R32G32_TYPELESS : DXGI_FORMAT_R32G32_UINT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        D3D12_UNORDERED_ACCESS_VIEW_DESC numbers_view = {DXGI_FORMAT_UNKNOWN, D3D12_UAV_DIMENSION_BUFFER};
        D3D12_UNORDERED_ACCESS_VIEW_DESC raw_view = {DXGI_FORMAT_R32_TYPELESS, D3D12_UAV_DIMENSION_BUFFER};
        D3D12_UNORDERED_ACCESS_VIEW_DESC picture_view = {DXGI_FORMAT_R32G32_UINT, D3D12_UAV_DIMENSION_TEXTURE2D};
        numbers_view.Buffer = {0, 8, 8, 0, D3D12_BUFFER_UAV_FLAG_NONE};
        raw_view.Buffer = {0, 16, 0, 0, D3D12_BUFFER_UAV_FLAG_RAW};
        device->CreateUnorderedAccessView(best_of, nullptr, &numbers_view, cpu(49));
        device->CreateUnorderedAccessView(best_of, nullptr, &raw_view, cpu(50));
        device->CreateUnorderedAccessView(picture, nullptr, &picture_view, cpu(51));
        auto go = [&](bool uses_heap, ID3D12PipelineState *with, UINT threads) {
            run([&](auto *list) {
                if (uses_heap) {
                    list->SetComputeRootSignature(direct);
                    list->SetComputeRoot32BitConstant(0, 49, 0);
                } else {
                    list->SetComputeRootSignature(bound);
                    list->SetComputeRootUnorderedAccessView(0, best_of->GetGPUVirtualAddress());
                    list->SetComputeRootUnorderedAccessView(1, best_of->GetGPUVirtualAddress());
                    list->SetComputeRootDescriptorTable(2, gpu(51));
                }
                list->SetPipelineState(with);
                list->Dispatch(threads, 1, 1);
            });
        };
        for (bool uses_heap : {false, true}) {
            run([&](auto *list) {
                uint32_t zero[4] = {};
                list->ClearUnorderedAccessViewUint(gpu(51), cpu(51), picture, zero, 0, nullptr);
                list->CopyBufferRegion(best_of, 0, begin, 0, 64);
            });
            go(uses_heap, uses_heap ? out_of_heap : with_registers, 1);
            // The lower half comes first.
            v = read(best_of);
            CHECK(v[0] == 100 && v[1] == 8 && v[2] == 93 && v[3] == 1 && v[6] == 100 && v[7] == 8);
            v = read_texture(picture);
            CHECK((v == std::vector<uint32_t>{100, 4, 96, 4, 100, 8, 96, 8}));
        }
        go(false, copying, 2);
        v = read_texture(picture);
        CHECK((v == std::vector<uint32_t>{100, 4, 96, 4, 105, 4, 101, 4}));
    }
}

/// One part of the description of a pipeline.
template <D3D12_PIPELINE_STATE_SUBOBJECT_TYPE KIND, typename T> struct alignas(8) Part {
    D3D12_PIPELINE_STATE_SUBOBJECT_TYPE kind = KIND;
    T value;
};
/// Depth bounds, the less usual ways of resolving, heaps in memory of the program, and copies between buffers with rows.
static void rarer() {
    Shader v{VERTEX, {{"POSITION", 0, 0, 3, 0, 0xf0f}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(103, {to(OUTPUT, 0)}, {1}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.constants(0, 1).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), cb(0, 0)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    RootSignature signature = root({numbers(0, 4)});
    D3D12_INPUT_ELEMENT_DESC element = {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0};
    Ptr<ID3D12Device2> second;
    CHECK(device->QueryInterface(OUT(second)) == S_OK);
    auto pipeline = [&](UINT samples, UINT mask, bool has_bounds, bool has_pixels = true) {
        struct {
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, ID3D12RootSignature *> root;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D12_SHADER_BYTECODE> vs;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_SHADER_BYTECODE> ps;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_INPUT_LAYOUT, D3D12_INPUT_LAYOUT_DESC> input;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, D3D12_RASTERIZER_DESC> raster;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL1, D3D12_DEPTH_STENCIL_DESC1> depth;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL_FORMAT, DXGI_FORMAT> depth_format;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, D3D12_RT_FORMAT_ARRAY> formats;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, DXGI_SAMPLE_DESC> samples;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_MASK, UINT> mask;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY, D3D12_PRIMITIVE_TOPOLOGY_TYPE> topology;
        } all = {};
        all.root.value = signature, all.vs.value = {vs.data(), vs.size()};
        if (has_pixels) all.ps.value = {ps.data(), ps.size()};
        all.input.value = {&element, 1};
        all.raster.value.FillMode = D3D12_FILL_MODE_SOLID, all.raster.value.CullMode = D3D12_CULL_MODE_NONE;
        all.depth.value.DepthEnable = TRUE, all.depth.value.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ALL;
        all.depth.value.DepthFunc = D3D12_COMPARISON_FUNC_ALWAYS, all.depth.value.DepthBoundsTestEnable = has_bounds;
        all.depth_format.value = DXGI_FORMAT_D32_FLOAT;
        all.formats.value.NumRenderTargets = 1, all.formats.value.RTFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT;
        all.samples.value.Count = samples, all.mask.value = mask, all.topology.value = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
        D3D12_PIPELINE_STATE_STREAM_DESC stream = {sizeof(all), &all};
        Pipeline made;
        CHECK(second->CreatePipelineState(&stream, OUT(made)) == S_OK);
        return made;
    };
    float corners[3][4] = {{-1, 1, 0.75f, 1}, {3, 1, 0.75f, 1}, {-1, -3, 0.75f, 1}};
    Resource vertex = upload(corners, sizeof(corners));
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1), dsv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    auto draw = [&](auto *list, ID3D12PipelineState *with, float red) {
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv), ds = start(dsv);
        list->OMSetRenderTargets(1, &rt, FALSE, &ds);
        list->SetGraphicsRootSignature(signature), list->SetPipelineState(with);
        float color[4] = {red, 0, 0, 1};
        list->SetGraphicsRoot32BitConstants(0, 4, color, 0);
        D3D12_VERTEX_BUFFER_VIEW vb = {vertex->GetGPUVirtualAddress(), sizeof(corners), 16};
        list->IASetVertexBuffers(0, 1, &vb), list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT rect = {0, 0, 4, 4};
        list->RSSetViewports(1, &viewport), list->RSSetScissorRects(1, &rect);
        list->DrawInstanced(3, 1, 0, 0);
    };
    float black[4] = {}, two[4] = {2, 2, 2, 2};

    // --- Depth bounds ---
    D3D12_FEATURE_DATA_D3D12_OPTIONS2 options;
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS2, &options, sizeof(options)) == S_OK);
    if (options.DepthBoundsTestSupported) {
        Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
        Resource depth = texture(4, 4, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        device->CreateRenderTargetView(target, nullptr, start(rtv)), device->CreateDepthStencilView(depth, nullptr, start(dsv));
        Pipeline bounded = pipeline(1, ~0u, true), free = pipeline(1, ~0u, false);
        for (bool uses_bounds : {true, false}) {
            run([&](auto *list) {
                Ptr<ID3D12GraphicsCommandList1> newer;
                CHECK(list->QueryInterface(OUT(newer)) == S_OK);
                D3D12_RECT left = {0, 0, 2, 4};
                list->ClearRenderTargetView(start(rtv), black, 0, nullptr);
                list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.9f, 0, 0, nullptr);
                list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.3f, 0, 1, &left);
                newer->OMSetDepthBounds(0.2f, 0.5f);
                draw(list, uses_bounds ? bounded : free, 7);
            });
            auto t = read_texture(target);
            CHECK(t[0] == bits(7.0f) && t[3 * 4] == (uses_bounds ? 0 : bits(7.0f)));
        }
    }

    // --- Resolving the least and the greatest sample, and a part ---
    Resource mixed = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 4);
    Resource mixed_depth = texture(4, 4, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, 1, 1, 4);
    device->CreateRenderTargetView(mixed, nullptr, start(rtv)), device->CreateDepthStencilView(mixed_depth, nullptr, start(dsv));
    Pipeline one_sample = pipeline(4, 2, false), other_sample = pipeline(4, 8, false, false);
    const D3D12_RESOLVE_MODE MODES[] = {D3D12_RESOLVE_MODE_MIN, D3D12_RESOLVE_MODE_MAX, D3D12_RESOLVE_MODE_AVERAGE};
    const float COLORS[] = {2, 10, 4}, DEPTHS[] = {0.25f, 0.75f, 0.5f};
    for (int i = 0; i < 3; i++) {
        Resource color = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, i ? D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET : D3D12_RESOURCE_FLAG_NONE);
        Resource depth = texture(4, 4, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
        auto clear = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
        device->CreateDepthStencilView(depth, nullptr, start(clear));
        std::vector<float> zeros(4 * 256 / 4);
        Resource nothing = upload(zeros.data(), zeros.size() * 4);
        run([&](auto *list) {
            Ptr<ID3D12GraphicsCommandList1> newer;
            CHECK(list->QueryInterface(OUT(newer)) == S_OK);
            D3D12_TEXTURE_COPY_LOCATION a = {color, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {nothing, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
            b.PlacedFootprint = {0, {DXGI_FORMAT_R32G32B32A32_FLOAT, 4, 4, 1, 256}};
            list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
            list->ClearDepthStencilView(start(clear), D3D12_CLEAR_FLAG_DEPTH, 1, 0, 0, nullptr);
            list->ClearRenderTargetView(start(rtv), two, 0, nullptr);
            list->ClearDepthStencilView(start(dsv), D3D12_CLEAR_FLAG_DEPTH, 0.25f, 0, 0, nullptr);
            draw(list, one_sample, 10);
            draw(list, other_sample, 0); // only the depth, because there is no pixel shader
            D3D12_RECT part = {0, 0, 2, 2};
            newer->ResolveSubresourceRegion(color, 0, 1, 2, mixed, 0, &part, DXGI_FORMAT_R32G32B32A32_FLOAT, MODES[i]);
            newer->ResolveSubresourceRegion(depth, 0, 0, 0, mixed_depth, 0, nullptr, DXGI_FORMAT_R32_FLOAT, MODES[i]);
        });
        auto c = read_texture(color), d = read_texture(depth);
        CHECK(c[(2 * 4 + 1) * 4] == bits(COLORS[i]) && c[(3 * 4 + 2) * 4] == bits(COLORS[i]));
        CHECK(c[0] == 0 && c[(1 * 4 + 1) * 4] == 0 && c[(2 * 4 + 3) * 4] == 0);
        CHECK(d[0] == bits(DEPTHS[i]) && d[15] == bits(DEPTHS[i]));
    }

    // --- Clearing a part of whole numbers ---
    Resource whole = texture(4, 4, DXGI_FORMAT_R32_UINT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    device->CreateRenderTargetView(whole, nullptr, start(rtv));
    run([&](auto *list) {
        D3D12_RECT part = {1, 1, 3, 3};
        float nine[4] = {9};
        list->ClearRenderTargetView(start(rtv), two, 0, nullptr);
        list->ClearRenderTargetView(start(rtv), nine, 1, &part);
    });
    auto w = read_texture(whole);
    CHECK(w[0] == 2 && w[5] == 9 && w[15] == 2);

    // --- A heap in memory of the program ---
    Ptr<ID3D12Device3> third;
    CHECK(device->QueryInterface(OUT(third)) == S_OK);
    auto *own = (uint32_t *)VirtualAlloc(nullptr, 1 << 17, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    Ptr<ID3D12Heap> around;
    CHECK(third->OpenExistingHeapFromAddress(own + 100, OUT(around)) == E_INVALIDARG);
    CHECK(third->OpenExistingHeapFromAddress(own, OUT(around)) == S_OK);
    D3D12_HEAP_DESC hd;
    around->GetDesc(&hd);
    CHECK(hd.SizeInBytes == 1 << 17 && (hd.Flags & D3D12_HEAP_FLAG_SHARED_CROSS_ADAPTER));
    D3D12_RESOURCE_DESC bd = buffer_desc(1 << 16, D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER);
    Resource inside;
    CHECK(device->CreatePlacedResource(around, 1 << 16, &bd, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, OUT(inside)) == S_OK);
    uint32_t data[64 * 4];
    for (uint32_t i = 0; i < 64 * 4; i++) data[i] = i;
    Resource source = upload(data, sizeof(data));
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList2> newer;
        CHECK(list->QueryInterface(OUT(newer)) == S_OK);
        list->CopyBufferRegion(inside, 0, source, 4, 8);
        newer->AtomicCopyBufferUINT(inside, 8, source, 40, 0, nullptr, nullptr);
        newer->AtomicCopyBufferUINT64(inside, 16, source, 80, 0, nullptr, nullptr);
        // Two texels of two rows, from rows of 256 bytes to rows of 512.
        D3D12_TEXTURE_COPY_LOCATION a = {inside, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT}, b = {source, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.PlacedFootprint = {1024, {DXGI_FORMAT_R32_UINT, 8, 8, 1, 512}}, b.PlacedFootprint = {0, {DXGI_FORMAT_R32_UINT, 8, 4, 1, 256}};
        D3D12_BOX box = {3, 1, 0, 5, 3, 1};
        list->CopyTextureRegion(&a, 1, 2, 0, &b, &box);
    });
    uint32_t *there = own + (1 << 14), *rows = there + 256;
    CHECK(there[0] == 1 && there[1] == 2 && there[2] == 10 && there[4] == 20 && there[5] == 21);
    CHECK(rows[2 * 128] == 0 && rows[2 * 128 + 1] == 64 + 3 && rows[2 * 128 + 2] == 64 + 4 && rows[2 * 128 + 3] == 0);
    CHECK(rows[3 * 128 + 1] == 128 + 3 && rows[4 * 128 + 1] == 0);

    // --- A heap in a file mapping ---
    HANDLE mapping = CreateFileMappingA(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, 1 << 16, nullptr);
    auto *view = (uint32_t *)MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, 0);
    Ptr<ID3D12Heap> mapped;
    Resource in_file;
    CHECK(third->OpenExistingHeapFromFileMapping(mapping, OUT(mapped)) == S_OK);
    CHECK(device->CreatePlacedResource(mapped, 0, &bd, D3D12_RESOURCE_STATE_COPY_DEST, nullptr, OUT(in_file)) == S_OK);
    run([&](auto *list) { list->CopyBufferRegion(in_file, 0, source, 4, 8); });
    CHECK(view[0] == 1 && view[1] == 2);

    // --- A texture that the program writes itself ---
    D3D12_HEAP_PROPERTIES own_heap = {D3D12_HEAP_TYPE_CUSTOM, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_MEMORY_POOL_L0};
    D3D12_RESOURCE_DESC own_desc = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 8, 8, 1, 2, DXGI_FORMAT_R32_UINT, {1, 0}};
    Resource direct;
    CHECK(device->CreateCommittedResource(&own_heap, D3D12_HEAP_FLAG_NONE, &own_desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(direct)) == S_OK);
    D3D12_BOX middle = {1, 1, 0, 3, 3, 1};
    CHECK(direct->WriteToSubresource(1, nullptr, data, 64, 0) == S_OK);
    CHECK(direct->WriteToSubresource(1, &middle, data + 100, 40, 0) == S_OK);
    uint32_t texels[4 * 4] = {};
    CHECK(direct->ReadFromSubresource(texels, 16, 0, 1, nullptr) == S_OK);
    CHECK(texels[0] == 0 && texels[4] == 16 && texels[5] == 100 && texels[6] == 101 && texels[9] == 110 && texels[15] == 51);
    CHECK(read_texture(direct, 1)[5] == 100);
    CHECK(whole->WriteToSubresource(0, nullptr, data, 64, 0) == E_INVALIDARG);
}

/// What the newer interfaces add.
static void newer() {
    Ptr<ID3D12Device10> d;
    CHECK(device->QueryInterface(OUT(d)) == S_OK);

    // --- Resources ---
    D3D12_RESOURCE_DESC1 descs[2] = {{D3D12_RESOURCE_DIMENSION_BUFFER, 0, 100, 1, 1, 1, DXGI_FORMAT_UNKNOWN, {1, 0}, D3D12_TEXTURE_LAYOUT_ROW_MAJOR},
                                     {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 256, 256, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}}};
    D3D12_RESOURCE_ALLOCATION_INFO all;
    D3D12_RESOURCE_ALLOCATION_INFO1 each[2];
    d->GetResourceAllocationInfo2(&all, 0, 2, descs, each);
    // How much a texture needs beyond its texels depends on the graphics card.
    CHECK(all.SizeInBytes == 65536 + each[1].SizeInBytes && each[1].Offset == 65536);
    CHECK(each[1].SizeInBytes >= 4 * 65536 && each[1].SizeInBytes % 65536 == 0);
    D3D12_HEAP_PROPERTIES properties = {D3D12_HEAP_TYPE_DEFAULT};
    Ptr<ID3D12Resource2> made;
    CHECK(d->CreateCommittedResource3(&properties, D3D12_HEAP_FLAG_NONE, &descs[1], D3D12_BARRIER_LAYOUT_COMMON, nullptr, nullptr, 0,
                                      nullptr, OUT(made)) == S_OK);
    D3D12_RESOURCE_DESC1 again;
    made->GetDesc1(&again);
    CHECK(again.Width == 256 && again.Format == DXGI_FORMAT_R8G8B8A8_UNORM && again.SamplerFeedbackMipRegion.Width == 0);

    // --- Several fences ---
    Ptr<ID3D12Fence> fences[2];
    for (auto &f : fences) CHECK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, OUT(f)) == S_OK);
    ID3D12Fence *both[] = {fences[0], fences[1]};
    UINT64 values[] = {1, 2};
    HANDLE any = CreateEventA(NULL, TRUE, FALSE, NULL), every = CreateEventA(NULL, TRUE, FALSE, NULL);
    CHECK(d->SetEventOnMultipleFenceCompletion(both, values, 2, D3D12_MULTIPLE_FENCE_WAIT_FLAG_ANY, any) == S_OK);
    CHECK(d->SetEventOnMultipleFenceCompletion(both, values, 2, D3D12_MULTIPLE_FENCE_WAIT_FLAG_ALL, every) == S_OK);
    CHECK(WaitForSingleObject(any, 20) == WAIT_TIMEOUT);
    CHECK(d->EnqueueMakeResident(D3D12_RESIDENCY_FLAG_NONE, 0, nullptr, fences[1], 2) == S_OK);
    CHECK(WaitForSingleObject(any, 1000) == WAIT_OBJECT_0 && WaitForSingleObject(every, 20) == WAIT_TIMEOUT);
    fences[0]->Signal(1);
    CHECK(WaitForSingleObject(every, 1000) == WAIT_OBJECT_0);
    CloseHandle(any), CloseHandle(every);

    // --- A pipeline in parts, whose other parts have their usual meaning ---
    std::string vs = file("vs_corners"), ps = file("ps_loop");
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, UINT_MAX, 0, 1, 0};
    D3D12_STATIC_SAMPLER_DESC sampler = {D3D12_FILTER_MIN_MAG_MIP_POINT};
    sampler.AddressU = sampler.AddressV = sampler.AddressW = D3D12_TEXTURE_ADDRESS_MODE_WRAP;
    sampler.ComparisonFunc = D3D12_COMPARISON_FUNC_NEVER;
    RootSignature signature = root({numbers(0, 8), table(&range, 1)}, &sampler);
    D3D12_RASTERIZER_DESC raster = {D3D12_FILL_MODE_SOLID, D3D12_CULL_MODE_NONE};
    D3D12_RT_FORMAT_ARRAY formats = {{DXGI_FORMAT_R32G32B32A32_FLOAT}, 1};
    struct {
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, ID3D12RootSignature *> root;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_VS, D3D12_SHADER_BYTECODE> vs;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_SHADER_BYTECODE> ps;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, D3D12_RASTERIZER_DESC> raster;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, D3D12_RT_FORMAT_ARRAY> formats;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_SAMPLE_DESC, DXGI_SAMPLE_DESC> samples;
    } parts;
    parts.root.value = signature, parts.vs.value = {vs.data(), vs.size()}, parts.ps.value = {ps.data(), ps.size()};
    parts.raster.value = raster, parts.formats.value = formats, parts.samples.value = {4, 0};
    D3D12_PIPELINE_STATE_STREAM_DESC stream = {sizeof(parts), &parts};
    Pipeline pipeline;
    CHECK(d->CreatePipelineState(&stream, OUT(pipeline)) == S_OK);
    stream.SizeInBytes = 20;
    Pipeline none;
    CHECK(d->CreatePipelineState(&stream, OUT(none)) == E_INVALIDARG && !none.p);

    // --- A render pass that clears before and resolves after, and new barriers ---
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 4);
    Resource result = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    Ptr<ID3D12CommandAllocator> allocator;
    Ptr<ID3D12GraphicsCommandList7> list;
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, OUT(allocator)) == S_OK);
    CHECK(d->CreateCommandList1(0, D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_FLAG_NONE, OUT(list)) == S_OK);
    CHECK(list->Close() == E_FAIL); // it starts closed
    CHECK(list->Reset(allocator, pipeline) == S_OK);
    D3D12_RENDER_PASS_ENDING_ACCESS_RESOLVE_SUBRESOURCE_PARAMETERS part = {0, 0, 0, 0, {0, 0, 4, 4}};
    D3D12_RENDER_PASS_RENDER_TARGET_DESC pass = {start(rtv)};
    pass.BeginningAccess.Type = D3D12_RENDER_PASS_BEGINNING_ACCESS_TYPE_CLEAR;
    pass.BeginningAccess.Clear.ClearValue.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    pass.BeginningAccess.Clear.ClearValue.Color[0] = 5;
    pass.EndingAccess.Type = D3D12_RENDER_PASS_ENDING_ACCESS_TYPE_RESOLVE;
    pass.EndingAccess.Resolve = {target, result, 1, &part, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOLVE_MODE_AVERAGE, TRUE};
    list->BeginRenderPass(1, &pass, nullptr, D3D12_RENDER_PASS_FLAG_NONE);
    list->SetDescriptorHeaps(1, &visible);
    list->SetGraphicsRootSignature(signature);
    list->SetGraphicsRoot32BitConstant(0, 1, 4);
    list->SetGraphicsRootDescriptorTable(1, gpu(50));
    list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
    D3D12_RECT rect = {0, 0, 4, 4};
    list->RSSetViewports(1, &viewport);
    list->RSSetScissorRects(1, &rect);
    list->DrawInstanced(3, 1, 0, 0);
    list->EndRenderPass();
    D3D12_TEXTURE_BARRIER barrier = {D3D12_BARRIER_SYNC_RESOLVE, D3D12_BARRIER_SYNC_COPY, D3D12_BARRIER_ACCESS_RESOLVE_DEST,
                                     D3D12_BARRIER_ACCESS_COPY_SOURCE, D3D12_BARRIER_LAYOUT_RESOLVE_DEST, D3D12_BARRIER_LAYOUT_COPY_SOURCE, result};
    D3D12_GLOBAL_BARRIER global = {D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_ALL};
    D3D12_BARRIER_GROUP groups[2] = {{D3D12_BARRIER_TYPE_GLOBAL, 1}, {D3D12_BARRIER_TYPE_TEXTURE, 1}};
    groups[0].pGlobalBarriers = &global, groups[1].pTextureBarriers = &barrier;
    list->Barrier(2, groups);
    CHECK(list->Close() == S_OK);
    ID3D12CommandList *lists[] = {list};
    queue->ExecuteCommandLists(1, lists);
    wait_for(queue);
    auto t = read_texture(result);
    // The triangle covers the lower left half, and four samples on the edge are mixed.
    float inside = *(float *)&t[4 * 12], outside = *(float *)&t[4 * 3], edge = *(float *)&t[0];
    CHECK(inside == 2 && outside == 5 && edge > 2 && edge < 5);
}

/// Vertices with numbers of 10 and 2 bits, which Metal does not know.
static void packed_vertices(const std::string &vs, const std::string &ps, const float (&wanted)[4]) {
    struct { float place[4]; uint32_t parts; } vertices[3];
    float places[3][4] = {{-1, 1, 0, 1}, {3, 1, 0, 1}, {-1, -3, 0, 1}};
    for (int i = 0; i < 3; i++) memcpy(vertices[i].place, places[i], 16), vertices[i].parts = 1023 | 5 << 10 | 700 << 20 | 2u << 30;
    Resource buffer = upload(vertices, sizeof(vertices));
    RootSignature signature = root({numbers(3, 2)});
    D3D12_INPUT_ELEMENT_DESC elements[] = {{"PLACE", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0},
                                           {"PARTS", 0, DXGI_FORMAT_R10G10B10A2_UINT, 0, D3D12_APPEND_ALIGNED_ELEMENT}};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.InputLayout = {elements, 2};
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    Resource target = texture(4, 4, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    run([&](auto *list) {
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
        list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        D3D12_VERTEX_BUFFER_VIEW vb = {buffer->GetGPUVirtualAddress(), sizeof(vertices), sizeof(vertices[0])};
        list->IASetVertexBuffers(0, 1, &vb);
        D3D12_VIEWPORT viewport = {0, 0, 4, 4, 0, 1};
        D3D12_RECT rect = {0, 0, 4, 4};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!memcmp(read_texture(target).data(), wanted, 16));
}
static void packed_vertices() {
    Shader v{VERTEX, {{"PLACE", 0, 0, 3, 0, 0xf0f}, {"PARTS", 0, 0, 1, 1, 0xf0f}}, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(86, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 1)}).op(RET);
    packed_vertices(v.build(), p.build(), {1023, 5, 700, 2});
}

/// Patches, which hull and domain shaders divide into triangles.
static void tessellation(const std::string &version) {
    // Index 0 of both buffers must not be read. Two triangles are followed by a square.
    float places[11][3] = {{9, 9, 9}, {-1, -1, 0.5}, {-1, 1, 0.5}, {1, -1, 0.5}, {1, 1, 0.5}, {1, -1, 0.5}, {-1, 1, 0.5},
                           {-1, 1, 0.5}, {1, 1, 0.5}, {-1, -1, 0.5}, {1, -1, 0.5}};
    uint16_t indices[8] = {9, 0, 1, 2, 3, 4, 5};
    Resource vertices = upload(places, sizeof(places)), index_buffer = upload(indices, sizeof(indices));
    RootSignature signature = root({numbers(3, 2)});
    D3D12_INPUT_ELEMENT_DESC element = {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT};
    std::string vs = file("vs_patch" + version), ps = file("ps_color" + version);
    auto make = [&](const char *hull, const char *domain, D3D12_CULL_MODE cull) {
        std::string hs = file(hull + version), ds = file(domain + version);
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}, {ds.data(), ds.size()}, {hs.data(), hs.size()}};
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = cull;
        d.InputLayout = {&element, 1};
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH;
        d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
        Pipeline p;
        CHECK(device->CreateGraphicsPipelineState(&d, OUT(p)) == S_OK);
        return p;
    };
    Pipeline triangles = make("hs_triangle", "ds_triangle", D3D12_CULL_MODE_BACK), quads = make("hs_quad", "ds_quad", D3D12_CULL_MODE_NONE);
    Resource target = texture(8, 8, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    std::vector<uint32_t> pixels;
    auto draw = [&](ID3D12PipelineState *pipeline, UINT corners, float edge, float inside, const std::function<void(ID3D12GraphicsCommandList *)> &how) {
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {}, factors[2] = {edge, inside};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 2, factors, 0);
            list->IASetPrimitiveTopology((D3D_PRIMITIVE_TOPOLOGY)(D3D_PRIMITIVE_TOPOLOGY_1_CONTROL_POINT_PATCHLIST + corners - 1));
            D3D12_VERTEX_BUFFER_VIEW vb = {vertices->GetGPUVirtualAddress(), sizeof(places), 12};
            D3D12_INDEX_BUFFER_VIEW ib = {index_buffer->GetGPUVirtualAddress(), sizeof(indices), DXGI_FORMAT_R16_UINT};
            list->IASetVertexBuffers(0, 1, &vb);
            list->IASetIndexBuffer(&ib);
            D3D12_VIEWPORT viewport = {0, 0, 8, 8, 0, 1};
            D3D12_RECT rect = {0, 0, 8, 8};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            how(list);
        });
        pixels = read_texture(target);
    };
    auto is = [&](UINT x, UINT y, float r, float g, float b) {
        const float *p = (float *)&pixels[(y * 8 + x) * 4];
        auto same = [](float a, float b) { return a - b < 0.001f && b - a < 0.001f; };
        return same(p[0], r) && same(p[1], g) && same(p[2], b);
    };

    // The colors tell which vertices, points and patches the shaders have seen.
    draw(triangles, 3, 4, 3, [](auto *list) { list->DrawIndexedInstanced(6, 1, 1, 1, 0); });
    CHECK(is(1, 6, 22, 1, 0) && is(3, 5, 22, 1, 0) && is(6, 1, 155, 4, 1) && is(5, 3, 155, 4, 1));
    // The second instance is higher.
    draw(triangles, 3, 1, 1, [](auto *list) { list->DrawIndexedInstanced(3, 1, 1, 1, 0); });
    CHECK(is(1, 6, 22, 1, 0) && is(2, 1, 0, 0, 0));
    draw(triangles, 3, 1, 1, [](auto *list) { list->DrawIndexedInstanced(3, 2, 1, 1, 0); });
    CHECK(is(1, 6, 22, 1, 0) && is(2, 1, 22, 1, 0));
    // Nothing is left of a patch with a factor of 0, or of one that shows its back.
    draw(triangles, 3, 0, 1, [](auto *list) { list->DrawIndexedInstanced(6, 1, 1, 1, 0); });
    CHECK(is(1, 6, 0, 0, 0));
    draw(triangles, 3, 2, 2, [](auto *list) { list->DrawInstanced(3, 1, 2, 0); });
    CHECK(is(6, 1, 0, 0, 0) && is(1, 1, 0, 0, 0) && is(6, 6, 0, 0, 0));
    draw(quads, 4, 4.5, 2.5, [](auto *list) { list->DrawInstanced(4, 1, 7, 0); });
    CHECK(is(6, 2, 0.8125, 0.3125, 4.5) && is(0, 7, 0.0625, 0.9375, 4.5) && is(3, 3, 0.4375, 0.4375, 4.5));
    // Its triangles are counter-clockwise where u goes to the right and v goes down, as it is here.
    draw(make("hs_quad", "ds_quad", D3D12_CULL_MODE_BACK), 4, 1, 1, [](auto *list) { list->DrawInstanced(4, 1, 7, 0); });
    CHECK(is(6, 2, 0, 0, 0) && is(0, 7, 0, 0, 0));
    draw(make("hs_quad", "ds_quad", D3D12_CULL_MODE_FRONT), 4, 1, 1, [](auto *list) { list->DrawInstanced(4, 1, 7, 0); });
    CHECK(is(6, 2, 0.8125, 0.3125, 1) && is(0, 7, 0.0625, 0.9375, 1));

    // The vertices that model 6 tessellation makes also go to stream output buffers.
    std::string quad_hs = file("hs_quad" + version), quad_ds = file("ds_quad" + version);
    D3D12_SO_DECLARATION_ENTRY stream_entries[] = {
        {0, "SV_Position", 0, 0, 4, 0},
        {0, "COLOR", 0, 0, 3, 0},
    };
    UINT stream_strides[] = {32};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC stream_desc = {
        signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}, {quad_ds.data(), quad_ds.size()},
        {quad_hs.data(), quad_hs.size()},
    };
    stream_desc.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, stream_desc.SampleMask = ~0u;
    stream_desc.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, stream_desc.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    stream_desc.InputLayout = {&element, 1}, stream_desc.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH;
    stream_desc.NumRenderTargets = 1, stream_desc.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, stream_desc.SampleDesc.Count = 1;
    stream_desc.StreamOutput = {stream_entries, 2, stream_strides, 1, 0};
    Pipeline streamed;
    CHECK(device->CreateGraphicsPipelineState(&stream_desc, OUT(streamed)) == S_OK);
    Resource vertices_out = storage(4096), filled = storage(4);
    uint32_t zero[1] = {};
    Resource zero_buffer = upload(zero, sizeof(zero));
    run([&](auto *list) {
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
        float black[4] = {}, factors[2] = {2, 2};
        list->ClearRenderTargetView(rt, black, 0, nullptr);
        list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(streamed);
        list->SetGraphicsRoot32BitConstants(0, 2, factors, 0);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST);
        D3D12_VERTEX_BUFFER_VIEW vb = {vertices->GetGPUVirtualAddress(), sizeof(places), 12};
        list->IASetVertexBuffers(0, 1, &vb);
        D3D12_VIEWPORT viewport = {0, 0, 8, 8, 0, 1};
        D3D12_RECT rect = {0, 0, 8, 8};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->CopyBufferRegion(filled, 0, zero_buffer, 0, 4);
        D3D12_STREAM_OUTPUT_BUFFER_VIEW view = {
            vertices_out->GetGPUVirtualAddress(), 4096, filled->GetGPUVirtualAddress(),
        };
        list->SOSetTargets(0, 1, &view);
        list->DrawInstanced(4, 1, 7, 0);
    });
    auto stored = read(vertices_out);
    uint32_t count = read(filled)[0];
    CHECK(count == 54 * 32);
    for (UINT i = 0; i < 54; i++) {
        const float *v = (const float *)&stored[i * 8];
        CHECK(v[0] >= -1.01f && v[0] <= 1.01f && v[1] >= -1.01f && v[1] <= 1.01f);
        CHECK(v[4] >= -0.01f && v[4] <= 1.01f && v[5] >= -0.01f && v[5] <= 1.01f);
        CHECK(v[6] > 1.99f && v[6] < 2.01f);
    }
    pixels = read_texture(target);
    bool drawn_again = false;
    for (int i = 0; i < 64; i++) drawn_again |= pixels[i * 4 + 3] != 0;
    CHECK(drawn_again);

    // The same tessellation can make points, which are drawn with a shader made for them.
    Pipeline points = make("hs_point", "ds_point", D3D12_CULL_MODE_NONE);
    draw(points, 3, 2, 2, [](auto *list) { list->DrawInstanced(3, 1, 2, 0); });
    bool drew_points = false;
    for (int i = 0; i < 64; i++) drew_points |= pixels[i * 4 + 3] != 0;
    CHECK(drew_points);

    Pipeline line_patch = make("hs_line", "ds_line", D3D12_CULL_MODE_NONE);
    draw(line_patch, 2, 2, 2, [](auto *list) { list->DrawInstanced(2, 1, 2, 0); });
    bool drew_line = false;
    for (int i = 0; i < 64; i++) drew_line |= pixels[i * 4 + 3] != 0;
    CHECK(drew_line);
}

/// Shaders that make their triangles themselves.
static void meshes(const std::string &version) {
    RootSignature signature = root({numbers(3, 2)});
    D3D12_RT_FORMAT_ARRAY formats = {{DXGI_FORMAT_R32G32B32A32_FLOAT}, 1};
    Ptr<ID3D12Device2> newer;
    CHECK(device->QueryInterface(OUT(newer)) == S_OK);
    auto make = [&](const std::string &as, const char *mesh, const char *pixel, D3D12_CULL_MODE cull) {
        std::string ms = file(mesh + version), ps = file(pixel + version);
        struct {
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, ID3D12RootSignature *> root;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS, D3D12_SHADER_BYTECODE> as;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, D3D12_SHADER_BYTECODE> ms;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, D3D12_SHADER_BYTECODE> ps;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, D3D12_RASTERIZER_DESC> raster;
            Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS, D3D12_RT_FORMAT_ARRAY> formats;
        } parts;
        parts.root.value = signature, parts.formats.value = formats, parts.raster.value = {D3D12_FILL_MODE_SOLID, cull};
        parts.as.value = {as.data(), as.size()}, parts.ms.value = {ms.data(), ms.size()}, parts.ps.value = {ps.data(), ps.size()};
        D3D12_PIPELINE_STATE_STREAM_DESC stream = {sizeof(parts), &parts};
        Pipeline p;
        CHECK(newer->CreatePipelineState(&stream, OUT(p)) == S_OK);
        return p;
    };
    Resource target = texture(8, 8, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    std::vector<uint32_t> pixels;
    auto draw = [&](ID3D12PipelineState *pipeline, float first, float second, const std::function<void(ID3D12GraphicsCommandList6 *)> &how) {
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {}, factors[2] = {first, second};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 2, factors, 0);
            D3D12_VIEWPORT viewport = {0, 0, 8, 8, 0, 1};
            D3D12_RECT rect = {0, 0, 8, 8};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            Ptr<ID3D12GraphicsCommandList6> list6;
            CHECK(list->QueryInterface(OUT(list6)) == S_OK);
            how(list6);
        });
        pixels = read_texture(target);
    };
    auto is = [&](UINT x, UINT y, float r, float g, float b, float a) {
        const float *p = (float *)&pixels[(y * 8 + x) * 4];
        auto same = [](float a, float b) { return a - b < 0.001f && b - a < 0.001f; };
        return same(p[0], r) && same(p[1], g) && same(p[2], b) && same(p[3], a);
    };

    // The first shader decides how many squares there are. One of their triangles is hidden.
    Pipeline squares = make(file("as_squares" + version), "ms_squares", "ps_mesh", D3D12_CULL_MODE_BACK);
    draw(squares, 4, 0, [](auto *list) { list->DispatchMesh(1, 1, 1); });
    CHECK(is(0, 3, 0.75, 0, 100, 7) && is(1, 2, 0.75, 0, 101, 8));
    CHECK(is(4, 3, 0.75, 1, 100, 7) && is(5, 2, 0, 0, 0, 0));
    CHECK(is(4, 7, 0.75, 3, 100, 7) && is(5, 6, 0.75, 3, 101, 8));
    draw(squares, 2, 0, [](auto *list) { list->DispatchMesh(2, 2, 1); });
    CHECK(is(0, 3, 2.75, 10, 100, 7) && is(4, 3, 2.75, 11, 100, 7) && is(4, 7, 0, 0, 0, 0));
    draw(squares, 0, 0, [](auto *list) { list->DispatchMesh(1, 1, 1); });
    CHECK(is(0, 3, 0, 0, 0, 0));

    // Mesh shaders alone: the first one has a thread for each vertex, the other one has loops.
    for (const char *name : {"ms_alone", "ms_loops"}) {
        Pipeline alone = make("", name, "ps_color", D3D12_CULL_MODE_FRONT);
        draw(alone, 0, 0.5, [](auto *list) { list->DispatchMesh(4, 1, 1); });
        CHECK(is(0, 3, 0.5, 0, 0.75, 1) && is(1, 2, 0.5, 0, 2.25, 1) && is(5, 6, 0.5, 3, 2.25, 1) && is(2, 3, 0, 0, 0, 0));
        draw(make("", name, "ps_color", D3D12_CULL_MODE_BACK), 0, 0.5, [](auto *list) { list->DispatchMesh(4, 1, 1); });
        CHECK(is(0, 3, 0, 0, 0, 0) && is(1, 2, 0, 0, 0, 0));
    }
    // Groups without triangles, and numbers of groups from a buffer.
    Pipeline alone = make("", "ms_alone", "ps_color", D3D12_CULL_MODE_NONE);
    uint32_t commands[] = {1, 1, 1, 2, 1, 1, 1};
    Resource source = upload(commands, sizeof(commands));
    D3D12_INDIRECT_ARGUMENT_DESC argument = {D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH};
    D3D12_COMMAND_SIGNATURE_DESC sd = {12, 1, &argument};
    Ptr<ID3D12CommandSignature> indirect;
    CHECK(device->CreateCommandSignature(&sd, nullptr, OUT(indirect)) == S_OK);
    draw(alone, 0, 0.5, [&](auto *list) { list->ExecuteIndirect(indirect, 2, source, 0, nullptr, 0); });
    CHECK(is(0, 3, 0.5, 0, 0.75, 1) && is(4, 3, 0.5, 1, 0.75, 1));
    draw(alone, 0, 0.5, [&](auto *list) { list->ExecuteIndirect(indirect, 2, source, 0, source, 24); });
    CHECK(is(0, 3, 0.5, 0, 0.75, 1) && is(4, 3, 0, 0, 0, 0));
}

// --- Rays ---

/// The memory for a structure, which is as large as the device wants it.
static Resource structure(ID3D12Device5 *d, const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS &inputs) {
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO info = {};
    d->GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &info);
    CHECK(info.ResultDataMaxSizeInBytes >= 256 && info.ScratchDataSizeInBytes > 0);
    return storage(info.ResultDataMaxSizeInBytes);
}
struct Scene {
    Ptr<ID3D12Device5> device5;
    Resource vertices, indices, move, boxes, instances, triangles, balls, top, scratch, sizes;
    D3D12_RAYTRACING_GEOMETRY_DESC geometries[2] = {}, box = {};
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS triangle_inputs = {}, box_inputs = {}, top_inputs = {};

    void build(ID3D12GraphicsCommandList *list, ID3D12Resource *to, const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS &inputs, ID3D12Resource *from = nullptr) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC d = {to->GetGPUVirtualAddress(), inputs, from ? from->GetGPUVirtualAddress() : 0, scratch->GetGPUVirtualAddress()};
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC info = {sizes->GetGPUVirtualAddress(), D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_COMPACTED_SIZE};
        list4->BuildRaytracingAccelerationStructure(&d, 1, &info);
        D3D12_RESOURCE_BARRIER barrier = {D3D12_RESOURCE_BARRIER_TYPE_UAV};
        barrier.UAV.pResource = to;
        list->ResourceBarrier(1, &barrier);
    }
    void set_instances() {
        D3D12_RAYTRACING_INSTANCE_DESC all[4] = {
            {{{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}}, 10, 1, 5, 0, triangles->GetGPUVirtualAddress()},
            {{{2, 0, 0, 4}, {0, 2, 0, 0}, {0, 0, 1, 2}}, 20, 2, 6, 0, triangles->GetGPUVirtualAddress()},
            {{{1, 0, 0, 0}, {0, 1, 0, 4}, {0, 0, 1, 0}}, 30, 1, 7, 0, balls->GetGPUVirtualAddress()},
            {{{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 0}}, 40, 255, 8, 0, 0},
        };
        instances = upload(all, sizeof(all));
        top_inputs = {D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_NONE, 4, D3D12_ELEMENTS_LAYOUT_ARRAY};
        top_inputs.InstanceDescs = instances->GetGPUVirtualAddress();
    }
    Scene() {
        CHECK(device->QueryInterface(OUT(device5)) == S_OK);
        // A square of two triangles. The first geometry has only one of them, and the second one is farther away.
        float corners[6][3] = {{0, 0, 0}, {0, 2, 0}, {2, 0, 0}, {2, 2, 0}, {2, 0, 0}, {0, 2, 0}};
        uint16_t order[] = {9, 9, 0, 1, 2};
        float farther[3][4] = {{1, 0, 0, 0}, {0, 1, 0, 0}, {0, 0, 1, 1}};
        D3D12_RAYTRACING_AABB both[2] = {{5, 5, 5, 6, 6, 6}, {0, 0, 0, 2, 2, 1}};
        vertices = upload(corners, sizeof(corners)), indices = upload(order, sizeof(order));
        move = upload(farther, sizeof(farther)), boxes = upload(both, sizeof(both));
        scratch = storage(65536), sizes = storage(256);
        auto &a = geometries[0], &b = geometries[1];
        a.Flags = D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE;
        a.Triangles = {0, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32G32B32_FLOAT, 3, 3, indices->GetGPUVirtualAddress() + 4, {vertices->GetGPUVirtualAddress(), 12}};
        b.Triangles = {move->GetGPUVirtualAddress(), DXGI_FORMAT_UNKNOWN, DXGI_FORMAT_R32G32B32_FLOAT, 0, 6, 0, {vertices->GetGPUVirtualAddress(), 12}};
        box.Type = D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS;
        box.AABBs = {2, {boxes->GetGPUVirtualAddress(), 24}};
        const auto BOTTOM = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL;
        triangle_inputs = {BOTTOM, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_UPDATE, 2, D3D12_ELEMENTS_LAYOUT_ARRAY};
        triangle_inputs.pGeometryDescs = geometries;
        box_inputs = {BOTTOM, D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_ALLOW_COMPACTION, 1, D3D12_ELEMENTS_LAYOUT_ARRAY};
        box_inputs.pGeometryDescs = &box;
        triangles = structure(device5, triangle_inputs), balls = structure(device5, box_inputs);
        set_instances();
        top = structure(device5, top_inputs);
        run([&](auto *list) { build(list, triangles, triangle_inputs), build(list, balls, box_inputs), build(list, top, top_inputs); });
        CHECK(read(sizes)[0] >= 256 && read(sizes)[1] == 0);
    }
};
/// Triangle geometry for rays with normalized signed vertices. They come after something else in each element,
/// so the last element ends before a whole stride does.
static void ray_snorm() {
    Ptr<ID3D12Device5> device5;
    CHECK(device->QueryInterface(OUT(device5)) == S_OK);
    struct Hit {
        uint32_t status, count, instance, id, geometry, primitive, contribution, front;
        float t, where[2], origin[3], direction[3], moved[3];
    };
    int8_t corners[3][2][4] = {{{9}, {0, 0, 0, 127}}, {{9}, {127, 0, 0, 127}}, {{9}, {0, 127, 0, 127}}};
    Resource vertices = upload(corners, sizeof(corners));
    D3D12_RAYTRACING_GEOMETRY_DESC geometry = {};
    geometry.Type = D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES;
    geometry.Flags = D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE;
    geometry.Triangles = {0, DXGI_FORMAT_UNKNOWN, DXGI_FORMAT_R8G8B8A8_SNORM, 0, 3, 0,
                          {vertices->GetGPUVirtualAddress() + 4, 8}};
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS bottom = {};
    bottom.Type = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL;
    bottom.DescsLayout = D3D12_ELEMENTS_LAYOUT_ARRAY;
    bottom.NumDescs = 1;
    bottom.pGeometryDescs = &geometry;
    Resource lower = structure(device5, bottom);
    D3D12_RAYTRACING_INSTANCE_DESC instance = {};
    instance.Transform[0][0] = 2, instance.Transform[1][1] = 2, instance.Transform[2][2] = 1;
    instance.InstanceID = 7;
    instance.InstanceMask = 0xff;
    instance.AccelerationStructure = lower->GetGPUVirtualAddress();
    Resource instances = upload(&instance, sizeof(instance));
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS top = {};
    top.Type = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL;
    top.DescsLayout = D3D12_ELEMENTS_LAYOUT_ARRAY;
    top.NumDescs = 1;
    top.InstanceDescs = instances->GetGPUVirtualAddress();
    Resource higher = structure(device5, top);
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO bottom_info = {}, top_info = {};
    device5->GetRaytracingAccelerationStructurePrebuildInfo(&bottom, &bottom_info);
    device5->GetRaytracingAccelerationStructurePrebuildInfo(&top, &top_info);
    Resource scratch = storage(std::max(bottom_info.ScratchDataSizeInBytes, top_info.ScratchDataSizeInBytes));
    std::vector<uint8_t> blank(std::max(bottom_info.ResultDataMaxSizeInBytes, top_info.ResultDataMaxSizeInBytes), 0);
    Resource zero = upload(blank.data(), blank.size());
    auto build = [&](ID3D12GraphicsCommandList *list, ID3D12Resource *to,
                     const D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS &inputs) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC d = {
            to->GetGPUVirtualAddress(), inputs, 0, scratch->GetGPUVirtualAddress(),
        };
        list4->BuildRaytracingAccelerationStructure(&d, 0, nullptr);
        D3D12_RESOURCE_BARRIER barrier = {D3D12_RESOURCE_BARRIER_TYPE_UAV};
        barrier.UAV.pResource = to;
        list->ResourceBarrier(1, &barrier);
    };
    run([&](auto *list) {
        list->CopyBufferRegion(lower, 0, zero, 0, bottom_info.ResultDataMaxSizeInBytes);
        build(list, lower, bottom);
    });
    run([&](auto *list) {
        list->CopyBufferRegion(higher, 0, zero, 0, top_info.ResultDataMaxSizeInBytes);
        build(list, higher, top);
    });

    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 2, 0};
    RootSignature signature = root({numbers(0, 8), table(&range, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0, 2)});
    std::string code = file("cs_rays");
    D3D12_COMPUTE_PIPELINE_STATE_DESC d = {signature, {code.data(), code.size()}};
    Pipeline pipeline;
    CHECK(device->CreateComputePipelineState(&d, OUT(pipeline)) == S_OK);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {
        DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
    };
    view.RaytracingAccelerationStructure.Location = higher->GetGPUVirtualAddress();
    device->CreateShaderResourceView(nullptr, &view, cpu(0));
    Resource out = storage(64 * sizeof(Hit));
    run([&](auto *list) {
        uint32_t constants[8] = {0, 0, 0, 0, 0, 0, 1, 100};
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRoot32BitConstants(0, 8, constants, 0);
        list->SetComputeRootDescriptorTable(1, gpu(0));
        list->SetComputeRootUnorderedAccessView(2, out->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    auto words = read(out);
    CHECK(words[0] == 1 && words[3] == 7);
}

/// A shader that follows rays itself.
static void ray_queries(const std::string &version) {
    struct Hit {
        uint32_t status, count, instance, id, geometry, primitive, contribution, front;
        float t, where[2], origin[3], direction[3], moved[3];
    };
    // Programs with stored structures ask first whether these fit. From then on, structures keep their inputs.
    D3D12_SERIALIZED_DATA_DRIVER_MATCHING_IDENTIFIER foreign = {};
    Ptr<ID3D12Device5> asked;
    CHECK(device->QueryInterface(OUT(asked)) == S_OK);
    CHECK(asked->CheckDriverMatchingIdentifier(D3D12_SERIALIZED_DATA_RAYTRACING_ACCELERATION_STRUCTURE, &foreign)
        == D3D12_DRIVER_MATCHING_IDENTIFIER_UNRECOGNIZED);
    Scene scene;
    bool has_table = version.empty();
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 2, 0};
    RootSignature signature = root({numbers(0, 8), has_table ? table(&range, 1) : address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0, 2),
                                    address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0, 2)});
    std::string cs = file("cs_rays" + version);
    D3D12_COMPUTE_PIPELINE_STATE_DESC d = {signature, {cs.data(), cs.size()}};
    Pipeline pipeline;
    CHECK(device->CreateComputePipelineState(&d, OUT(pipeline)) == S_OK);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    view.RaytracingAccelerationStructure.Location = scene.top->GetGPUVirtualAddress();
    device->CreateShaderResourceView(nullptr, &view, cpu(0));
    Resource out = storage(64 * sizeof(Hit));
    std::vector<uint32_t> results;
    auto trace = [&](uint32_t flags, uint32_t mask) {
        run([&](auto *list) {
            uint32_t constants[8] = {0, 0, 0, 0, 0, flags, mask, 100};
            list->SetComputeRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetComputeRoot32BitConstants(0, 8, constants, 0);
            if (has_table) list->SetComputeRootDescriptorTable(1, gpu(0));
            else list->SetComputeRootShaderResourceView(1, scene.top->GetGPUVirtualAddress());
            list->SetComputeRootUnorderedAccessView(2, out->GetGPUVirtualAddress());
            list->Dispatch(1, 1, 1);
        });
        results = read(out);
    };
    auto at = [&](int x, int y) { return ((Hit *)results.data())[y * 8 + x]; };
    auto same = [](const float *a, float x, float y, float z) {
        float d[3] = {a[0] - x, a[1] - y, a[2] - z};
        return d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < 1e-6f;
    };
    auto is = [](const Hit &h, uint32_t instance, uint32_t id, uint32_t geometry, uint32_t primitive, uint32_t contribution, float t) {
        return h.instance == instance && h.id == id && h.geometry == geometry && h.primitive == primitive && h.contribution == contribution
            && h.t > t - 0.001f && h.t < t + 0.001f;
    };

    trace(0, 1);
    Hit h = at(0, 0);
    CHECK(h.status == 1 && h.front == 1 && is(h, 0, 10, 0, 0, 5, 1) && h.where[0] == 0.25 && h.where[1] == 0.25);
    CHECK(same(h.origin, 0.5, 0.5, -1) && same(h.direction, 0, 0, 1) && same(h.moved, 1, 2, 3));
    h = at(1, 1);
    CHECK(h.status == 1 && h.count == 1 && is(h, 0, 10, 1, 1, 5, 2) && h.where[0] == 0.25 && h.where[1] == 0.25);
    h = at(0, 4);
    CHECK(h.status == 2 && h.count == 1 && is(h, 2, 30, 0, 1, 7, 2.5) && same(h.origin, 0.5, 0.5, -1) && same(h.moved, 1, 6, 3));
    h = at(5, 3);
    CHECK(h.status == 0 && h.count == 0 && h.t == 100);
    // The other instance is larger. The shader does not take every triangle.
    trace(0, 2);
    h = at(4, 0);
    CHECK(h.status == 1 && is(h, 1, 20, 0, 0, 6, 3) && same(h.origin, 0.25, 0.25, -3) && same(h.moved, 6, 4, 5));
    h = at(5, 3);
    CHECK(h.status == 1 && is(h, 1, 20, 1, 1, 6, 4) && h.where[0] == 0.125 && h.where[1] == 0.625);
    h = at(7, 1);
    CHECK(h.status == 0 && h.count == 1 && at(0, 0).status == 0);
    // Rays that treat everything as not opaque, that skip front faces, and that skip boxes.
    trace(D3D12_RAY_FLAG_FORCE_NON_OPAQUE, 1);
    CHECK(is(at(0, 0), 0, 10, 1, 0, 5, 2));
    trace(D3D12_RAY_FLAG_CULL_FRONT_FACING_TRIANGLES, 3);
    CHECK(at(0, 0).status == 0 && at(4, 0).status == 0 && at(0, 4).status == 2);
    trace(D3D12_RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, 3);
    CHECK(at(0, 0).status == 1 && at(4, 0).status == 1 && at(0, 4).status == 0);

    // The triangles move, and the boxes go somewhere else.
    float *corners;
    CHECK(scene.vertices->Map(0, nullptr, (void **)&corners) == S_OK);
    for (int i = 0; i < 6; i++) corners[i * 3 + 2] += 0.5;
    Resource old = std::move(scene.balls);
    scene.balls = structure(scene.device5, scene.box_inputs);
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list4->CopyRaytracingAccelerationStructure(scene.balls->GetGPUVirtualAddress(), old->GetGPUVirtualAddress(), D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_COMPACT);
    });
    old = Resource();
    scene.set_instances();
    auto update = scene.triangle_inputs;
    update.Flags |= D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PERFORM_UPDATE;
    Resource instance_pointers;
    if (!has_table) {
        UINT64 addresses[4];
        for (int i = 0; i < 4; i++)
            addresses[i] = scene.instances->GetGPUVirtualAddress() + i * sizeof(D3D12_RAYTRACING_INSTANCE_DESC);
        instance_pointers = upload(addresses, sizeof(addresses));
        scene.top_inputs.DescsLayout = D3D12_ELEMENTS_LAYOUT_ARRAY_OF_POINTERS;
        scene.top_inputs.InstanceDescs = instance_pointers->GetGPUVirtualAddress();
    }
    run([&](auto *list) { scene.build(list, scene.triangles, update, scene.triangles), scene.build(list, scene.top, scene.top_inputs); });
    trace(0, 1);
    CHECK(is(at(0, 0), 0, 10, 0, 0, 5, 1.5) && is(at(1, 1), 0, 10, 1, 1, 5, 2.5) && is(at(0, 4), 2, 30, 0, 1, 7, 2.5));

    // What the structures need as files, and whether their driver identifier is ours.
    const UINT64 old_triangles = scene.triangles->GetGPUVirtualAddress();
    const UINT64 old_balls = scene.balls->GetGPUVirtualAddress();
    Resource listed = storage(64);
    D3D12_GPU_VIRTUAL_ADDRESS all[] = {old_triangles, old_balls, scene.top->GetGPUVirtualAddress()};
    // The build fence has passed. Even the first size query must work without the inputs.
    for (int i = 0; i < 6; i++) corners[i * 3 + 2] += 100;
    scene.vertices->Unmap(0, nullptr);
    scene.vertices = Resource(), scene.indices = Resource(), scene.move = Resource(), scene.boxes = Resource();
    scene.instances = Resource(), scene.scratch = Resource(), scene.sizes = Resource();
    instance_pointers = Resource();
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC info = {
            listed->GetGPUVirtualAddress(), D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_SERIALIZATION,
        };
        list4->EmitRaytracingAccelerationStructurePostbuildInfo(&info, 3, all);
    });
    auto sizes = read(listed);
    auto number = [&](int i) {
        uint64_t value;
        memcpy(&value, &sizes[i * 2], 8);
        return value;
    };
    CHECK(number(0) > 256 && number(1) == 0 && number(2) > 56 && number(3) == 0);
    CHECK(number(4) > 256 && number(5) == 2);
    Resource saved_triangles = storage((UINT)number(0)), saved_balls = storage((UINT)number(2));
    Resource saved_top = storage((UINT)number(4));
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list4->CopyRaytracingAccelerationStructure(saved_triangles->GetGPUVirtualAddress(), old_triangles,
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_SERIALIZE);
        list4->CopyRaytracingAccelerationStructure(saved_balls->GetGPUVirtualAddress(), old_balls,
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_SERIALIZE);
        list4->CopyRaytracingAccelerationStructure(saved_top->GetGPUVirtualAddress(), scene.top->GetGPUVirtualAddress(),
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_SERIALIZE);
    });
    auto header = read(saved_triangles);
    D3D12_SERIALIZED_DATA_DRIVER_MATCHING_IDENTIFIER identifier = {};
    memcpy(&identifier, header.data(), sizeof(identifier));
    CHECK(scene.device5->CheckDriverMatchingIdentifier(
        D3D12_SERIALIZED_DATA_RAYTRACING_ACCELERATION_STRUCTURE, &identifier)
        == D3D12_DRIVER_MATCHING_IDENTIFIER_COMPATIBLE_WITH_DEVICE);

    // The structures are no longer there. The stored bytes carry all their data.
    scene.triangles = Resource(), scene.balls = Resource(), scene.top = Resource();
    Resource new_triangles = storage(256), new_balls = storage(256), new_top = storage(256);

    // The pointer table of a top-level structure is fixed up by the program to the new places.
    auto top_bytes = read(saved_top);
    auto *table = (uint64_t *)((uint8_t *)top_bytes.data() + 56);
    for (uint64_t i = 0; i < number(5); i++) {
        if (table[i] == old_triangles) table[i] = new_triangles->GetGPUVirtualAddress();
        if (table[i] == old_balls) table[i] = new_balls->GetGPUVirtualAddress();
    }
    Resource patched_top = upload(top_bytes.data(), (UINT)(top_bytes.size() * 4));
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list4->CopyRaytracingAccelerationStructure(new_top->GetGPUVirtualAddress(), patched_top->GetGPUVirtualAddress(),
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_DESERIALIZE);
        list4->CopyRaytracingAccelerationStructure(new_triangles->GetGPUVirtualAddress(),
            saved_triangles->GetGPUVirtualAddress(), D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_DESERIALIZE);
        list4->CopyRaytracingAccelerationStructure(new_balls->GetGPUVirtualAddress(), saved_balls->GetGPUVirtualAddress(),
            D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE_DESERIALIZE);
    });
    scene.triangles = std::move(new_triangles), scene.balls = std::move(new_balls), scene.top = std::move(new_top);
    view.RaytracingAccelerationStructure.Location = scene.top->GetGPUVirtualAddress();
    device->CreateShaderResourceView(nullptr, &view, cpu(0));
    trace(0, 1);
    CHECK(is(at(0, 0), 0, 10, 0, 0, 5, 1.5) && is(at(1, 1), 0, 10, 1, 1, 5, 2.5) && is(at(0, 4), 2, 30, 0, 1, 7, 2.5));
}

/// Shaders for ray tracing, which call each other through tables.
static void ray_pipelines(const std::string &version) {
    using Object = Ptr<ID3D12StateObject>;
    Scene scene;
    bool is_new = !version.empty();
    // Numbers, the structure, the image, all pictures, and what comes from the shader tables.
    D3D12_DESCRIPTOR_RANGE pictures = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, UINT_MAX, 0, 1, 1};
    D3D12_DESCRIPTOR_RANGE both[] = {{D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0}, {D3D12_DESCRIPTOR_RANGE_TYPE_UAV, 1, 0, 0, 5}};
    D3D12_STATIC_SAMPLER_DESC sampler = {D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP};
    sampler.MaxLOD = 100;
    RootSignature global = is_new
        ? root({numbers(0, 4), table(both, 2), table(&pictures, 1)}, &sampler)
        : root({numbers(0, 4), address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0), table(&pictures, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)}, &sampler);
    D3D12_ROOT_PARAMETER own[] = {numbers(0, 4, 3), address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0, 3)};
    D3D12_STATIC_SAMPLER_DESC own_sampler = {
        D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        D3D12_TEXTURE_ADDRESS_MODE_CLAMP, D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
    };
    own_sampler.MaxLOD = 100;
    own_sampler.ShaderRegister = 0;
    own_sampler.RegisterSpace = 3;
    D3D12_ROOT_SIGNATURE_DESC local_desc = {2, own, 1, &own_sampler, D3D12_ROOT_SIGNATURE_FLAG_LOCAL_ROOT_SIGNATURE};
    Ptr<ID3DBlob> blob, error;
    CHECK(D3D12SerializeRootSignature(&local_desc, D3D_ROOT_SIGNATURE_VERSION_1, &blob, &error) == S_OK);
    RootSignature local;
    CHECK(device->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), OUT(local)) == S_OK);

    // The pipeline.
    std::string code = file("lib_rays" + version);
    D3D12_EXPORT_DESC renamed[] = {{L"start", L"rg_main"}, {L"ms_sky"}, {L"ms_light"}, {L"ch_triangle"}, {L"ah_triangle"}, {L"is_ball"}, {L"ch_ball"}, {L"ca_sum"}};
    D3D12_DXIL_LIBRARY_DESC library = {{code.data(), code.size()}, is_new ? 8u : 0u, is_new ? renamed : nullptr};
    D3D12_HIT_GROUP_DESC triangles = {L"Triangles", D3D12_HIT_GROUP_TYPE_TRIANGLES, L"ah_triangle", L"ch_triangle"};
    D3D12_HIT_GROUP_DESC balls = {L"Balls", D3D12_HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE, nullptr, L"ch_ball", L"is_ball"};
    D3D12_RAYTRACING_SHADER_CONFIG sizes = {24, 12};
    D3D12_RAYTRACING_PIPELINE_CONFIG config = {2};
    D3D12_GLOBAL_ROOT_SIGNATURE global_part = {global};
    D3D12_LOCAL_ROOT_SIGNATURE local_part = {local};
    const WCHAR *owners[] = {L"ms_sky", L"Triangles", L"Balls", L"ca_sum"};
    D3D12_STATE_SUBOBJECT parts[9] = {
        {D3D12_STATE_SUBOBJECT_TYPE_LOCAL_ROOT_SIGNATURE, &local_part},
        {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library},
        {D3D12_STATE_SUBOBJECT_TYPE_HIT_GROUP, &triangles},
        {D3D12_STATE_SUBOBJECT_TYPE_HIT_GROUP, &balls},
    };
    D3D12_SUBOBJECT_TO_EXPORTS_ASSOCIATION association = {&parts[0], 4, owners};
    parts[4] = {D3D12_STATE_SUBOBJECT_TYPE_SUBOBJECT_TO_EXPORTS_ASSOCIATION, &association};
    parts[5] = {D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_SHADER_CONFIG, &sizes};
    parts[6] = {D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_PIPELINE_CONFIG, &config};
    parts[7] = {D3D12_STATE_SUBOBJECT_TYPE_GLOBAL_ROOT_SIGNATURE, &global_part};
    Object collection, object;
    if (is_new) {
        // First without the global root signature and the configuration.
        D3D12_STATE_OBJECT_DESC first = {D3D12_STATE_OBJECT_TYPE_COLLECTION, 5, parts};
        CHECK(scene.device5->CreateStateObject(&first, OUT(collection)) == S_OK);
        D3D12_EXISTING_COLLECTION_DESC existing = {collection};
        parts[8] = {D3D12_STATE_SUBOBJECT_TYPE_EXISTING_COLLECTION, &existing};
        D3D12_STATE_OBJECT_DESC second = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, 4, parts + 5};
        CHECK(scene.device5->CreateStateObject(&second, OUT(object)) == S_OK);
    } else {
        D3D12_STATE_OBJECT_DESC all = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, 8, parts};
        CHECK(scene.device5->CreateStateObject(&all, OUT(object)) == S_OK);
    }
    if (!object.p) return;
    Ptr<ID3D12StateObjectProperties> properties;
    CHECK(object->QueryInterface(OUT(properties)) == S_OK);
    CHECK(!properties->GetShaderIdentifier(L"nothing") && properties->GetShaderIdentifier(L"\1?ms_sky@@YAXUPayload@@@Z"));

    // The shader tables: one record for each shader, with its own arguments.
    struct Record {
        uint8_t id[32];
        float tint[3];
        uint32_t picture;
        D3D12_GPU_VIRTUAL_ADDRESS own;
        uint64_t unused;
    } records[16] = {};
    static_assert(sizeof(Record) == 64);
    float own_data[] = {7, 0.5};
    Resource own_buffer = upload(own_data, sizeof(own_data));
    auto set = [&](int i, const WCHAR *name, float x, float y, float z) {
        const void *id = properties->GetShaderIdentifier(name);
        CHECK(id != nullptr);
        if (id) memcpy(records[i].id, id, 32);
        records[i].tint[0] = x, records[i].tint[1] = y, records[i].tint[2] = z;
        records[i].picture = 1, records[i].own = own_buffer->GetGPUVirtualAddress();
    };
    set(0, is_new ? L"start" : L"rg_main", 0, 0, 0);
    set(1, L"ms_sky", 6, 0, 0), set(2, L"ms_light", 0, 0, 0), set(3, L"ca_sum", 0.125, 0, 0);
    // From here on for hits: 5 to 7 are for the instances.
    const int HITS = 4;
    set(HITS + 5, L"Triangles", 0, 3, 0), set(HITS + 6, L"Triangles", 0, 8, 0), set(HITS + 7, L"Balls", 2, 0, 0);
    set(HITS + 9, L"Triangles", 0, 5, 9);
    Resource tables = upload(records, sizeof(records));
    auto start = tables->GetGPUVirtualAddress();
    D3D12_DISPATCH_RAYS_DESC rays = {{start, 64}, {start + 64, 128, 64}, {start + HITS * 64, 640, 64}, {start + 192, 64, 64}, 8, 8, 1};
    Resource rays_buffer = upload(&rays, sizeof(rays));

    // The second picture is the one that the hit groups want.
    Resource picture = texture(1, 1, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    float color[64] = {2, 4, 0.5, 1};
    Resource texel = upload(color, sizeof(color));
    device->CreateShaderResourceView(picture, nullptr, cpu(2));
    Resource out = storage(64 * 16);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING};
    view.RaytracingAccelerationStructure.Location = scene.top->GetGPUVirtualAddress();
    device->CreateShaderResourceView(nullptr, &view, cpu(0));
    D3D12_UNORDERED_ACCESS_VIEW_DESC image = {DXGI_FORMAT_UNKNOWN, D3D12_UAV_DIMENSION_BUFFER};
    image.Buffer = {0, 64, 16};
    device->CreateUnorderedAccessView(out, nullptr, &image, cpu(5));
    run([&](auto *list) {
        D3D12_TEXTURE_COPY_LOCATION to = {picture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, from = {texel, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        from.PlacedFootprint = {0, {DXGI_FORMAT_R32G32B32A32_FLOAT, 1, 1, 1, 256}};
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    });

    D3D12_INDIRECT_ARGUMENT_DESC argument = {D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_RAYS};
    D3D12_COMMAND_SIGNATURE_DESC signature_desc = {sizeof(rays), 1, &argument};
    Ptr<ID3D12CommandSignature> signature;
    CHECK(device->CreateCommandSignature(&signature_desc, nullptr, OUT(signature)) == S_OK);
    std::vector<uint32_t> results;
    auto trace = [&](uint32_t flags, uint32_t mask, uint32_t add, uint32_t times) {
        run([&](auto *list) {
            Ptr<ID3D12GraphicsCommandList4> list4;
            CHECK(list->QueryInterface(OUT(list4)) == S_OK);
            uint32_t constants[] = {flags, mask, add, times};
            list->SetComputeRootSignature(global);
            list->SetComputeRoot32BitConstants(0, 4, constants, 0);
            list->SetComputeRootDescriptorTable(2, gpu(0));
            if (is_new) {
                list->SetComputeRootDescriptorTable(1, gpu(0));
            } else {
                list->SetComputeRootShaderResourceView(1, scene.top->GetGPUVirtualAddress());
                list->SetComputeRootUnorderedAccessView(3, out->GetGPUVirtualAddress());
            }
            list4->SetPipelineState1(object);
            if (is_new) list->ExecuteIndirect(signature, 1, rays_buffer, 0, nullptr, 0);
            else list4->DispatchRays(&rays);
        });
        results = read(out);
    };
    auto is = [&](int x, int y, float r, float g, float b, float a) {
        const float *p = (const float *)&results[(y * 8 + x) * 4], wanted[] = {r, g, b, a};
        bool same = true;
        for (int i = 0; i < 4; i++) same &= p[i] > wanted[i] - 0.001f && p[i] < wanted[i] + 0.001f;
        if (!same) printf("%d, %d: %g %g %g %g\n", x, y, p[0], p[1], p[2], p[3]);
        return same;
    };

    // The colors of triangles are multiplied with (2, 4, 0.5). 1000 is for light, and 100 for
    // each time that a shader was asked whether the ray hits.
    trace(D3D12_RAY_FLAG_CULL_NON_OPAQUE, 1, 0, 0);
    CHECK(is(0, 0, 0.5 + 0.5, 1, 1.5, 1010.125));
    CHECK(is(1, 1, 0.5, 6, 100, 0.125));
    trace(0, 3, 0, 0);
    CHECK(is(1, 1, 0.5 + 1.5, 1, 2, 1110.125));
    CHECK(is(5, 3, 0.25 + 1.5, 2.5, 4.5, 1120.375));
    CHECK(is(7, 1, 0.5, 6, 100, 100.125));
    CHECK(is(0, 4, -1, -1, -1.41421, 7.125));
    CHECK(is(5, 7, 0.5, 6, 100, 0.125));
    // The geometry chooses another record, and something is in the way of the light.
    trace(D3D12_RAY_FLAG_CULL_OPAQUE, 1, 0, 1);
    CHECK(is(1, 1, 0.5 + 1.5, 1, 4.5, 1110.125));
    trace(D3D12_RAY_FLAG_CULL_OPAQUE, 2, 0, 0);
    CHECK(is(4, 0, 0.25 + 1.5, 0.5, 4, 120.375));
    // The first hit ends the search.
    trace(D3D12_RAY_FLAG_FORCE_NON_OPAQUE, 1, 4, 0);
    const float *first = (const float *)results.data();
    CHECK(first[2] == 2.5 && first[3] == 1110.125);
}

/// Ray tracing descriptions that are inside a library, not in the state object.
static void ray_library_descriptions(const std::string &version, bool exported) {
    Ptr<ID3D12Device5> device5;
    CHECK(device->QueryInterface(OUT(device5)) == S_OK);
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    std::string code = file("lib_subobjects" + version);
    D3D12_EXPORT_DESC renamed[] = {
        {L"main2", L"rg_main"}, {L"ch_main"}, {L"renamed_hit", L"MyHitGroup"},
        {L"renamed_global", L"MyGlobalRootSignature"}, {L"renamed_local", L"MyLocalRootSignature"},
        {L"renamed_association", L"MyLocalAssociation"}, {L"renamed_shader_config", L"MyShaderConfig"},
        {L"renamed_pipeline_config", L"MyPipelineConfig"},
    };
    D3D12_DXIL_LIBRARY_DESC library = {{code.data(), code.size()}, exported ? 8u : 0u, exported ? renamed : nullptr};
    D3D12_STATE_SUBOBJECT part = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library};
    D3D12_STATE_OBJECT_DESC object_desc = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, 1, &part};
    Ptr<ID3D12StateObject> object;
    CHECK(device5->CreateStateObject(&object_desc, OUT(object)) == S_OK);
    if (!object.p) return;
    Ptr<ID3D12StateObjectProperties> properties;
    CHECK(object->QueryInterface(OUT(properties)) == S_OK);
    const WCHAR *raygen = exported ? L"main2" : L"rg_main";
    const WCHAR *hit = exported ? L"renamed_hit" : L"MyHitGroup";
    const void *id = properties->GetShaderIdentifier(raygen);
    CHECK(id != nullptr);
    CHECK(properties->GetShaderIdentifier(hit) != nullptr);
    CHECK(properties->GetShaderIdentifier(L"ch_main") != nullptr);
    uint8_t record[40] = {};
    if (id) memcpy(record, id, 32);
    uint32_t value = 123;
    memcpy(record + 32, &value, sizeof(value));
    Resource table = upload(record, sizeof(record));
    D3D12_DISPATCH_RAYS_DESC rays = {};
    rays.RayGenerationShaderRecord = {table->GetGPUVirtualAddress(), sizeof(record)};
    rays.Width = 1, rays.Height = 1, rays.Depth = 1;
    Resource out = storage(4);
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list->SetComputeRootSignature(signature);
        list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
        list4->SetPipelineState1(object);
        list4->DispatchRays(&rays);
    });
    CHECK(read(out)[0] == 123);
}

/// Local root signatures inside a library, associated with exports by their names.
static void ray_named_associations(const std::string &version, bool in_collection, bool renamed) {
    Ptr<ID3D12Device5> device5;
    CHECK(device->QueryInterface(OUT(device5)) == S_OK);
    Scene scene;
    std::string code = file("lib_subobjects_named" + version);
    D3D12_EXPORT_DESC exports[] = {
        {L"ray_start", L"rg_first"}, {L"ray_miss", L"miss_second"},
        {L"MyGlobal"}, {L"PairLocal", L"FirstLocal"}, {L"SecondLocal"},
    };
    D3D12_DXIL_LIBRARY_DESC library = {{code.data(), code.size()}, renamed ? 5u : 0u, renamed ? exports : nullptr};
    D3D12_STATE_SUBOBJECT parts[3] = {};
    Ptr<ID3D12StateObject> collection;
    D3D12_EXISTING_COLLECTION_DESC existing = {};
    if (in_collection) {
        D3D12_STATE_SUBOBJECT library_part = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library};
        D3D12_STATE_OBJECT_DESC collection_desc = {D3D12_STATE_OBJECT_TYPE_COLLECTION, 1, &library_part};
        CHECK(device5->CreateStateObject(&collection_desc, OUT(collection)) == S_OK);
        existing = {collection, 0, nullptr};
        parts[0] = {D3D12_STATE_SUBOBJECT_TYPE_EXISTING_COLLECTION, &existing};
    } else {
        parts[0] = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library};
    }
    const WCHAR *first_export = renamed ? L"ray_start" : L"rg_first";
    const WCHAR *miss_export = renamed ? L"ray_miss" : L"miss_second";
    const WCHAR *first_exports[] = {first_export};
    const WCHAR *second_exports[] = {miss_export};
    D3D12_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION first = {renamed ? L"PairLocal" : L"FirstLocal", 1, first_exports};
    D3D12_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION second = {L"SecondLocal", 1, second_exports};
    parts[1] = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION, &first};
    parts[2] = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_SUBOBJECT_TO_EXPORTS_ASSOCIATION, &second};
    D3D12_STATE_OBJECT_DESC object_desc = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, 3, parts};
    Ptr<ID3D12StateObject> object;
    CHECK(device5->CreateStateObject(&object_desc, OUT(object)) == S_OK);
    if (!object.p) return;
    Ptr<ID3D12StateObjectProperties> properties;
    CHECK(object->QueryInterface(OUT(properties)) == S_OK);
    uint8_t ray_record[40] = {}, miss_record[40] = {};
    const void *ray_id = properties->GetShaderIdentifier(first_export);
    const void *miss_id = properties->GetShaderIdentifier(miss_export);
    CHECK(ray_id != nullptr && miss_id != nullptr);
    if (ray_id) memcpy(ray_record, ray_id, 32);
    if (miss_id) memcpy(miss_record, miss_id, 32);
    uint32_t first_value = 11, second_value = 22;
    memcpy(ray_record + 32, &first_value, sizeof(first_value));
    memcpy(miss_record + 32, &second_value, sizeof(second_value));
    Resource ray_table = upload(ray_record, sizeof(ray_record));
    Resource miss_table = upload(miss_record, sizeof(miss_record));
    D3D12_DISPATCH_RAYS_DESC rays = {};
    rays.RayGenerationShaderRecord = {ray_table->GetGPUVirtualAddress(), sizeof(ray_record)};
    rays.MissShaderTable = {miss_table->GetGPUVirtualAddress(), sizeof(miss_record), sizeof(miss_record)};
    rays.Width = 1, rays.Height = 1, rays.Depth = 1;
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
                                    address(D3D12_ROOT_PARAMETER_TYPE_SRV, 0, 2)});
    Resource out = storage(8);
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list->SetComputeRootSignature(signature);
        list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
        list->SetComputeRootShaderResourceView(1, scene.top->GetGPUVirtualAddress());
        list4->SetPipelineState1(object);
        list4->DispatchRays(&rays);
    });
    auto words = read(out);
    CHECK(words[0] == 11 && words[1] == 22);
}

/// Ray tracing shaders that call functions which the compiler did not inline.
static void ray_functions(const std::string &version) {
    Ptr<ID3D12Device5> device5;
    CHECK(device->QueryInterface(OUT(device5)) == S_OK);
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    std::string code = file("lib_functions" + version);
    D3D12_DXIL_LIBRARY_DESC library = {{code.data(), code.size()}, 0, nullptr};
    D3D12_STATE_SUBOBJECT part = {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &library};
    D3D12_STATE_OBJECT_DESC object_desc = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, 1, &part};
    Ptr<ID3D12StateObject> object;
    CHECK(device5->CreateStateObject(&object_desc, OUT(object)) == S_OK);
    if (!object.p) return;
    Ptr<ID3D12StateObjectProperties> properties;
    CHECK(object->QueryInterface(OUT(properties)) == S_OK);
    const void *id = properties->GetShaderIdentifier(L"rg_main");
    CHECK(id != nullptr);
    uint8_t record[32] = {};
    if (id) memcpy(record, id, 32);
    Resource table = upload(record, sizeof(record));
    D3D12_DISPATCH_RAYS_DESC rays = {};
    rays.RayGenerationShaderRecord = {table->GetGPUVirtualAddress(), sizeof(record)};
    rays.Width = 1, rays.Height = 1, rays.Depth = 1;
    Resource out = storage(4);
    run([&](auto *list) {
        Ptr<ID3D12GraphicsCommandList4> list4;
        CHECK(list->QueryInterface(OUT(list4)) == S_OK);
        list->SetComputeRootSignature(signature);
        list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
        list4->SetPipelineState1(object);
        list4->DispatchRays(&rays);
    });
    CHECK(read(out)[0] == 12);
}

/// Vertices that go to buffers.
static void stream_output(const std::string &version) {
    float places[4][3] = {{1, 2, 3}, {4, 5, 6}, {7, 8, 9}, {10, 11, 12}};
    Resource vertices = upload(places, sizeof(places));
    RootSignature signature = root({numbers(3, 2)});
    D3D12_INPUT_ELEMENT_DESC element = {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT};
    std::string vs = file("vs_patch" + version);
    // One buffer gets a part of the color with a gap before, the other one the height of the position.
    D3D12_SO_DECLARATION_ENTRY entries[] = {{0, nullptr, 0, 0, 1, 0}, {0, "COLOR", 0, 0, 2, 0}, {0, "SV_Position", 0, 1, 1, 1}};
    UINT strides[] = {16, 4};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}};
    d.StreamOutput = {entries, 3, strides, 2, D3D12_SO_NO_RASTERIZED_STREAM};
    d.SampleMask = ~0u, d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.InputLayout = {&element, 1}, d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE, d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    // The first buffer has room for 3 triangles, and the numbers of bytes are after the second one.
    Resource colors = storage(3 * 3 * 16 + 20), heights = storage(256);
    run([&](auto *list) {
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(pipeline);
        D3D12_VERTEX_BUFFER_VIEW vb = {vertices->GetGPUVirtualAddress(), sizeof(places), 12};
        list->IASetVertexBuffers(0, 1, &vb);
        UINT64 at = heights->GetGPUVirtualAddress();
        D3D12_STREAM_OUTPUT_BUFFER_VIEW views[] = {{colors->GetGPUVirtualAddress(), 3 * 3 * 16 + 20, at + 200}, {at, 192, at + 204}};
        list->SOSetTargets(0, 2, views);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        list->DrawInstanced(4, 1, 0, 0);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->DrawInstanced(3, 2, 1, 0);
    });
    auto c = read(colors), h = read(heights);
    float numbers_[9][2] = {{0, 0}, {1, 0}, {2, 0}, {1, 0}, {3, 0}, {2, 0}, {0, 0}, {1, 0}, {2, 0}};
    for (int i = 0; i < 9; i++) {
        CHECK(c[i * 4] == 0 && c[i * 4 + 1] == bits(numbers_[i][0]) && c[i * 4 + 2] == bits(numbers_[i][1]) && c[i * 4 + 3] == 0);
    }
    CHECK(c[37] == 0 && h[50] == 3 * 3 * 16); // no part of a triangle
    float wanted[12] = {2, 5, 8, 5, 11, 8, 5, 8, 11, 6, 9, 12};
    CHECK(!memcmp(h.data(), wanted, sizeof(wanted)) && h[12] == 0 && h[51] == 48);
}

/// One queue waits for another one, which waits for the program.
static void queues() {
    D3D12_COMMAND_QUEUE_DESC d = {D3D12_COMMAND_LIST_TYPE_COPY};
    Ptr<ID3D12CommandQueue> second;
    CHECK(device->CreateCommandQueue(&d, OUT(second)) == S_OK);
    Ptr<ID3D12Fence> start, done;
    CHECK(device->CreateFence(0, D3D12_FENCE_FLAG_NONE, OUT(start)) == S_OK && device->CreateFence(0, D3D12_FENCE_FLAG_NONE, OUT(done)) == S_OK);
    uint32_t value = 1;
    Resource from = upload(&value, 4), middle = storage(4), to = resource(D3D12_HEAP_TYPE_READBACK, buffer_desc(4));
    Ptr<ID3D12CommandAllocator> allocator;
    List a, b;
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY, OUT(allocator)) == S_OK);
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, allocator, nullptr, OUT(a)) == S_OK);
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, OUT(b)) == S_OK);
    a->CopyResource(middle, from), b->CopyResource(to, middle);
    CHECK(a->Close() == S_OK && b->Close() == S_OK && b->Close() == E_FAIL);
    ID3D12CommandList *first[] = {a}, *last[] = {b};
    CHECK(second->Wait(start, 1) == S_OK);
    second->ExecuteCommandLists(1, first);
    CHECK(second->Signal(done, 1) == S_OK && queue->Wait(done, 1) == S_OK);
    queue->ExecuteCommandLists(1, last);
    CHECK(queue->Signal(done, 2) == S_OK);
    Sleep(20);
    CHECK(done->GetCompletedValue() == 0);
    uint32_t *p;
    CHECK(from->Map(0, nullptr, (void **)&p) == S_OK);
    *p = 77;
    CHECK(start->Signal(1) == S_OK && done->SetEventOnCompletion(2, NULL) == S_OK);
    CHECK(words(to, 4)[0] == 77);

    // The same after both fences went back to 0, as the presentation of FSR does after a change of the size.
    CHECK(start->Signal(0) == S_OK && done->Signal(0) == S_OK && start->GetCompletedValue() == 0 && done->GetCompletedValue() == 0);
    CHECK(second->Wait(start, 1) == S_OK);
    second->ExecuteCommandLists(1, first);
    CHECK(second->Signal(done, 1) == S_OK && queue->Wait(done, 1) == S_OK);
    queue->ExecuteCommandLists(1, last);
    CHECK(queue->Signal(done, 2) == S_OK);
    Sleep(20);
    CHECK(done->GetCompletedValue() == 0);
    *p = 78;
    CHECK(start->Signal(1) == S_OK && done->SetEventOnCompletion(2, NULL) == S_OK);
    CHECK(words(to, 4)[0] == 78);
}

/// Whether shaders can see that a tile of a reserved texture is not mapped.
static void tiles_status(const std::string &version) {
    D3D12_FEATURE_DATA_D3D12_OPTIONS options;
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)) == S_OK);
    if (options.TiledResourcesTier < D3D12_TILED_RESOURCES_TIER_2) return;
    const UINT TILE = 65536;
    D3D12_RESOURCE_DESC td = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 256, 128, 1, 1, DXGI_FORMAT_R32_FLOAT, {1, 0},
                              D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE, D3D12_RESOURCE_FLAG_NONE};
    Resource picture;
    CHECK(device->CreateReservedResource(&td, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(picture)) == S_OK);
    D3D12_HEAP_DESC heap = {TILE, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
    Ptr<ID3D12Heap> pool;
    CHECK(device->CreateHeap(&heap, OUT(pool)) == S_OK);
    D3D12_TILED_RESOURCE_COORDINATE start = {0};
    UINT place = 0;
    queue->UpdateTileMappings(picture, 1, &start, nullptr, pool, 1, nullptr, &place, nullptr, D3D12_TILE_MAPPING_FLAG_NONE);
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 30, 0, 0};
    D3D12_STATIC_SAMPLER_DESC sampler = {D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_WRAP,
                                         D3D12_TEXTURE_ADDRESS_MODE_WRAP, D3D12_TEXTURE_ADDRESS_MODE_WRAP};
    RootSignature signature = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), table(&range, 1)}, &sampler);
    Pipeline pipeline = compute(signature, "cs_tiles" + version);
    Resource out = storage(16);
    device->CreateShaderResourceView(picture, nullptr, cpu(30));
    run([&](auto *list) {
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
        list->SetComputeRootDescriptorTable(1, gpu(30));
        list->Dispatch(1, 1, 1);
    });
    auto status = read(out);
    CHECK(status[0] == 1 && status[1] == 0 && status[2] == 1 && status[3] == 0);
    // A texture with memory always reports both texels as mapped.
    Resource normal = texture(256, 128, DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    device->CreateShaderResourceView(normal, nullptr, cpu(30));
    run([&](auto *list) {
        list->SetComputeRootSignature(signature);
        list->SetPipelineState(pipeline);
        list->SetComputeRootUnorderedAccessView(0, out->GetGPUVirtualAddress());
        list->SetComputeRootDescriptorTable(1, gpu(30));
        list->Dispatch(1, 1, 1);
    });
    status = read(out);
    CHECK(status[0] == 1 && status[1] == 1 && status[2] == 1 && status[3] == 1);
}

/// Resources that get their memory in tiles, from places in a heap.
static void tiles() {
    D3D12_FEATURE_DATA_D3D12_OPTIONS options;
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, &options, sizeof(options)) == S_OK);
    if (!options.TiledResourcesTier) return;
    const UINT TILE = 65536;
    D3D12_HEAP_DESC hd = {16 * TILE, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_NONE};
    Ptr<ID3D12Heap> pool;
    CHECK(device->CreateHeap(&hd, OUT(pool)) == S_OK);
    Resource place_alias;
    D3D12_RESOURCE_DESC alias_desc = buffer_desc(TILE);
    CHECK(device->CreatePlacedResource(pool, 5 * TILE, &alias_desc, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(place_alias)) == S_OK);
    std::vector<uint32_t> numbers(4 * TILE / 4);
    for (size_t i = 0; i < numbers.size(); i++) numbers[i] = i + 1;
    Resource from = upload(numbers.data(), 4 * TILE);

    // --- A buffer whose tiles 1 and 3 have no memory ---
    Resource buffer;
    auto bd = buffer_desc(4 * TILE);
    CHECK(device->CreateReservedResource(&bd, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(buffer)) == S_OK && buffer->GetGPUVirtualAddress());
    D3D12_TILED_RESOURCE_COORDINATE starts[2] = {{0}, {2}};
    UINT place = 5, count = 2;
    queue->UpdateTileMappings(buffer, 2, starts, nullptr, pool, 1, nullptr, &place, &count, D3D12_TILE_MAPPING_FLAG_NONE);
    run([&](auto *list) { list->CopyBufferRegion(buffer, 0, from, 0, 4 * TILE); });
    auto first = [&](UINT tile) { return read(buffer)[tile * TILE / 4]; };
    CHECK(first(0) == 1 && first(1) == 0 && first(2) == 2 * TILE / 4 + 1 && first(3) == 0);
    auto placed = read(place_alias);
    CHECK(placed[0] == 1 && placed[TILE / 4 - 1] == TILE / 4);
    // Two tiles in the same place, one that is left alone, and one that loses its memory.
    D3D12_TILED_RESOURCE_COORDINATE start = {1};
    D3D12_TILE_REGION_SIZE size = {3};
    D3D12_TILE_RANGE_FLAGS kinds[3] = {D3D12_TILE_RANGE_FLAG_REUSE_SINGLE_TILE, D3D12_TILE_RANGE_FLAG_SKIP, D3D12_TILE_RANGE_FLAG_NONE};
    UINT places[3] = {5, 0, 6}, counts[3] = {1, 1, 1};
    queue->UpdateTileMappings(buffer, 1, &start, &size, pool, 3, kinds, places, counts, D3D12_TILE_MAPPING_FLAG_NONE);
    CHECK(first(0) == 1 && first(1) == 1 && first(2) == first(3) && first(2) == 2 * TILE / 4 + 1);
    D3D12_TILE_RANGE_FLAGS nothing = D3D12_TILE_RANGE_FLAG_NULL;
    count = 1;
    queue->UpdateTileMappings(buffer, 1, &start, nullptr, nullptr, 1, &nothing, nullptr, &count, D3D12_TILE_MAPPING_FLAG_NONE);
    CHECK(first(0) == 1 && first(1) == 0 && first(3) == 2 * TILE / 4 + 1);
    // Places of one resource for another.
    Resource second;
    CHECK(device->CreateReservedResource(&bd, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(second)) == S_OK);
    size.NumTiles = 1;
    queue->CopyTileMappings(second, &start, buffer, &starts[1], &size, D3D12_TILE_MAPPING_FLAG_NONE);
    auto copied = read(second);
    CHECK(copied[0] == 0 && copied[TILE / 4] == 2 * TILE / 4 + 1);

    // --- A texture, whose small levels share tiles ---
    D3D12_RESOURCE_DESC td = {D3D12_RESOURCE_DIMENSION_TEXTURE2D, 0, 256, 256, 1, 9, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0},
                              D3D12_TEXTURE_LAYOUT_64KB_UNDEFINED_SWIZZLE, D3D12_RESOURCE_FLAG_NONE};
    Resource picture;
    CHECK(device->CreateReservedResource(&td, D3D12_RESOURCE_STATE_COMMON, nullptr, OUT(picture)) == S_OK);
    UINT all, levels = 9;
    D3D12_PACKED_MIP_INFO packed;
    D3D12_TILE_SHAPE shape;
    D3D12_SUBRESOURCE_TILING tilings[9];
    device->GetResourceTiling(picture, &all, &packed, &shape, &levels, 0, tilings);
    CHECK(levels == 9 && shape.WidthInTexels == 128 && shape.HeightInTexels == 128 && shape.DepthInTexels == 1);
    CHECK(tilings[0].WidthInTiles == 2 && tilings[0].HeightInTiles == 2 && tilings[1].StartTileIndexInOverallResource == 4);
    CHECK(packed.NumStandardMips >= 2 && packed.NumStandardMips + packed.NumPackedMips == 9 && packed.NumTilesForPackedMips);
    CHECK(all == packed.StartTileIndexInOverallResource + packed.NumTilesForPackedMips && all <= 16);
    CHECK(tilings[8].StartTileIndexInOverallResource == D3D12_PACKED_TILE);
    place = 0;
    queue->UpdateTileMappings(picture, 1, nullptr, nullptr, pool, 1, nullptr, &place, nullptr, D3D12_TILE_MAPPING_FLAG_NONE);
    start = {0, 0, 0, 0}, size = {4, TRUE, 2, 2, 1};
    Resource tail = texture(4, 4, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    run([&](auto *list) {
        list->CopyTiles(picture, &start, &size, from, 0, D3D12_TILE_COPY_FLAG_LINEAR_BUFFER_TO_SWIZZLED_TILED_RESOURCE);
        // Level 6 has 4 rows with 4 texels.
        D3D12_TEXTURE_COPY_LOCATION a = {picture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {from, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.SubresourceIndex = 6, b.PlacedFootprint = {0, {DXGI_FORMAT_R8G8B8A8_UNORM, 4, 4, 1, 256}};
        list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
        D3D12_TEXTURE_COPY_LOCATION to = {tail, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        to.SubresourceIndex = 0;
        list->CopyTextureRegion(&to, 0, 0, 0, &a, nullptr);
    });
    CHECK(read_texture(tail)[5] == 66);
    // The second tile loses its memory, and then the tiles come back in a buffer.
    start.X = 1;
    queue->UpdateTileMappings(picture, 1, &start, nullptr, nullptr, 1, &nothing, nullptr, nullptr, D3D12_TILE_MAPPING_FLAG_NONE);
    start.X = 0;
    Resource back = storage(4 * TILE);
    run([&](auto *list) {
        list->CopyTiles(picture, &start, &size, back, 0, D3D12_TILE_COPY_FLAG_SWIZZLED_TILED_RESOURCE_TO_LINEAR_BUFFER);
    });
    auto got = read(back);
    const UINT words = TILE / 4;
    CHECK(got[0] == 1 && got[words - 1] == words && got[words] == 0 && got[2 * words] == 2 * words + 1 && got[4 * words - 1] == 4 * words);
    // The packed levels go to a buffer and come back.
    start = {0, 0, 0, packed.NumStandardMips}, size = {packed.NumTilesForPackedMips, FALSE};
    run([&](auto *list) {
        list->CopyTiles(picture, &start, &size, back, 0, D3D12_TILE_COPY_FLAG_SWIZZLED_TILED_RESOURCE_TO_LINEAR_BUFFER);
        // Something else in level 6 for a moment.
        D3D12_TEXTURE_COPY_LOCATION a = {picture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX}, b = {from, D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT};
        a.SubresourceIndex = 6, b.PlacedFootprint = {4096, {DXGI_FORMAT_R8G8B8A8_UNORM, 4, 4, 1, 256}};
        list->CopyTextureRegion(&a, 0, 0, 0, &b, nullptr);
        list->CopyTiles(picture, &start, &size, back, 0, D3D12_TILE_COPY_FLAG_LINEAR_BUFFER_TO_SWIZZLED_TILED_RESOURCE);
        D3D12_TEXTURE_COPY_LOCATION to = {tail, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        to.SubresourceIndex = 0;
        list->CopyTextureRegion(&to, 0, 0, 0, &a, nullptr);
    });
    CHECK(read_texture(tail)[5] == 66);
}

static void swap_chain() {
    WNDCLASSA wc = {0, DefWindowProcA, 0, 0, GetModuleHandle(NULL), 0, 0, 0, 0, "swap"};
    RegisterClassA(&wc);
    HWND window = CreateWindowA("swap", "", WS_POPUP, 10, 10, 320, 200, NULL, NULL, wc.hInstance, NULL);
    Ptr<IDXGIFactory4> factory;
    CHECK(CreateDXGIFactory1(OUT(factory)) == S_OK);
    DXGI_SWAP_CHAIN_DESC1 d = {};
    d.Format = DXGI_FORMAT_R8G8B8A8_UNORM, d.SampleDesc.Count = 1, d.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    d.BufferCount = 3, d.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
    Ptr<IDXGISwapChain1> old;
    Ptr<IDXGISwapChain3> chain;
    CHECK(factory->CreateSwapChainForHwnd(queue, window, &d, nullptr, nullptr, &old) == S_OK);
    CHECK(old->QueryInterface(OUT(chain)) == S_OK);
    Ptr<IDXGISwapChain4> newest;
    DXGI_HDR_METADATA_HDR10 light = {};
    CHECK(old->QueryInterface(OUT(newest)) == S_OK);
    CHECK(newest->SetHDRMetaData(DXGI_HDR_METADATA_TYPE_NONE, 0, nullptr) == S_OK);
    CHECK(newest->SetHDRMetaData(DXGI_HDR_METADATA_TYPE_HDR10, sizeof light, &light) == S_OK);
    CHECK(newest->SetHDRMetaData(DXGI_HDR_METADATA_TYPE_HDR10, 1, &light) == E_INVALIDARG);
    Ptr<ID3D12Device> same;
    CHECK(chain->GetDevice(OUT(same)) == S_OK && same.p == device);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    for (UINT frame = 0; frame < 5; frame++) {
        CHECK(chain->GetCurrentBackBufferIndex() == frame % 3);
        Resource back;
        CHECK(chain->GetBuffer(frame % 3, OUT(back)) == S_OK);
        device->CreateRenderTargetView(back, nullptr, start(rtv));
        run([&](auto *list) {
            float green[4] = {0, 1, 0, 1};
            list->ClearRenderTargetView(start(rtv), green, 0, nullptr);
        });
        CHECK(read_texture(back)[0] == 0xff00ff00);
        CHECK(chain->Present(0, 0) == S_OK);
    }
    CHECK(chain->ResizeBuffers(2, 100, 50, DXGI_FORMAT_UNKNOWN, 0) == S_OK && chain->GetCurrentBackBufferIndex() == 0);
    CHECK(chain->GetDesc1(&d) == S_OK && d.Width == 100 && d.Height == 50 && d.BufferCount == 2);
    DestroyWindow(window);
}

/// Tessellation with hull and domain shaders before model 6.
static void tessellation_5() {
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}},
            {{"SV_Position", 0, 1, 3, 0, 15}, {"PLACE", 0, 0, 3, 1, 7}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1, "xyz")}).temps(2);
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
    std::string vs = v.build(), ps = p.build(), hs = dxbc_file("tess_hs"), ds = dxbc_file("tess_ds");
    RootSignature signature = root({numbers(0, 4)});
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {
        signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}, {ds.data(), ds.size()}, {hs.data(), hs.size()}
    };
    d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    d.RasterizerState.CullMode = D3D12_CULL_MODE_BACK;
    d.RasterizerState.DepthClipEnable = TRUE;
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH;
    d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    Resource target = texture(8, 8, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    uint32_t constants[4] = {bits(2.0f), bits(2.0f), 0, 0};
    auto draw = [&](const std::function<void(ID3D12GraphicsCommandList *)> &how) {
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
            list->IASetPrimitiveTopology((D3D_PRIMITIVE_TOPOLOGY)(D3D_PRIMITIVE_TOPOLOGY_1_CONTROL_POINT_PATCHLIST + 2));
            D3D12_VIEWPORT viewport = {0, 0, 8, 8, 0, 1};
            D3D12_RECT rect = {0, 0, 8, 8};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            how(list);
        });
        auto t = read_texture(target);
        auto at = [&](int x, int y) { return (const float *)&t[(y * 8 + x) * 4]; };
        auto close = [](float a, float b) { return a - b < 0.01f && b - a < 0.01f; };
        CHECK(close(at(1, 6)[0], 0.25f) && close(at(1, 6)[1], 0.5f) && close(at(1, 6)[2], 0.25f));
        CHECK(close(at(5, 2)[0], 0.25f) && close(at(5, 2)[1], 0.5f) && close(at(5, 2)[2], 0.5f));
        CHECK(at(1, 1)[0] == 0 && at(1, 1)[1] == 0 && at(1, 1)[2] == 0);
    };
    draw([](auto *list) { list->DrawInstanced(6, 1, 0, 0); });
    draw([](auto *list) { list->DrawInstanced(6, 2, 0, 0); });
    D3D12_INDIRECT_ARGUMENT_DESC indirect_argument = {D3D12_INDIRECT_ARGUMENT_TYPE_DRAW};
    D3D12_COMMAND_SIGNATURE_DESC description = {16, 1, &indirect_argument};
    Ptr<ID3D12CommandSignature> indirect;
    CHECK(device->CreateCommandSignature(&description, nullptr, OUT(indirect)) == S_OK);
    uint32_t command[4] = {6, 1, 0, 0};
    Resource command_buffer = upload(command, sizeof(command));
    draw([&](auto *list) { list->ExecuteIndirect(indirect, 1, command_buffer, 0, nullptr, 0); });

    // The vertices that tessellation makes also go to stream output buffers.
    D3D12_SO_DECLARATION_ENTRY stream_entries[] = {
        {0, "SV_Position", 0, 0, 4, 0},
        {0, "PLACE", 0, 0, 3, 0},
    };
    UINT stream_strides[] = {32};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC stream_desc = d;
    stream_desc.StreamOutput = {stream_entries, 2, stream_strides, 1, 0};
    Pipeline streamed;
    CHECK(device->CreateGraphicsPipelineState(&stream_desc, OUT(streamed)) == S_OK);
    Resource vertices_out = storage(4096), filled = storage(4);
    uint32_t zero[1] = {};
    Resource zero_buffer = upload(zero, sizeof(zero));
    run([&](auto *list) {
        D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
        float black[4] = {};
        list->ClearRenderTargetView(rt, black, 0, nullptr);
        list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(streamed);
        list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
        list->IASetPrimitiveTopology((D3D_PRIMITIVE_TOPOLOGY)(D3D_PRIMITIVE_TOPOLOGY_1_CONTROL_POINT_PATCHLIST + 2));
        D3D12_VIEWPORT viewport = {0, 0, 8, 8, 0, 1};
        D3D12_RECT rect = {0, 0, 8, 8};
        list->RSSetViewports(1, &viewport);
        list->RSSetScissorRects(1, &rect);
        list->CopyBufferRegion(filled, 0, zero_buffer, 0, 4);
        D3D12_STREAM_OUTPUT_BUFFER_VIEW view = {
            vertices_out->GetGPUVirtualAddress(), 4096, filled->GetGPUVirtualAddress(),
        };
        list->SOSetTargets(0, 1, &view);
        list->DrawInstanced(6, 2, 0, 0);
    });
    auto vertices = read(vertices_out);
    uint32_t count = read(filled)[0];
    CHECK(count == 72 * 32);
    for (UINT i = 0; i < 72; i++) {
        const float *v = (const float *)&vertices[i * 8];
        CHECK(v[0] >= -1.01f && v[0] <= 1.01f && v[1] >= -1.01f && v[1] <= 1.01f);
        CHECK(v[4] > 0.24f && v[4] < 0.26f && v[5] > 0.49f && v[5] < 0.51f);
        CHECK((v[6] > 0.24f && v[6] < 0.26f) || (v[6] > 0.49f && v[6] < 0.51f));
    }
    auto drawn = read_texture(target);
    auto at_drawn = [&](int x, int y) { return (const float *)&drawn[(y * 8 + x) * 4]; };
    CHECK(at_drawn(1, 6)[0] > 0.24f && at_drawn(1, 6)[0] < 0.26f && at_drawn(1, 6)[1] > 0.49f && at_drawn(1, 6)[1] < 0.51f);
    CHECK(at_drawn(5, 2)[0] > 0.24f && at_drawn(5, 2)[0] < 0.26f && at_drawn(5, 2)[1] > 0.49f && at_drawn(5, 2)[1] < 0.51f);

    D3D12_GRAPHICS_PIPELINE_STATE_DESC no_draw_desc = stream_desc;
    no_draw_desc.StreamOutput.RasterizedStream = D3D12_SO_NO_RASTERIZED_STREAM;
    Pipeline streamed_no_draw;
    CHECK(device->CreateGraphicsPipelineState(&no_draw_desc, OUT(streamed_no_draw)) == S_OK);
    run([&](auto *list) {
        list->CopyBufferRegion(filled, 0, zero_buffer, 0, 4);
        list->SetGraphicsRootSignature(signature);
        list->SetPipelineState(streamed_no_draw);
        list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
        list->IASetPrimitiveTopology((D3D_PRIMITIVE_TOPOLOGY)(D3D_PRIMITIVE_TOPOLOGY_1_CONTROL_POINT_PATCHLIST + 2));
        D3D12_STREAM_OUTPUT_BUFFER_VIEW view = {
            vertices_out->GetGPUVirtualAddress(), 4096, filled->GetGPUVirtualAddress(),
        };
        list->SOSetTargets(0, 1, &view);
        list->DrawInstanced(6, 2, 0, 0);
    });
    CHECK(read(filled)[0] == 72 * 32);
}

/// Tessellation into points, which are drawn with a vertex shader made from the domain shader.
static void tessellation_points() {
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    RootSignature signature = root({numbers(0, 4)});
    Resource target = texture(32, 32, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    auto make = [&](const char *hull, const char *domain) {
        std::string hs = dxbc_file(hull), ds = dxbc_file(domain);
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}, {ds.data(), ds.size()}, {hs.data(), hs.size()}};
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.RasterizerState.DepthClipEnable = TRUE;
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH;
        d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM, d.SampleDesc.Count = 1;
        Pipeline p;
        CHECK(device->CreateGraphicsPipelineState(&d, OUT(p)) == S_OK);
        return p;
    };
    Pipeline triangles = make("tess_point_tri_hs", "tess_point_tri_ds");
    Pipeline quads = make("tess_point_quad_hs", "tess_point_quad_ds");
    auto draw = [&](ID3D12PipelineState *pipeline, UINT corners, float factor) {
        uint32_t constants[4] = {bits(factor), bits(factor), 0, bits(0.25f)};
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
            list->IASetPrimitiveTopology((D3D_PRIMITIVE_TOPOLOGY)(D3D_PRIMITIVE_TOPOLOGY_1_CONTROL_POINT_PATCHLIST + corners - 1));
            D3D12_VIEWPORT viewport = {0, 0, 32, 32, 0, 1};
            D3D12_RECT rect = {0, 0, 32, 32};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            list->DrawInstanced(corners, 1, 0, 0);
        });
        return read_texture(target);
    };
    const int tri_expected[7][2] = {
        {255, 0}, {0, 255}, {0, 0}, {128, 128}, {128, 0}, {0, 128}, {85, 85},
    };
    const int quad_expected[9][2] = {
        {0, 0}, {128, 0}, {255, 0}, {0, 128}, {128, 128}, {255, 128}, {0, 255}, {128, 255}, {255, 255},
    };
    auto check = [&](const std::vector<uint32_t> &pixels, const int expected[][2], int count) {
        bool seen[9] = {};
        for (uint32_t pixel : pixels) {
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
    check(draw(triangles, 3, 2), tri_expected, 7);
    check(draw(quads, 4, 2), quad_expected, 9);
    auto colors = [&](const std::vector<uint32_t> &pixels, int expected) {
        std::vector<uint32_t> all;
        for (uint32_t pixel : pixels) {
            if (pixel != 0 && std::find(all.begin(), all.end(), pixel) == all.end()) {
                all.push_back(pixel);
            }
        }
        CHECK((int)all.size() == expected);
    };
    colors(draw(triangles, 3, 3), 12);
    colors(draw(quads, 4, 3), 16);
}

/// Isoline tessellation into points and lines.
static void tessellation_lines() {
    Shader v{VERTEX, {{"SV_VertexID", 0, 6, 1, 0, 0x101}}, {{"SV_Position", 0, 1, 3, 0, 15}}};
    v.op(96, {to(INPUTS, 0, "x")}, {6});
    v.op(103, {to(OUTPUT, 0)}, {1}).temps(1);
    v.op(MOV, {to(OUTPUT, 0), flt(0, 0, 0, 1)}).op(RET);
    Shader p{PIXEL, {{"TEXCOORD", 0, 0, 3, 0, 7}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 0)}).op(101, {to(OUTPUT, 0)});
    p.op(MOV, {to(OUTPUT, 0, "xyz"), from(INPUTS, 0, "xyz")}).op(MOV, {to(OUTPUT, 0, "w"), flt(1)}).op(RET);
    std::string vs = v.build(), ps = p.build(), ds = dxbc_file("iso_ds");
    RootSignature signature = root({numbers(0, 4)});
    Resource target = texture(9, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto rtv = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    device->CreateRenderTargetView(target, nullptr, start(rtv));
    auto make = [&](const char *hull, bool stream = false) {
        std::string hs = dxbc_file(hull);
        D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}, {ps.data(), ps.size()}, {ds.data(), ds.size()}, {hs.data(), hs.size()}};
        D3D12_SO_DECLARATION_ENTRY entry = {0, "TEXCOORD", 0, 0, 3, 0};
        UINT stride = 12;
        if (stream) d.StreamOutput = {&entry, 1, &stride, 1, D3D12_SO_NO_RASTERIZED_STREAM};
        d.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, d.SampleMask = ~0u;
        d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
        d.RasterizerState.DepthClipEnable = TRUE;
        d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH;
        d.NumRenderTargets = 1, d.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM, d.SampleDesc.Count = 1;
        Pipeline p;
        CHECK(device->CreateGraphicsPipelineState(&d, OUT(p)) == S_OK);
        return p;
    };
    Pipeline points = make("iso_point_hs"), lines = make("iso_line_hs");
    Pipeline stream = make("iso_line_hs", true);
    Resource output = storage(2048), count = storage(8);
    uint64_t zero = 0;
    Resource reset = upload(&zero, 8);
    for (UINT room : {2048u, 204u}) {
        run([&](auto *list) {
            uint32_t constants[] = {bits(2), bits(2), 0, bits(0.25f)};
            list->CopyBufferRegion(count, 0, reset, 0, 8);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(stream);
            list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
            list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST);
            D3D12_STREAM_OUTPUT_BUFFER_VIEW view = {output->GetGPUVirtualAddress(), room, count->GetGPUVirtualAddress()};
            list->SOSetTargets(0, 1, &view);
            list->DrawInstanced(36, 1, 0, 0);
        });
        auto values = read(output);
        CHECK(read(count)[0] == (room == 2048 ? 18 * 8 * 12 : 192));
        CHECK(values[0] == 0 && values[3] == bits(0.5f) && values[6] == bits(0.5f) && values[9] == bits(1.0f));
        CHECK(values[13] == bits(0.5f));
    }
    auto draw = [&](ID3D12PipelineState *pipeline, float density, float detail, UINT patches = 1) {
        uint32_t constants[4] = {bits(density), bits(detail), 0, bits(0.25f)};
        run([&](auto *list) {
            D3D12_CPU_DESCRIPTOR_HANDLE rt = start(rtv);
            float black[4] = {};
            list->ClearRenderTargetView(rt, black, 0, nullptr);
            list->OMSetRenderTargets(1, &rt, FALSE, nullptr);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            list->SetGraphicsRoot32BitConstants(0, 4, constants, 0);
            list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_2_CONTROL_POINT_PATCHLIST);
            D3D12_VIEWPORT viewport = {0, 0, 9, 8, 0, 1};
            D3D12_RECT rect = {0, 0, 9, 8};
            list->RSSetViewports(1, &viewport);
            list->RSSetScissorRects(1, &rect);
            list->DrawInstanced(2 * patches, 1, 0, 0);
        });
        return read_texture(target);
    };
    auto same = [](uint32_t pixel, int red, int green, int blue) {
        return abs((int)(pixel & 0xff) - red) <= 2 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && abs((int)(pixel >> 16 & 0xff) - blue) <= 2 && (pixel >> 24) == 255;
    };
    auto soft = [](uint32_t pixel, int red, int green, int blue) {
        return abs((int)(pixel & 0xff) - red) <= 4 && abs((int)(pixel >> 8 & 0xff) - green) <= 2
            && abs((int)(pixel >> 16 & 0xff) - blue) <= 2 && (pixel >> 24) == 255;
    };
    auto points_out = draw(points, 2, 2);
    CHECK(draw(points, 2, 2, 35) == points_out);
    CHECK(draw(points, 0, 2) == std::vector<uint32_t>(72));
    CHECK(draw(lines, 2, 0) == std::vector<uint32_t>(72));
    int lit = 0;
    for (uint32_t pixel : points_out) {
        lit += pixel != 0;
    }
    CHECK(lit == 6);
    CHECK(same(points_out[0 * 9 + 0], 0, 0, 64) && same(points_out[0 * 9 + 4], 128, 0, 64)
          && same(points_out[0 * 9 + 8], 255, 0, 64));
    CHECK(same(points_out[4 * 9 + 0], 0, 128, 64) && same(points_out[4 * 9 + 4], 128, 128, 64)
          && same(points_out[4 * 9 + 8], 255, 128, 64));

    auto lines_out = draw(lines, 2, 2);
    lit = 0;
    for (int y = 0; y < 8; y++) {
        int row = 0;
        for (int x = 0; x < 9; x++) {
            uint32_t pixel = lines_out[y * 9 + x];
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
}

/// Stream output from a vertex shader of model 5, with a gap in the outputs.
static void stream_output_5() {
    Shader v{VERTEX, {{"PLACE", 0, 0, 3, 0, 0xf0f}, {"PARTS", 0, 0, 1, 1, 0xf0f}},
            {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(86, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    std::string vs = v.build();
    RootSignature signature = root({numbers(0, 4)});
    D3D12_INPUT_ELEMENT_DESC elements[] = {
        {"PLACE", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0},
        {"PARTS", 0, DXGI_FORMAT_R10G10B10A2_UINT, 0, D3D12_APPEND_ALIGNED_ELEMENT},
    };
    D3D12_SO_DECLARATION_ENTRY entries[] = {
        {0, "COLOR", 0, 1, 2, 0},
        {0, "SV_Position", 0, 0, 4, 1},
    };
    UINT strides[] = {8, 16};
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {signature, {vs.data(), vs.size()}};
    d.StreamOutput = {entries, 2, strides, 2, D3D12_SO_NO_RASTERIZED_STREAM};
    d.SampleMask = ~0u;
    d.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    d.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    d.InputLayout = {elements, 2};
    d.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    d.SampleDesc.Count = 1;
    Pipeline pipeline;
    CHECK(device->CreateGraphicsPipelineState(&d, OUT(pipeline)) == S_OK);
    struct Vertex { float place[4]; uint32_t parts; };
    Vertex vertices[3] = {};
    float places[3][4] = {{-1, 1, 0, 1}, {1, 1, 0, 1}, {0, -1, 0, 1}};
    for (int i = 0; i < 3; i++) {
        memcpy(vertices[i].place, places[i], sizeof(places[i]));
        vertices[i].parts = 1 | 2u << 10 | 3u << 20 | 4u << 30;
    }
    Resource input = upload(vertices, sizeof(vertices));
    Resource colors = storage(64), positions = storage(128), counts = storage(16);
    uint32_t zero[4] = {};
    Resource zero_buffer = upload(zero, sizeof(zero));
    auto draw = [&](const std::function<void(ID3D12GraphicsCommandList *)> &how) {
        run([&](auto *list) {
            list->CopyBufferRegion(counts, 0, zero_buffer, 0, 16);
            list->SetGraphicsRootSignature(signature);
            list->SetPipelineState(pipeline);
            D3D12_VERTEX_BUFFER_VIEW vb = {input->GetGPUVirtualAddress(), sizeof(vertices), sizeof(Vertex)};
            list->IASetVertexBuffers(0, 1, &vb);
            list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            UINT64 at = counts->GetGPUVirtualAddress();
            D3D12_STREAM_OUTPUT_BUFFER_VIEW views[] = {
                {colors->GetGPUVirtualAddress(), 64, at},
                {positions->GetGPUVirtualAddress(), 128, at + 4},
            };
            list->SOSetTargets(0, 2, views);
            how(list);
        });
        auto c = read(colors), p = read(positions), filled = read(counts);
        for (int i = 0; i < 3; i++) CHECK(c[i * 2] == bits(2.0f) && c[i * 2 + 1] == bits(3.0f));
        for (int i = 0; i < 3; i++) for (int j = 0; j < 4; j++) CHECK(p[i * 4 + j] == bits(places[i][j]));
        CHECK(filled[0] == 3 * 8 && filled[1] == 3 * 16);
    };
    draw([](auto *list) { list->DrawInstanced(3, 1, 0, 0); });
    D3D12_INDIRECT_ARGUMENT_DESC indirect_argument = {D3D12_INDIRECT_ARGUMENT_TYPE_DRAW};
    D3D12_COMMAND_SIGNATURE_DESC description = {16, 1, &indirect_argument};
    Ptr<ID3D12CommandSignature> indirect;
    CHECK(device->CreateCommandSignature(&description, nullptr, OUT(indirect)) == S_OK);
    uint32_t command[4] = {3, 1, 0, 0};
    Resource command_buffer = upload(command, sizeof(command));
    draw([&](auto *list) { list->ExecuteIndirect(indirect, 1, command_buffer, 0, nullptr, 0); });
}

struct DebugCallbackState {
    int count;
    std::string description;
};
static void __stdcall debug_message(
    D3D12_MESSAGE_CATEGORY, D3D12_MESSAGE_SEVERITY, D3D12_MESSAGE_ID, const char *description, void *context
) {
    auto *state = (DebugCallbackState *)context;
    state->count++;
    state->description = description ? description : "";
}

/// The debug layer, its information queue and its device.
/// Whether the debug layer stored a message with this id.
static bool debug_has_message(ID3D12InfoQueue *queue, D3D12_MESSAGE_ID id) {
    UINT64 count = queue->GetNumStoredMessages();
    for (UINT64 i = 0; i < count; i++) {
        SIZE_T length = 0;
        if (queue->GetMessage(i, nullptr, &length) != S_FALSE) continue;
        std::vector<uint8_t> storage(length);
        auto *message = (D3D12_MESSAGE *)storage.data();
        if (queue->GetMessage(i, message, &length) == S_OK && message->ID == id) return true;
    }
    return false;
}

static void debug_layer() {
    Ptr<ID3D12Debug> debug;
    CHECK(D3D12GetDebugInterface(__uuidof(ID3D12Debug), (void **)&debug.p) == S_OK && debug.p);
    debug->EnableDebugLayer();
    Ptr<ID3D12Debug1> debug1;
    Ptr<ID3D12Debug2> debug2;
    Ptr<ID3D12Debug3> debug3;
    Ptr<ID3D12Debug4> debug4;
    Ptr<ID3D12Debug5> debug5;
    CHECK(debug->QueryInterface(OUT(debug1)) == S_OK);
    CHECK(debug->QueryInterface(OUT(debug2)) == S_OK);
    CHECK(debug->QueryInterface(OUT(debug3)) == S_OK);
    CHECK(debug->QueryInterface(OUT(debug4)) == S_OK);
    CHECK(debug->QueryInterface(OUT(debug5)) == S_OK);
    debug1->SetEnableGPUBasedValidation(TRUE);
    debug1->SetEnableSynchronizedCommandQueueValidation(FALSE);
    debug2->SetGPUBasedValidationFlags(D3D12_GPU_BASED_VALIDATION_FLAGS_NONE);
    debug3->SetEnableGPUBasedValidation(FALSE);
    debug4->DisableDebugLayer();
    debug5->SetEnableAutoName(TRUE);

    Ptr<ID3D12DebugDevice> debug_device;
    Ptr<ID3D12DebugDevice1> debug_device1;
    Ptr<ID3D12DebugDevice2> debug_device2;
    CHECK(device->QueryInterface(OUT(debug_device)) == S_OK);
    CHECK(device->QueryInterface(OUT(debug_device1)) == S_OK);
    CHECK(device->QueryInterface(OUT(debug_device2)) == S_OK);
    CHECK(debug_device->SetFeatureMask(D3D12_DEBUG_FEATURE_CONSERVATIVE_RESOURCE_STATE_TRACKING) == S_OK);
    CHECK(debug_device->GetFeatureMask() == D3D12_DEBUG_FEATURE_CONSERVATIVE_RESOURCE_STATE_TRACKING);
    CHECK(debug_device->ReportLiveDeviceObjects(D3D12_RLDO_SUMMARY) == S_OK);
    float slowdown = 1.0f;
    CHECK(debug_device1->SetDebugParameter(D3D12_DEBUG_DEVICE_PARAMETER_GPU_SLOWDOWN_PERFORMANCE_FACTOR, &slowdown, sizeof(slowdown)) == S_OK);
    slowdown = 0;
    CHECK(debug_device1->GetDebugParameter(D3D12_DEBUG_DEVICE_PARAMETER_GPU_SLOWDOWN_PERFORMANCE_FACTOR,
                                          &slowdown, sizeof(slowdown)) == S_OK && slowdown == 1.0f);
    CHECK(debug_device1->GetDebugParameter(D3D12_DEBUG_DEVICE_PARAMETER_GPU_SLOWDOWN_PERFORMANCE_FACTOR,
                                          &slowdown, 1) == E_INVALIDARG);
    CHECK(debug_device2->GetFeatureMask() == D3D12_DEBUG_FEATURE_CONSERVATIVE_RESOURCE_STATE_TRACKING);

    Ptr<ID3D12InfoQueue> queue;
    Ptr<ID3D12InfoQueue1> queue1;
    CHECK(device->QueryInterface(OUT(queue)) == S_OK);
    CHECK(device->QueryInterface(OUT(queue1)) == S_OK);
    CHECK(queue->GetMessageCountLimit() == 1024);
    queue->ClearStoredMessages();
    Resource live = ::storage(64);
    CHECK(debug_device->ReportLiveDeviceObjects(D3D12_RLDO_SUMMARY | D3D12_RLDO_DETAIL) == S_OK);
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_LIVE_OBJECT_SUMMARY));
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_LIVE_RESOURCE));
    CHECK(queue->SetMessageCountLimit(2) == S_OK);
    queue->ClearStoredMessages();
    CHECK(queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_WARNING, "first") == S_OK);
    CHECK(queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_ERROR, "second") == S_OK);
    CHECK(queue->GetNumStoredMessages() == 2 && queue->GetNumMessagesAllowedByStorageFilter() == 2);
    CHECK(queue->GetNumMessagesDeniedByStorageFilter() == 0);
    SIZE_T length = 0;
    CHECK(queue->GetMessage(0, nullptr, &length) == S_FALSE && length > sizeof(D3D12_MESSAGE));
    std::vector<uint8_t> storage(length);
    auto *message = (D3D12_MESSAGE *)storage.data();
    CHECK(queue->GetMessage(0, message, &length) == S_OK);
    CHECK(message->Category == D3D12_MESSAGE_CATEGORY_APPLICATION_DEFINED);
    CHECK(message->Severity == D3D12_MESSAGE_SEVERITY_WARNING);
    CHECK(message->pDescription && !strcmp(message->pDescription, "first"));
    CHECK(queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_INFO, "third") == S_OK);
    CHECK(queue->GetNumStoredMessages() == 2 && queue->GetNumMessagesDiscardedByMessageCountLimit() == 1);
    CHECK(queue->GetNumStoredMessagesAllowedByRetrievalFilter() == 2);
    CHECK(queue->SetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_ERROR, TRUE) == S_OK);
    CHECK(queue->GetBreakOnSeverity(D3D12_MESSAGE_SEVERITY_ERROR) != 0);
    queue->SetMuteDebugOutput(TRUE);
    CHECK(queue->GetMuteDebugOutput() != 0);
    queue->SetMuteDebugOutput(FALSE);
    CHECK(queue->PushEmptyStorageFilter() == S_OK && queue->GetStorageFilterStackSize() == 1);
    queue->PopStorageFilter();
    CHECK(queue->GetStorageFilterStackSize() == 0);
    CHECK(queue->PushEmptyRetrievalFilter() == S_OK && queue->GetRetrievalFilterStackSize() == 1);
    queue->PopRetrievalFilter();
    CHECK(queue->GetRetrievalFilterStackSize() == 0);
    D3D12_MESSAGE_SEVERITY warning = D3D12_MESSAGE_SEVERITY_WARNING;
    D3D12_INFO_QUEUE_FILTER filter = {};
    filter.DenyList.NumSeverities = 1;
    filter.DenyList.pSeverityList = &warning;
    queue->ClearStoredMessages();
    CHECK(queue->AddStorageFilterEntries(&filter) == S_OK);
    CHECK(queue->AddApplicationMessage(warning, "denied") == S_OK);
    CHECK(queue->GetNumStoredMessages() == 0 && queue->GetNumMessagesDeniedByStorageFilter() == 1);
    CHECK(queue->PushCopyOfStorageFilter() == S_OK);
    queue->ClearStorageFilter();
    queue->AddApplicationMessage(warning, "allowed");
    queue->PopStorageFilter();
    queue->AddApplicationMessage(warning, "denied again");
    queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_INFO, "visible");
    CHECK(queue->GetNumStoredMessages() == 2);
    CHECK(queue->PushRetrievalFilter(&filter) == S_OK);
    CHECK(queue->GetNumStoredMessagesAllowedByRetrievalFilter() == 1);
    length = 0;
    queue->GetRetrievalFilter(nullptr, &length);
    CHECK(length >= sizeof(filter) + sizeof(warning));
    storage.resize(length);
    auto *saved = (D3D12_INFO_QUEUE_FILTER *)storage.data();
    CHECK(queue->GetRetrievalFilter(saved, &length) == S_OK && saved->DenyList.pSeverityList
          && saved->DenyList.pSeverityList[0] == warning);
    length = storage.size();
    message = (D3D12_MESSAGE *)storage.data();
    CHECK(queue->GetMessage(0, message, &length) == S_OK && !strcmp(message->pDescription, "visible"));
    queue->PopRetrievalFilter();
    queue->ClearStorageFilter();

    queue->ClearStoredMessages();
    DebugCallbackState callback = {};
    DWORD cookie = 0;
    CHECK(queue1->RegisterMessageCallback(debug_message, D3D12_MESSAGE_CALLBACK_FLAG_NONE, &callback, &cookie) == S_OK && cookie);
    CHECK(queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_INFO, "callback") == S_OK);
    CHECK(callback.count == 1 && callback.description == "callback");
    CHECK(queue1->UnregisterMessageCallback(cookie) == S_OK);
    CHECK(queue->AddApplicationMessage(D3D12_MESSAGE_SEVERITY_INFO, "quiet") == S_OK);
    CHECK(callback.count == 1);
}

/// The debug layer reports draws and dispatches with a missing or wrong root signature.
static void debug_checks() {
    Ptr<ID3D12Debug> debug;
    CHECK(D3D12GetDebugInterface(__uuidof(ID3D12Debug), (void **)&debug.p) == S_OK && debug.p);
    debug->EnableDebugLayer();
    Ptr<ID3D12Debug4> debug4;
    CHECK(debug->QueryInterface(OUT(debug4)) == S_OK);
    Ptr<ID3D12InfoQueue> queue;
    CHECK(device->QueryInterface(OUT(queue)) == S_OK);
    UINT64 limit = queue->GetMessageCountLimit();
    queue->SetMessageCountLimit(1024);
    auto record = [&](const std::function<void(ID3D12GraphicsCommandList *)> &commands) {
        Ptr<ID3D12CommandAllocator> allocator;
        List list;
        CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, OUT(allocator)) == S_OK);
        CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, OUT(list)) == S_OK);
        commands(list);
        CHECK(list->Close() == S_OK);
    };

    Shader c{COMPUTE};
    c.threads(1, 1, 1).op(RET);
    RootSignature one = root({numbers(0, 4)});
    RootSignature two = root({numbers(1, 4)});
    RootSignature same = root({numbers(0, 4)});
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    RootSignature with_table = root({table(&range, 1)});
    RootSignature views = root({address(D3D12_ROOT_PARAMETER_TYPE_CBV, 0), address(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
                                address(D3D12_ROOT_PARAMETER_TYPE_UAV, 2)});
    Pipeline pipeline = compute(one, c);
    queue->ClearStoredMessages();
    record([&](auto *list) { list->Dispatch(1, 1, 1); });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_PIPELINE_STATE_NOT_SET));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(pipeline);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DISPATCH_ROOT_SIGNATURE_NOT_SET));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(pipeline);
        list->SetComputeRootSignature(two);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DISPATCH_ROOT_SIGNATURE_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(pipeline);
        list->SetComputeRootSignature(same);
        list->Dispatch(1, 1, 1);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DISPATCH_ROOT_SIGNATURE_MISMATCH));

    Shader v{VERTEX, {{"PLACE", 0, 0, 3, 0, 0xf0f}, {"PARTS", 0, 0, 1, 1, 0xf0f}},
            {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(86, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 1)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    RootSignature graphics = root({numbers(0, 4)});
    RootSignature other = root({numbers(1, 4)});
    RootSignature same_graphics = root({numbers(0, 4)});
    D3D12_INPUT_ELEMENT_DESC elements[] = {
        {"PLACE", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0},
        {"PARTS", 0, DXGI_FORMAT_R10G10B10A2_UINT, 0, D3D12_APPEND_ALIGNED_ELEMENT},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC gd = {graphics, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    gd.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, gd.SampleMask = ~0u;
    gd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, gd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    gd.InputLayout = {elements, 2};
    gd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    gd.NumRenderTargets = 1, gd.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, gd.SampleDesc.Count = 1;
    Pipeline drawing;
    CHECK(device->CreateGraphicsPipelineState(&gd, OUT(drawing)) == S_OK);
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_ROOT_SIGNATURE_NOT_SET));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(other);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_ROOT_SIGNATURE_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_ROOT_SIGNATURE_MISMATCH));

    // The buffers that a draw uses.
    Resource vertices = storage(256);
    Resource picture = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE, 2, 2);
    Resource single_picture = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    Resource copy_source = storage(64), copy_dest = storage(64);
    Resource texture_source = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    Resource texture_dest = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    D3D12_VERTEX_BUFFER_VIEW good_vertices = {vertices->GetGPUVirtualAddress(), 256, 20};
    D3D12_VERTEX_BUFFER_VIEW narrow_vertices = {vertices->GetGPUVirtualAddress(), 256, 8};
    D3D12_INDEX_BUFFER_VIEW short_index = {vertices->GetGPUVirtualAddress(), 2, DXGI_FORMAT_R16_UINT};
    D3D12_INDEX_BUFFER_VIEW bad_format = {vertices->GetGPUVirtualAddress(), 256, DXGI_FORMAT_R8_UINT};
    D3D12_INDEX_BUFFER_VIEW good_index = {vertices->GetGPUVirtualAddress(), 256, DXGI_FORMAT_R16_UINT};
    Resource render_target = texture(8, 8, DXGI_FORMAT_R32G32B32A32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto render_targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    D3D12_CPU_DESCRIPTOR_HANDLE rtv = start(render_targets);
    device->CreateRenderTargetView(render_target, nullptr, rtv);
    Resource depth_target = texture(8, 8, DXGI_FORMAT_D32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto depth_targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    D3D12_CPU_DESCRIPTOR_HANDLE dsv = start(depth_targets);
    device->CreateDepthStencilView(depth_target, nullptr, dsv);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC gdd = gd;
    gdd.DSVFormat = DXGI_FORMAT_D32_FLOAT;
    gdd.NumRenderTargets = 0;
    gdd.RTVFormats[0] = DXGI_FORMAT_UNKNOWN;
    gdd.DepthStencilState.DepthEnable = TRUE;
    gdd.DepthStencilState.DepthWriteMask = D3D12_DEPTH_WRITE_MASK_ALL;
    gdd.DepthStencilState.DepthFunc = D3D12_COMPARISON_FUNC_LESS;
    Pipeline depth_drawing;
    CHECK(device->CreateGraphicsPipelineState(&gdd, OUT(depth_drawing)) == S_OK);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC gdd_off = gdd;
    gdd_off.DepthStencilState.DepthEnable = FALSE;
    gdd_off.DepthStencilState.StencilEnable = FALSE;
    Pipeline depth_ignored;
    CHECK(device->CreateGraphicsPipelineState(&gdd_off, OUT(depth_ignored)) == S_OK);
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_VERTEX_BUFFER_NOT_SET));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &narrow_vertices);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_VERTEX_BUFFER_STRIDE_TOO_SMALL));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_VERTEX_BUFFER_NOT_SET));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_VERTEX_BUFFER_STRIDE_TOO_SMALL));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_NOT_SET));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetIndexBuffer(&bad_format);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_FORMAT_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetIndexBuffer(&short_index);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_TOO_SMALL));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetIndexBuffer(&good_index);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_NOT_SET));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_FORMAT_INVALID));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DRAW_INDEX_BUFFER_TOO_SMALL));

    auto transition = [](ID3D12Resource *resource, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after,
                         UINT subresource = D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES) {
        D3D12_RESOURCE_BARRIER b = {};
        b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
        b.Transition.pResource = resource;
        b.Transition.Subresource = subresource;
        b.Transition.StateBefore = before;
        b.Transition.StateAfter = after;
        return b;
    };
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(vertices, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(vertices, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(vertices, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(vertices, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                                                   D3D12_RESOURCE_STATE_INDEX_BUFFER);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    // After a transition back to COMMON, any before state is allowed as a promotion.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(vertices, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(vertices, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        D3D12_RESOURCE_BARRIER third = transition(vertices, D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER,
                                                  D3D12_RESOURCE_STATE_INDEX_BUFFER);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));

    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                                   D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, 0);
        D3D12_RESOURCE_BARRIER third = transition(picture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                                  D3D12_RESOURCE_STATE_COPY_SOURCE, 0);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, 0);
        D3D12_RESOURCE_BARRIER third = transition(picture, D3D12_RESOURCE_STATE_COPY_SOURCE,
                                                  D3D12_RESOURCE_STATE_COPY_DEST, 0);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, 0);
        D3D12_RESOURCE_BARRIER third = transition(picture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                                  D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(picture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON);
        D3D12_RESOURCE_BARRIER third = transition(picture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                                  D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));

    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER first = transition(single_picture, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER second = transition(single_picture, D3D12_RESOURCE_STATE_COPY_DEST,
                                                   D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, 0);
        D3D12_RESOURCE_BARRIER third = transition(single_picture, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                                                  D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &first);
        list->ResourceBarrier(1, &second);
        list->ResourceBarrier(1, &third);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RESOURCE_BARRIER_BEFORE_AFTER_MISMATCH));

    // The states of the buffers that a draw reads.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(vertices, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(vertices, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(vertices, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetIndexBuffer(&good_index);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(vertices, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_GENERIC_READ);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetIndexBuffer(&good_index);
        list->DrawIndexedInstanced(3, 1, 0, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The states of render targets used by drawing and clearing.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    float clear_color[4] = {0, 0, 0, 1};
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        list->ClearRenderTargetView(rtv, clear_color, 0, nullptr);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->ClearRenderTargetView(rtv, clear_color, 0, nullptr);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The states of depth stencil targets used by drawing and clearing.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(0, nullptr, FALSE, &dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_DEPTH_WRITE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(0, nullptr, FALSE, &dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_ignored);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(0, nullptr, FALSE, &dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        list->ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, 1.0f, 0, 0, nullptr);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_DEPTH_WRITE);
        list->ResourceBarrier(1, &b);
        list->ClearDepthStencilView(dsv, D3D12_CLEAR_FLAG_DEPTH, 1.0f, 0, 0, nullptr);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // Targets whose format or sample count differs from the pipeline state.
    Resource other_target = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    auto other_targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    D3D12_CPU_DESCRIPTOR_HANDLE other_rtv = start(other_targets);
    device->CreateRenderTargetView(other_target, nullptr, other_rtv);
    Resource msaa_target = texture(8, 8, DXGI_FORMAT_R32G32B32A32_FLOAT,
                                  D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, 1, 1, 2);
    auto msaa_targets = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1);
    D3D12_CPU_DESCRIPTOR_HANDLE msaa_rtv = start(msaa_targets);
    device->CreateRenderTargetView(msaa_target, nullptr, msaa_rtv);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC msaa_desc = gd;
    msaa_desc.SampleDesc.Count = 2;
    Pipeline msaa_drawing;
    CHECK(device->CreateGraphicsPipelineState(&msaa_desc, OUT(msaa_drawing)) == S_OK);
    Resource other_depth = texture(8, 8, DXGI_FORMAT_D24_UNORM_S8_UINT, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL);
    auto other_depths = heap(D3D12_DESCRIPTOR_HEAP_TYPE_DSV, 1);
    D3D12_CPU_DESCRIPTOR_HANDLE other_dsv = start(other_depths);
    device->CreateDepthStencilView(other_depth, nullptr, other_dsv);
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(other_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &other_rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_FORMAT_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_FORMAT_MISMATCH_PIPELINE_STATE));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_SAMPLE_DESC_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(msaa_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &msaa_rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_SAMPLE_DESC_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(msaa_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(msaa_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &msaa_rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_SAMPLE_DESC_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_DEPTH_WRITE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(0, nullptr, FALSE, &dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(other_depth, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_DEPTH_WRITE);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(0, nullptr, FALSE, &other_dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE));

    // The primitive topology has to match the kind that the pipeline state names.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_POINTLIST);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_PRIMITIVE_TOPOLOGY_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_PRIMITIVE_TOPOLOGY_MISMATCH_PIPELINE_STATE));

    // Targets that the pipeline state names have to be bound.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_RENDER_TARGET_FORMAT_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(depth_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(render_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_RENDER_TARGET);
        D3D12_RESOURCE_BARRIER b = transition(depth_target, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_DEPTH_WRITE);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->SetPipelineState(drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->OMSetRenderTargets(1, &rtv, FALSE, &dsv);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_DEPTH_STENCIL_FORMAT_MISMATCH_PIPELINE_STATE));

    // The states of stream output buffers.
    D3D12_SO_DECLARATION_ENTRY stream_entry = {0, "SV_Position", 0, 0, 4, 0};
    UINT stream_stride = 16;
    D3D12_GRAPHICS_PIPELINE_STATE_DESC stream_desc = gd;
    stream_desc.PS = {nullptr, 0};
    stream_desc.NumRenderTargets = 0;
    stream_desc.RTVFormats[0] = DXGI_FORMAT_UNKNOWN;
    stream_desc.StreamOutput = {&stream_entry, 1, &stream_stride, 1, D3D12_SO_NO_RASTERIZED_STREAM};
    Pipeline stream_drawing;
    CHECK(device->CreateGraphicsPipelineState(&stream_desc, OUT(stream_drawing)) == S_OK);
    Resource stream_buffer = storage(256), stream_counter_buffer = storage(4);
    D3D12_STREAM_OUTPUT_BUFFER_VIEW stream_view = {
        stream_buffer->GetGPUVirtualAddress(), 256, stream_counter_buffer->GetGPUVirtualAddress(),
    };
    auto bind_stream = [&](auto *list) {
        list->SetPipelineState(stream_drawing);
        list->SetGraphicsRootSignature(same_graphics);
        list->IASetVertexBuffers(0, 1, &good_vertices);
        list->SOSetTargets(0, 1, &stream_view);
        list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        list->DrawInstanced(3, 1, 0, 0);
    };
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(stream_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(stream_counter_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_STREAM_OUT);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_stream(list);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(stream_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_STREAM_OUT);
        D3D12_RESOURCE_BARRIER b = transition(stream_counter_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_stream(list);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(stream_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_STREAM_OUT);
        D3D12_RESOURCE_BARRIER b = transition(stream_counter_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_STREAM_OUT);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_stream(list);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The states of the buffers of an indirect command.
    D3D12_INDIRECT_ARGUMENT_DESC draw_arguments = {D3D12_INDIRECT_ARGUMENT_TYPE_DRAW};
    D3D12_COMMAND_SIGNATURE_DESC draw_signature = {16, 1, &draw_arguments};
    Ptr<ID3D12CommandSignature> indirect_draw;
    CHECK(device->CreateCommandSignature(&draw_signature, nullptr, OUT(indirect_draw)) == S_OK);
    uint32_t indirect_data[4] = {3, 1, 0, 0}, indirect_count_value = 1;
    Resource indirect_arguments = upload(indirect_data, sizeof(indirect_data));
    Resource indirect_count = upload(&indirect_count_value, sizeof(indirect_count_value));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(indirect_arguments, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &b);
        list->ExecuteIndirect(indirect_draw, 1, indirect_arguments, 0, nullptr, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(indirect_arguments, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
        D3D12_RESOURCE_BARRIER b = transition(indirect_count, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->ExecuteIndirect(indirect_draw, 1, indirect_arguments, 0, indirect_count, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(indirect_arguments, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
        D3D12_RESOURCE_BARRIER b = transition(indirect_count, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->ExecuteIndirect(indirect_draw, 1, indirect_arguments, 0, indirect_count, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // Copies with resources in the states that they need.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(copy_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(copy_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyBufferRegion(copy_dest, 0, copy_source, 0, 64);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(copy_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_RESOURCE_BARRIER b = transition(copy_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyBufferRegion(copy_dest, 0, copy_source, 0, 64);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(texture_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(texture_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyResource(texture_dest, texture_source);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(texture_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
        D3D12_RESOURCE_BARRIER b = transition(texture_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyResource(texture_dest, texture_source);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(texture_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST, 0);
        D3D12_RESOURCE_BARRIER b = transition(texture_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE, 0);
        D3D12_TEXTURE_COPY_LOCATION to = {texture_dest, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        D3D12_TEXTURE_COPY_LOCATION from = {texture_source, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        to.SubresourceIndex = 0;
        from.SubresourceIndex = 0;
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(texture_dest, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE, 0);
        D3D12_RESOURCE_BARRIER b = transition(texture_source, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST, 0);
        D3D12_TEXTURE_COPY_LOCATION to = {texture_dest, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        D3D12_TEXTURE_COPY_LOCATION from = {texture_source, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
        to.SubresourceIndex = 0;
        from.SubresourceIndex = 0;
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        list->CopyTextureRegion(&to, 0, 0, 0, &from, nullptr);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The root arguments that a setter can write.
    uint32_t constants[4] = {};
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRootDescriptorTable(0, gpu(0));
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_DESCRIPTOR_TABLE_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRoot32BitConstant(0, 1, 4);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_CONSTANT_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRoot32BitConstants(0, 2, constants, 3);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_CONSTANT_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRootConstantBufferView(0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_CONSTANT_BUFFER_VIEW_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRootShaderResourceView(0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_SHADER_RESOURCE_VIEW_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(one);
        list->SetComputeRootUnorderedAccessView(0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_UNORDERED_ACCESS_VIEW_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        list->SetComputeRootSignature(with_table);
        list->SetComputeRootDescriptorTable(0, gpu(0));
        list->SetComputeRootSignature(one);
        list->SetComputeRoot32BitConstant(0, 1, 0);
        list->SetComputeRoot32BitConstants(0, 2, constants, 1);
        list->SetComputeRootSignature(views);
        list->SetComputeRootConstantBufferView(0, 0);
        list->SetComputeRootShaderResourceView(1, 0);
        list->SetComputeRootUnorderedAccessView(2, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_DESCRIPTOR_TABLE_INVALID));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_CONSTANT_INVALID));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_CONSTANT_BUFFER_VIEW_INVALID));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_SHADER_RESOURCE_VIEW_INVALID));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_ROOT_UNORDERED_ACCESS_VIEW_INVALID));

    // Descriptor heaps that a command list can set.
    queue->ClearStoredMessages();
    record([&](auto *list) {
        ID3D12DescriptorHeap *twice[] = {visible, visible};
        list->SetDescriptorHeaps(2, twice);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_DESCRIPTOR_HEAP_INVALID));
    queue->ClearStoredMessages();
    record([&](auto *list) { list->SetDescriptorHeaps(1, &visible); });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_SET_DESCRIPTOR_HEAP_INVALID));
    Ptr<ID3D12DescriptorHeap> hidden = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 1);
    ID3D12DescriptorHeap *hidden_heap = hidden;
    queue->ClearStoredMessages();
    record([&](auto *list) { list->SetDescriptorHeaps(1, &hidden_heap); });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_SET_DESCRIPTOR_HEAP_INVALID));

    // A shader that needs every kind of root argument, with none of them set.
    Shader missing{COMPUTE};
    missing.threads(1, 1, 1).constants(0, 1).structured(0, 16).structured(1, 16).raw_uav(0).temps(2);
    missing.op(LD_STRUCTURED, {rw(0), imm(0), imm(0), from(TEXTURE, 0)});
    missing.op(LD_STRUCTURED, {rw(1), imm(0), imm(0), from(TEXTURE, 1)});
    missing.op(IADD, {rw(0), r(0), r(1)}).op(IADD, {rw(0), r(0), cb(0, 0)});
    missing.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    D3D12_DESCRIPTOR_RANGE table_range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    RootSignature missing_root = root({table(&table_range, 1), address(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
                                      address(D3D12_ROOT_PARAMETER_TYPE_SRV, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline missing_pipeline = compute(missing_root, missing);
    queue->ClearStoredMessages();
    run([&](auto *list) {
        list->SetComputeRootSignature(missing_root);
        list->SetPipelineState(missing_pipeline);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DESCRIPTOR_TABLE_NOT_SET));
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_ROOT_CONSTANT_BUFFER_VIEW_NOT_SET));
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_ROOT_SHADER_RESOURCE_VIEW_NOT_SET));
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_ROOT_UNORDERED_ACCESS_VIEW_NOT_SET));

    // The same for a shader whose table and root view are set.
    Shader table_shader{COMPUTE};
    table_shader.threads(1, 1, 1).structured(0, 16).raw_uav(0).temps(1);
    table_shader.op(LD_STRUCTURED, {rw(0), imm(0), imm(0), from(TEXTURE, 0)});
    table_shader.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    RootSignature table_root = root({table(&table_range, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline table_pipeline = compute(table_root, table_shader);
    uint32_t data[4] = {1, 2, 3, 4};
    Resource input = upload(data, sizeof(data)), output = storage(16);
    D3D12_SHADER_RESOURCE_VIEW_DESC srv = {
        DXGI_FORMAT_UNKNOWN, D3D12_SRV_DIMENSION_BUFFER, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
    };
    srv.Buffer = {0, 1, 16};
    device->CreateShaderResourceView(input, &srv, cpu(0));
    queue->ClearStoredMessages();
    run([&](auto *list) {
        list->SetComputeRootSignature(table_root);
        list->SetPipelineState(table_pipeline);
        list->SetComputeRootDescriptorTable(0, gpu(0));
        list->SetComputeRootUnorderedAccessView(1, output->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_DESCRIPTOR_TABLE_NOT_SET));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_ROOT_UNORDERED_ACCESS_VIEW_NOT_SET));

    // The states of the buffers that a shader reads and writes.
    auto bind_table = [&](auto *list) {
        list->SetDescriptorHeaps(1, &visible);
        list->SetComputeRootSignature(table_root);
        list->SetPipelineState(table_pipeline);
        list->SetComputeRootDescriptorTable(0, gpu(0));
        list->SetComputeRootUnorderedAccessView(1, output->GetGPUVirtualAddress());
    };
    D3D12_HEAP_DESC debug_heap_desc = {131072, {D3D12_HEAP_TYPE_DEFAULT}, 0, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS};
    Ptr<ID3D12Heap> debug_heap;
    CHECK(device->CreateHeap(&debug_heap_desc, OUT(debug_heap)) == S_OK);
    auto placed_desc = buffer_desc(64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
    Resource debug_placed;
    CHECK(device->CreatePlacedResource(debug_heap, 65536, &placed_desc, D3D12_RESOURCE_STATE_COMMON,
                                       nullptr, OUT(debug_placed)) == S_OK);
    for (auto *buffer : {output.p, debug_placed.p}) {
        queue->ClearStoredMessages();
        record([&](auto *list) {
            auto barrier = transition(buffer, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
            list->ResourceBarrier(1, &barrier);
            bind_table(list);
            list->SetComputeRootUnorderedAccessView(1, buffer->GetGPUVirtualAddress() + 4);
            list->SetComputeRootSignature(table_root);
            list->Dispatch(1, 1, 1);
        });
        CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    }
    Ptr<ID3D12CommandAllocator> bundle_allocator;
    List bundle;
    CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_BUNDLE, OUT(bundle_allocator)) == S_OK);
    CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_BUNDLE, bundle_allocator, table_pipeline, OUT(bundle)) == S_OK);
    bundle->SetComputeRootSignature(table_root);
    bundle->SetComputeRootUnorderedAccessView(1, debug_placed->GetGPUVirtualAddress());
    CHECK(bundle->Close() == S_OK);
    queue->ClearStoredMessages();
    record([&](auto *list) {
        auto barrier = transition(debug_placed, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &barrier);
        bind_table(list);
        list->ExecuteBundle(bundle);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        bind_table(list);
        list->ClearState(nullptr);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_PIPELINE_STATE_NOT_SET));
    D3D12_INDIRECT_ARGUMENT_DESC step = {D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH};
    D3D12_COMMAND_SIGNATURE_DESC steps = {12, 1, &step};
    Ptr<ID3D12CommandSignature> checked_signature;
    CHECK(device->CreateCommandSignature(&steps, nullptr, OUT(checked_signature)) == S_OK);
    for (UINT64 offset : {1ull, 60ull, 0xfffffffffffffffcull, 52ull}) {
        Ptr<ID3D12CommandAllocator> allocator;
        List checked;
        CHECK(device->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, OUT(allocator)) == S_OK);
        CHECK(device->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator, nullptr, OUT(checked)) == S_OK);
        bind_table(checked.p);
        queue->ClearStoredMessages();
        checked->ExecuteIndirect(checked_signature, 1, debug_placed, offset, nullptr, 0);
        CHECK(checked->Close() == (offset == 52 ? S_OK : E_INVALIDARG));
        CHECK((queue->GetNumStoredMessages() == 0) == (offset == 52));
        CHECK(checked->Reset(allocator, nullptr) == (offset == 52 ? S_OK : E_INVALIDARG));
        if (offset != 52) continue;
        checked->ExecuteIndirect(checked_signature, 1, debug_placed, 0, debug_placed, 64);
        CHECK(checked->Close() == E_INVALIDARG);
    }
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(input, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_table(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(input, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_table(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(input, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_table(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The states of the constant buffers that a shader reads.
    Shader cbv_shader{COMPUTE};
    cbv_shader.threads(1, 1, 1).constants(0, 1).raw_uav(0).temps(1);
    cbv_shader.op(MOV, {rw(0), cb(0, 0)});
    cbv_shader.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    RootSignature cbv_root = root({address(D3D12_ROOT_PARAMETER_TYPE_CBV, 0),
                                   address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Pipeline cbv_pipeline = compute(cbv_root, cbv_shader);
    Resource constants_buffer = upload(data, sizeof(data));
    auto bind_cbv = [&](auto *list) {
        list->SetComputeRootSignature(cbv_root);
        list->SetPipelineState(cbv_pipeline);
        list->SetComputeRootConstantBufferView(0, constants_buffer->GetGPUVirtualAddress());
        list->SetComputeRootUnorderedAccessView(1, output->GetGPUVirtualAddress());
    };
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(constants_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_cbv(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(constants_buffer, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_cbv(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // The states of unordered access views used for clearing.
    raw_view(output, 16, 4);
    uint32_t clear[4] = {};
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list->ResourceBarrier(1, &b);
        list->ClearUnorderedAccessViewUint(gpu(4), cpu(4), output, clear, 0, nullptr);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &b);
        list->ClearUnorderedAccessViewUint(gpu(4), cpu(4), output, clear, 0, nullptr);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_CLEARUNORDEREDACCESSVIEW_INVALID_RESOURCE_PTR));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &b);
        list->ClearUnorderedAccessViewUint(gpu(4), cpu(4), input, clear, 0, nullptr);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_CLEARUNORDEREDACCESSVIEW_INVALID_RESOURCE_PTR));

    // The states of the subresources of a texture that a shader reads.
    Resource sampled = texture(8, 8, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    device->CreateShaderResourceView(sampled, nullptr, cpu(2));
    D3D12_DESCRIPTOR_RANGE texture_range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    RootSignature texture_root = root({table(&texture_range, 1), address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    Shader texture_shader{COMPUTE};
    texture_shader.threads(1, 1, 1).texture(0, 3).raw_uav(0).temps(1);
    texture_shader.op(LD, {rw(0), imm(0, 0, 0, 0), from(TEXTURE, 0)});
    texture_shader.op(STORE_RAW, {to(UAV, 0), imm(0), r(0)}).op(RET);
    Pipeline texture_pipeline = compute(texture_root, texture_shader);
    auto bind_texture = [&](auto *list) {
        list->SetDescriptorHeaps(1, &visible);
        list->SetComputeRootSignature(texture_root);
        list->SetPipelineState(texture_pipeline);
        list->SetComputeRootDescriptorTable(0, gpu(2));
        list->SetComputeRootUnorderedAccessView(1, output->GetGPUVirtualAddress());
    };
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(sampled, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_texture(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER a = transition(sampled, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        D3D12_RESOURCE_BARRIER b = transition(output, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        list->ResourceBarrier(1, &a);
        list->ResourceBarrier(1, &b);
        bind_texture(list);
        list->Dispatch(1, 1, 1);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    // A pixel shader needs the state for pixel shaders, not for other shaders.
    Shader pixel_sampler{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}},
                         {{"SV_Target", 0, 64, 3, 0, 15}}};
    pixel_sampler.dcl_sampler(0).texture(0, 3).op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).temps(1);
    pixel_sampler.op(SAMPLE_L, {rw(0), from(INPUTS, 1), from(TEXTURE, 0), sampler(0), flt(0)}).op(RET);
    std::string sampling_ps = pixel_sampler.build();
    D3D12_DESCRIPTOR_RANGE sampling_range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    D3D12_STATIC_SAMPLER_DESC sampling_sampler = {
        D3D12_FILTER_MIN_MAG_MIP_POINT, D3D12_TEXTURE_ADDRESS_MODE_WRAP, D3D12_TEXTURE_ADDRESS_MODE_WRAP,
        D3D12_TEXTURE_ADDRESS_MODE_WRAP, 0, 1, D3D12_COMPARISON_FUNC_NEVER,
        D3D12_STATIC_BORDER_COLOR_OPAQUE_WHITE, 0, 100, 0, 0, D3D12_SHADER_VISIBILITY_PIXEL,
    };
    RootSignature sampling_root = root({table(&sampling_range, 1)}, &sampling_sampler);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC sampling_desc = gd;
    sampling_desc.pRootSignature = sampling_root;
    sampling_desc.PS = {sampling_ps.data(), sampling_ps.size()};
    Pipeline sampling;
    CHECK(device->CreateGraphicsPipelineState(&sampling_desc, OUT(sampling)) == S_OK);
    device->CreateShaderResourceView(sampled, nullptr, cpu(3));
    auto bind_sampling = [&](auto *list) {
        list->SetDescriptorHeaps(1, &visible);
        list->SetGraphicsRootSignature(sampling_root);
        list->SetPipelineState(sampling);
        list->SetGraphicsRootDescriptorTable(0, gpu(3));
        list->IASetVertexBuffers(0, 1, &good_vertices);
    };
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(sampled, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        bind_sampling(list);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));
    queue->ClearStoredMessages();
    record([&](auto *list) {
        D3D12_RESOURCE_BARRIER b = transition(sampled, D3D12_RESOURCE_STATE_COMMON,
                                              D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE);
        list->ResourceBarrier(1, &b);
        bind_sampling(list);
        list->DrawInstanced(3, 1, 0, 0);
    });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_INVALID_SUBRESOURCE_STATE));

    debug4->DisableDebugLayer();
    queue->ClearStoredMessages();
    record([&](auto *list) { list->Dispatch(1, 1, 1); });
    CHECK(!debug_has_message(queue, D3D12_MESSAGE_ID_COMMAND_LIST_PIPELINE_STATE_NOT_SET));
    queue->SetMessageCountLimit(limit);
}

/// Pipeline libraries keep pipelines by name and a serialized cache.
static void pipeline_libraries() {
    Ptr<ID3D12Device1> d1;
    CHECK(device->QueryInterface(OUT(d1)) == S_OK);

    // A compute pipeline and a graphics pipeline to store and load.
    Shader c{COMPUTE};
    c.raw_uav(0).temps(1).threads(1, 1, 1);
    c.op(STORE_RAW, {to(UAV, 0), imm(0), imm(1)}).op(RET);
    std::string cc = c.build();
    RootSignature compute_root = root({address(D3D12_ROOT_PARAMETER_TYPE_UAV, 0)});
    D3D12_COMPUTE_PIPELINE_STATE_DESC cd = {compute_root, {cc.data(), cc.size()}};
    Pipeline compute_original;
    CHECK(device->CreateComputePipelineState(&cd, OUT(compute_original)) == S_OK);
    Shader v{VERTEX, {{"PLACE", 0, 0, 3, 0, 0xf0f}, {"PARTS", 0, 0, 1, 1, 0xf0f}},
            {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 15}}};
    v.op(95, {to(INPUTS, 0)}).op(95, {to(INPUTS, 1)}).op(103, {to(OUTPUT, 0)}, {1}).op(101, {to(OUTPUT, 1)});
    v.op(MOV, {to(OUTPUT, 0), from(INPUTS, 0)}).op(86, {to(OUTPUT, 1), from(INPUTS, 1)}).op(RET);
    Shader p{PIXEL, {{"SV_Position", 0, 1, 3, 0, 15}, {"COLOR", 0, 0, 3, 1, 0xf0f}}, {{"SV_Target", 0, 64, 3, 0, 15}}};
    p.op(98 | 2 << 11, {to(INPUTS, 1)}).op(101, {to(OUTPUT, 0)}).op(MOV, {to(OUTPUT, 0), from(INPUTS, 1)}).op(RET);
    std::string vs = v.build(), ps = p.build();
    RootSignature graphics_root = root({numbers(0, 4)});
    D3D12_INPUT_ELEMENT_DESC elements[] = {
        {"PLACE", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0},
        {"PARTS", 0, DXGI_FORMAT_R10G10B10A2_UINT, 0, D3D12_APPEND_ALIGNED_ELEMENT},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC gd = {graphics_root, {vs.data(), vs.size()}, {ps.data(), ps.size()}};
    gd.BlendState.RenderTarget[0].RenderTargetWriteMask = 15, gd.SampleMask = ~0u;
    gd.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID, gd.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    gd.InputLayout = {elements, 2};
    gd.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    gd.NumRenderTargets = 1, gd.RTVFormats[0] = DXGI_FORMAT_R32G32B32A32_FLOAT, gd.SampleDesc.Count = 1;
    Pipeline graphics_original;
    CHECK(device->CreateGraphicsPipelineState(&gd, OUT(graphics_original)) == S_OK);

    Ptr<ID3D12PipelineLibrary> library;
    CHECK(d1->CreatePipelineLibrary(nullptr, 0, OUT(library)) == S_OK);
    Ptr<ID3D12PipelineLibrary1> library1;
    CHECK(library->QueryInterface(OUT(library1)) == S_OK);
    CHECK(library->StorePipeline(L"compute", compute_original) == S_OK);
    CHECK(library->StorePipeline(L"compute", compute_original) == E_INVALIDARG);
    CHECK(library->StorePipeline(L"graphics", graphics_original) == S_OK);
    CHECK(library->StorePipeline(nullptr, compute_original) == E_INVALIDARG);
    CHECK(library->StorePipeline(L"empty", nullptr) == E_INVALIDARG);

    Ptr<ID3D12PipelineState> loaded;
    CHECK(library->LoadComputePipeline(L"absent", &cd, OUT(loaded)) == E_INVALIDARG);
    CHECK(library->LoadComputePipeline(L"graphics", &cd, OUT(loaded)) == E_INVALIDARG);
    CHECK(library->LoadComputePipeline(L"compute", &cd, OUT(loaded)) == S_OK && loaded.p);
    CHECK(library->LoadComputePipeline(nullptr, &cd, OUT(loaded)) == E_INVALIDARG);
    CHECK(library->LoadComputePipeline(L"compute", nullptr, OUT(loaded)) == E_INVALIDARG);
    uint32_t zero_words[4] = {};
    Resource zeros = upload(zero_words, sizeof(zero_words)), output = storage(16);
    run([&](auto *list) {
        list->CopyBufferRegion(output, 0, zeros, 0, 16);
        list->SetComputeRootSignature(compute_root);
        list->SetPipelineState(loaded);
        list->SetComputeRootUnorderedAccessView(0, output->GetGPUVirtualAddress());
        list->Dispatch(1, 1, 1);
    });
    CHECK(read(output)[0] == 1);

    Ptr<ID3D12PipelineState> graphics_loaded;
    CHECK(library->LoadGraphicsPipeline(L"graphics", &gd, OUT(graphics_loaded)) == S_OK && graphics_loaded.p);
    CHECK(library->LoadGraphicsPipeline(nullptr, &gd, OUT(graphics_loaded)) == E_INVALIDARG);
    CHECK(library->LoadGraphicsPipeline(L"graphics", nullptr, OUT(graphics_loaded)) == E_INVALIDARG);
    struct {
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, ID3D12RootSignature *> root;
        Part<D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CS, D3D12_SHADER_BYTECODE> cs;
    } parts;
    parts.root.value = compute_root, parts.cs.value = {cc.data(), cc.size()};
    D3D12_PIPELINE_STATE_STREAM_DESC stream = {sizeof(parts), &parts};
    Ptr<ID3D12PipelineState> stream_loaded;
    CHECK(library1->LoadPipeline(L"compute", &stream, OUT(stream_loaded)) == S_OK && stream_loaded.p);

    SIZE_T size = library->GetSerializedSize();
    CHECK(size >= 8 && size < 1u << 20);
    std::vector<uint8_t> blob(size);
    CHECK(library->Serialize(blob.data(), blob.size()) == S_OK);
    CHECK(library->Serialize(blob.data(), 4) == E_INVALIDARG);
    CHECK(library->Serialize(nullptr, size) == E_INVALIDARG);
    Ptr<ID3D12PipelineLibrary> restored;
    CHECK(d1->CreatePipelineLibrary(blob.data(), blob.size(), OUT(restored)) == S_OK);
    CHECK(restored->LoadComputePipeline(L"compute", &cd, OUT(loaded)) == S_OK);
    uint8_t foreign[] = {1, 2, 3, 4, 5, 6, 7, 8};
    Ptr<ID3D12PipelineLibrary> other;
    CHECK(d1->CreatePipelineLibrary(foreign, sizeof(foreign), OUT(other)) == E_INVALIDARG);
    CHECK(d1->CreatePipelineLibrary(blob.data(), blob.size() - 1, OUT(other)) == E_INVALIDARG);
    blob.back() ^= 1;
    CHECK(d1->CreatePipelineLibrary(blob.data(), blob.size(), OUT(other)) == E_INVALIDARG);
    gd.SampleMask ^= 1;
    CHECK(restored->LoadGraphicsPipeline(L"graphics", &gd, OUT(graphics_loaded)) == E_INVALIDARG);
    gd.InputLayout = {nullptr, 1};
    CHECK(restored->LoadGraphicsPipeline(L"graphics", &gd, OUT(graphics_loaded)) == E_INVALIDARG);
}

int main(int argc, char **argv) {
    folder = argc > 1 ? argv[1] : ".";
    HRESULT result = D3D12CreateDevice(nullptr, D3D_FEATURE_LEVEL_11_0, __uuidof(ID3D12Device), (void **)&device);
    if (FAILED(result)) {
        puts("no graphics card");
        return 43;
    }
    D3D12_COMMAND_QUEUE_DESC qd = {D3D12_COMMAND_LIST_TYPE_DIRECT};
    CHECK(device->CreateCommandQueue(&qd, __uuidof(ID3D12CommandQueue), (void **)&queue) == S_OK);
    D3D12_DESCRIPTOR_HEAP_DESC hd = {D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, 64, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE};
    CHECK(device->CreateDescriptorHeap(&hd, __uuidof(ID3D12DescriptorHeap), (void **)&visible) == S_OK);
    step = device->GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
    features();
    arguments();
    spaces();
    copies();
    predication();
    partial_clears(), rarer();
    indirect_arguments();
    stream_output_5();
    tessellation_5();
    tessellation_points();
    tessellation_lines();
    drawing();
    D3D12_FEATURE_DATA_SHADER_MODEL model = {D3D_SHADER_MODEL_6_6};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_SHADER_MODEL, &model, sizeof(model)) == S_OK);
    if (model.HighestShaderModel == D3D_SHADER_MODEL_6_6) model_6(""), model_6("_66");
    else puts("no shader model 6 before macOS 15");
    if (model.HighestShaderModel == D3D_SHADER_MODEL_6_6) {
        packed_vertices();
        for (std::string version : {"", "_66"}) packed_vertices(file("vs_packed" + version), file("ps_color" + version), {1023, 5, 20700, 1});
        newer(), tessellation(""), tessellation("_66"), stream_output(""), stream_output("_66");
        tiles_status(""), tiles_status("_66");
    }
    D3D12_FEATURE_DATA_D3D12_OPTIONS7 options7 = {};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS7, &options7, sizeof(options7)) == S_OK);
    if (options7.MeshShaderTier == D3D12_MESH_SHADER_TIER_1) meshes(""), meshes("_66");
    else puts("no mesh shaders");
    D3D12_FEATURE_DATA_D3D12_OPTIONS5 options5 = {};
    CHECK(device->CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS5, &options5, sizeof(options5)) == S_OK);
    if (options5.RaytracingTier == D3D12_RAYTRACING_TIER_1_1) {
        ray_snorm();
        ray_queries(""), ray_queries("_66"), ray_pipelines(""), ray_pipelines("_66");
        ray_library_descriptions("", false), ray_library_descriptions("_66", false);
        ray_library_descriptions("", true), ray_library_descriptions("_66", true);
        ray_named_associations("", false, false), ray_named_associations("", true, false);
        ray_named_associations("", false, true), ray_named_associations("", true, true);
        ray_named_associations("_66", false, false), ray_named_associations("_66", true, false);
        ray_named_associations("_66", false, true), ray_named_associations("_66", true, true);
        ray_functions(""), ray_functions("_66");
    }
    else puts("no ray tracing");
    pipeline_libraries();
    debug_layer();
    debug_checks();
    queues();
    tiles();
    swap_chain();
    visible->Release();
    queue->Release();
    CHECK(device->Release() == 0);
    printf("%d failures\n", failures);
    return failures ? 1 : 42;
}
