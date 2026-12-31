// Shaders of model 6 for the tests. shaders6.sh compiles them, since that needs dxc.
// Each entry point has its own model in the name: <stage>_<name>.

struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    nointerpolation uint id : ID;
};
cbuffer Constants : register(b0) {
    float4 factor;
    uint count;
    uint3 more;
};
Texture2D<float4> pictures[] : register(t0, space1);
SamplerState smooth : register(s0);

Vertex vs_corners(uint i : SV_VertexID) {
    Vertex v;
    v.uv = float2(i & 1, i >> 1);
    v.position = float4(v.uv * 2 - 1, 0, 1);
    v.id = i;
    return v;
}

// A loop with two ways out, and a switch.
float4 ps_loop(Vertex v) : SV_Target {
    float4 c = 0;
    for (uint i = 0; i < count; i++) {
        if (i == v.id) continue;
        c += pictures[NonUniformResourceIndex(v.id + i)].Sample(smooth, v.uv) * factor;
        if (c.a > 1) break;
    }
    switch (count) {
    case 1: c.x = 2; break;
    case 5: c.y = sin(c.x);
    }
    return c;
}

RWStructuredBuffer<uint> numbers : register(u0);
RWByteAddressBuffer raw : register(u1);
groupshared uint common[16];
static const uint table[8] = {3, 1, 4, 1, 5, 9, 2, 6};

[numthreads(4, 1, 1)]
void cs_arithmetic(uint3 id : SV_DispatchThreadID) {
    float x = asfloat(numbers[id.x]);
    int64_t wide = int64_t(id.x) * 5000000000ll;
    numbers[id.x + 4] = table[id.x & 7] + uint(wide >> 32) + f32tof16(x) + firstbithigh(id.x + 1);
    uint local[4] = {id.x, 1, 2, 3};
    for (uint i = 0; i < 4; i++) local[(i + id.x) & 3] += i;
    raw.Store4(id.x * 16, uint4(local[0], local[1], local[2], local[3]));
}

RWTexture2D<uint> counts : register(u2);

[numthreads(8, 8, 1)]
void cs_atomics(uint3 id : SV_DispatchThreadID) {
    uint old;
    InterlockedAdd(counts[id.xy / 4], id.x, old);
    InterlockedMax(numbers[0], old + id.x);
}

// Single textures and an array, which all get the view of an array.
Texture2D<float> slice : register(t0, space4);
RWTexture2D<float> slice_to : register(u0, space4);
Texture2D<float> slices[2] : register(t1, space4);
Texture2DArray<float> stacks[2] : register(t3, space4);
RWStructuredBuffer<uint> seen : register(u1, space4);
SamplerState nearest : register(s0, space4);

[numthreads(1, 1, 1)]
void cs_slices(uint3 id : SV_DispatchThreadID) {
    float2 place = (float2(5, 2) + 0.5) / float2(8, 4);
    uint which = count;
    seen[0] = uint(slice.Load(int3(5, 2, 0)));
    seen[1] = uint(slice.SampleLevel(nearest, place, 0));
    seen[2] = uint(slices[which].Load(int3(5, 2, 0)));
    seen[3] = uint(slices[which].SampleLevel(nearest, place, 0));
    seen[4] = uint(stacks[which].Load(int4(5, 2, 0, 0)));
    slice_to[uint2(6, 3)] = 99;
}

Texture2D<float> tiled : register(t30);
SamplerState tiled_sampler : register(s0);

[numthreads(1, 1, 1)]
void cs_tiles(uint3 id : SV_DispatchThreadID) {
    uint mapped, unmapped, sampled_mapped, sampled_unmapped;
    tiled.Load(int3(0, 0, 0), int2(0, 0), mapped);
    tiled.Load(int3(160, 0, 0), int2(0, 0), unmapped);
    tiled.SampleLevel(tiled_sampler, float2(0.25, 0.5), 0, int2(0, 0), sampled_mapped);
    tiled.SampleLevel(tiled_sampler, float2(0.70, 0.5), 0, int2(0, 0), sampled_unmapped);
    numbers[0] = CheckAccessFullyMapped(mapped);
    numbers[1] = CheckAccessFullyMapped(unmapped);
    numbers[2] = CheckAccessFullyMapped(sampled_mapped);
    numbers[3] = CheckAccessFullyMapped(sampled_unmapped);
}

#if __SHADER_TARGET_MINOR >= 6
cbuffer Heap : register(b1) { uint first; };

[numthreads(1, 1, 1)]
void cs_heap(uint3 id : SV_DispatchThreadID) {
    RWStructuredBuffer<uint> to = ResourceDescriptorHeap[first];
    Texture2D<float4> from = ResourceDescriptorHeap[first + 1 + id.x];
    to[id.x] = uint(from.Load(uint3(0, 0, 0)).x) + 100;
}

// Atomic functions with 64 bits, on resources with a register and then on the same out of the heap.
RWStructuredBuffer<uint64_t> best : register(u0, space1);
RWByteAddressBuffer raw_best : register(u1, space1);
RWTexture2D<uint64_t> picture : register(u0, space2);

void compete(RWStructuredBuffer<uint64_t> numbers, RWByteAddressBuffer raw, RWTexture2D<uint64_t> texels, uint2 id) {
    // The upper half decides, except between two in a row.
    uint64_t value = (uint64_t(id.y + 1) << 32) | (100 - id.x);
    InterlockedMax(numbers[0], value);
    InterlockedMin(numbers[1], value);
    raw.InterlockedMax64(24, value);
    InterlockedMax(texels[id / 4], value);
}
[numthreads(8, 8, 1)]
void cs_long(uint3 id : SV_DispatchThreadID) { compete(best, raw_best, picture, id.xy); }

[numthreads(8, 8, 1)]
void cs_longheap(uint3 id : SV_DispatchThreadID) {
    RWStructuredBuffer<uint64_t> numbers = ResourceDescriptorHeap[first];
    RWByteAddressBuffer raw = ResourceDescriptorHeap[first + 1];
    RWTexture2D<uint64_t> texels = ResourceDescriptorHeap[first + 2];
    compete(numbers, raw, texels, id.xy);
}

// Reads and writes such a texture in the usual way.
[numthreads(1, 1, 1)]
void cs_longcopy(uint3 id : SV_DispatchThreadID) {
    picture[uint2(id.x, 1)] = picture[uint2(id.x, 0)] + 5;
    InterlockedMin(picture[uint2(id.x, 1)], uint64_t(-1));
}
#endif

// --- Tessellation ---

struct Corner { float4 position : SV_Position; float3 color : COLOR; };
struct Point { float3 position : PLACE; float3 color : COLOR; };
struct Factors { float edges[3] : SV_TessFactor; float inside : SV_InsideTessFactor; float bump : BUMP; };
struct QuadFactors { float edges[4] : SV_TessFactor; float inside[2] : SV_InsideTessFactor; };
cbuffer Tessellation : register(b3) { float edge_factor; float inside_factor; };

Corner vs_patch(float3 position : POSITION, uint i : SV_VertexID, uint instance : SV_InstanceID) {
    Corner c;
    c.position = float4(position.xy + float2(0, instance), position.z, 1);
    c.color = float3(i, instance, 1);
    return c;
}
// The parts of a packed number.
Corner vs_packed(float4 place : PLACE, uint4 parts : PARTS) {
    Corner c;
    c.position = place;
    c.color = float3(parts.x, parts.y, parts.z + parts.w * 10000);
    return c;
}
Factors constants(InputPatch<Corner, 3> patch, OutputPatch<Point, 3> points, uint id : SV_PrimitiveID) {
    Factors f;
    for (uint i = 0; i < 3; i++) f.edges[i] = edge_factor;
    f.inside = inside_factor;
    f.bump = points[1].color.x + patch[2].color.x * 10 + id * 100;
    return f;
}
[domain("tri")] [partitioning("integer")] [outputtopology("triangle_cw")] [outputcontrolpoints(3)] [patchconstantfunc("constants")]
Point hs_triangle(InputPatch<Corner, 3> patch, uint i : SV_OutputControlPointID, uint id : SV_PrimitiveID) {
    Point p;
    p.position = patch[i].position.xyz;
    p.color = float3(patch[(i + 1) % 3].color.xy, id);
    return p;
}
[domain("tri")]
Corner ds_triangle(Factors f, float3 at : SV_DomainLocation, const OutputPatch<Point, 3> points) {
    Corner c;
    c.position = float4(points[0].position * at.x + points[1].position * at.y + points[2].position * at.z, 1);
    c.color = float3(f.bump, points[0].color.x, points[2].color.z);
    return c;
}
[domain("tri")] [partitioning("integer")] [outputtopology("point")] [outputcontrolpoints(3)] [patchconstantfunc("constants")]
Point hs_point(InputPatch<Corner, 3> patch, uint i : SV_OutputControlPointID, uint id : SV_PrimitiveID) {
    Point p;
    p.position = patch[i].position.xyz;
    p.color = float3(patch[(i + 1) % 3].color.xy, id);
    return p;
}
[domain("tri")]
Corner ds_point(Factors f, float3 at : SV_DomainLocation, const OutputPatch<Point, 3> points) {
    Corner c;
    c.position = float4(points[0].position * at.x + points[1].position * at.y + points[2].position * at.z, 1);
    c.color = float3(f.bump, points[0].color.x, points[2].color.z);
    return c;
}
struct LineFactors { float edges[2] : SV_TessFactor; };
LineFactors line_constants(InputPatch<Corner, 2> patch) {
    LineFactors f;
    f.edges[0] = edge_factor;
    f.edges[1] = inside_factor;
    return f;
}
[domain("isoline")] [partitioning("integer")] [outputtopology("line")] [outputcontrolpoints(2)] [patchconstantfunc("line_constants")]
Point hs_line(InputPatch<Corner, 2> patch, uint i : SV_OutputControlPointID) {
    Point p;
    p.position = patch[i].position.xyz;
    p.color = patch[i].color;
    return p;
}
[domain("isoline")]
Corner ds_line(LineFactors f, float2 at : SV_DomainLocation, const OutputPatch<Point, 2> points) {
    Corner c;
    c.position = float4(lerp(points[0].position, points[1].position, at.x), 1);
    c.color = float3(at.x, at.y, f.edges[1]);
    return c;
}
QuadFactors quad_constants(InputPatch<Corner, 4> patch) {
    QuadFactors f;
    for (uint i = 0; i < 4; i++) f.edges[i] = edge_factor;
    f.inside[0] = f.inside[1] = inside_factor;
    return f;
}
[domain("quad")] [partitioning("fractional_odd")] [outputtopology("triangle_ccw")] [outputcontrolpoints(4)] [patchconstantfunc("quad_constants")]
Corner hs_quad(InputPatch<Corner, 4> patch, uint i : SV_OutputControlPointID) { return patch[i]; }
[domain("quad")]
Corner ds_quad(QuadFactors f, float2 at : SV_DomainLocation, const OutputPatch<Corner, 4> points) {
    Corner c;
    c.position = lerp(lerp(points[0].position, points[1].position, at.x), lerp(points[2].position, points[3].position, at.x), at.y);
    c.color = float3(at, f.edges[1]);
    return c;
}
float4 ps_color(Corner c) : SV_Target { return float4(c.color, 1); }

// --- Mesh shaders ---

#if __SHADER_TARGET_MINOR >= 5
struct Payload { uint first; float shade[3]; float3 tint; };
struct Flat { nointerpolation uint id : ID; uint primitive : SV_PrimitiveID; bool hidden : SV_CullPrimitive; float2 plain : PLAIN; };
groupshared Payload payload;

// Starts one group for each square, whose number comes from the constants.
[numthreads(2, 1, 1)]
void as_squares(uint i : SV_GroupIndex, uint3 group : SV_GroupID) {
    payload.shade[i] = 0.25 * (i + 1);
    if (i == 1) payload.first = group.x * 10, payload.tint = float3(group) + 0.125;
    GroupMemoryBarrierWithGroupSync();
    DispatchMesh(uint(edge_factor), 1, 1, payload);
}
Corner square(uint i, uint which, float shade, uint first) {
    Corner v;
    v.position = float4(float2(i & 1, i >> 1) * 0.5 - float2(which & 1 ? 0 : 1, which & 2 ? 1 : 0), 0.5, 1);
    v.color = float3(shade, first + which, i);
    return v;
}
[outputtopology("triangle")] [numthreads(4, 1, 1)]
void ms_squares(uint i : SV_GroupThreadID, uint3 group : SV_GroupID, in payload Payload from,
                out vertices Corner corners[4], out indices uint3 triangles[2], out primitives Flat flats[2]) {
    SetMeshOutputCounts(4, 2);
    corners[i] = square(i, group.x, from.shade[1], from.first);
    if (i < 2) {
        triangles[i] = i ? uint3(1, 2, 3) : uint3(0, 2, 1);
        flats[i].id = 100 + i;
        flats[i].primitive = 7 + i;
        flats[i].hidden = i == 1 && group.x == 1;
        flats[i].plain = from.tint.yz * 2;
    }
}
// One thread writes the whole mesh, so that indices have many names.
[outputtopology("triangle")] [numthreads(2, 1, 1)]
void ms_loops(uint t : SV_GroupThreadID, uint3 group : SV_GroupID, out vertices Corner corners[4], out indices uint3 triangles[2]) {
    SetMeshOutputCounts(4, 2);
    if (t != 0) return;
    Corner all[4];
    for (uint i = 0; i < 4; i++) all[i] = square(i, group.x, inside_factor, 0), corners[i].position = all[i].position;
    for (uint k = 0; k < 4; k++) corners[3 - k].color = all[3 - k].color;
    triangles[0] = uint3(0, 1, 2), triangles[1] = uint3(1, 3, 2);
}
// Without a shader before it.
[outputtopology("triangle")] [numthreads(4, 1, 1)]
void ms_alone(uint i : SV_GroupThreadID, uint3 group : SV_GroupID, out vertices Corner corners[4], out indices uint3 triangles[2]) {
    SetMeshOutputCounts(4, group.y ? 0 : 2);
    corners[i] = square(i, group.x, inside_factor, 0);
    if (i < 2) triangles[i] = i ? uint3(1, 3, 2) : uint3(0, 1, 2);
}
struct Seen { nointerpolation uint id : ID; uint primitive : SV_PrimitiveID; float2 plain : PLAIN; };
float4 ps_mesh(Corner c, Seen f) : SV_Target { return float4(c.color.x + f.plain.x, c.color.y, f.id, f.primitive); }
#endif

// --- Rays in an ordinary shader ---

#if __SHADER_TARGET_MINOR >= 5
struct Hit {
    uint status, count, instance, id, geometry, primitive, contribution, front;
    float t;
    float2 where;
    float3 origin, direction, moved;
};
RaytracingAccelerationStructure scene : register(t0, space2);
RWStructuredBuffer<Hit> hits : register(u0, space2);

// One ray for each square of 1, straight ahead. `more` has the flags, the mask, and how far rays go.
[numthreads(8, 8, 1)]
void cs_rays(uint3 id : SV_DispatchThreadID) {
    RayDesc ray = {float3(id.xy + 0.5, -1), 0, float3(0, 0, 1), more.z};
    RayQuery<RAY_FLAG_NONE> q;
    q.TraceRayInline(scene, more.x, more.y, ray);
    Hit h = (Hit)0;
    while (q.Proceed()) {
        h.count++;
        if (q.CandidateType() == CANDIDATE_PROCEDURAL_PRIMITIVE) {
            h.moved = q.CandidateObjectRayOrigin();
            if (q.CandidatePrimitiveIndex() == 1 && q.CommittedRayT() > 2.5) q.CommitProceduralPrimitiveHit(2.5);
        } else if (q.CandidateTriangleBarycentrics().x < 0.5 && q.CandidateGeometryIndex() == 1) {
            q.CommitNonOpaqueTriangleHit();
        }
    }
    h.status = q.CommittedStatus();
    h.t = q.CommittedRayT();
    if (h.status != COMMITTED_NOTHING) {
        h.instance = q.CommittedInstanceIndex(), h.id = q.CommittedInstanceID(), h.geometry = q.CommittedGeometryIndex();
        h.primitive = q.CommittedPrimitiveIndex(), h.contribution = q.CommittedInstanceContributionToHitGroupIndex();
        h.origin = q.CommittedObjectRayOrigin(), h.direction = q.CommittedObjectRayDirection();
        h.moved = mul(q.CommittedObjectToWorld3x4(), float4(1, 2, 3, 1)) + q.WorldRayDirection() * q.RayTMin();
    }
    if (h.status == COMMITTED_TRIANGLE_HIT) h.front = q.CommittedTriangleFrontFace(), h.where = q.CommittedTriangleBarycentrics();
    hits[id.y * 8 + id.x] = h;
}
#endif

// The rest is only given to the compiler of Metal, and not run.

Texture2D<float4> flat_ : register(t0);
Texture2DArray<float4> layers : register(t1);
Texture3D<float4> volume : register(t2);
TextureCube<float4> cube : register(t3);
TextureCubeArray<float4> cubes : register(t4);
Texture1D<float4> line_ : register(t5);
Texture2DMS<float4> samples : register(t6);
Texture2D<float> shadow : register(t7);
Texture2DArray<float> shadows : register(t8);
Texture2D<uint4> whole : register(t9);
Buffer<float4> texels : register(t10);
ByteAddressBuffer bytes : register(t11);
struct Item { float3 a; uint b; float2x2 c; };
StructuredBuffer<Item> items : register(t12);
SamplerComparisonState compare : register(s1);

struct Results {
    float4 color : SV_Target0;
    uint4 numbers : SV_Target1;
    float depth : SV_DepthGreaterEqual;
    uint coverage : SV_Coverage;
};
Results ps_textures(float4 at : SV_Position, float3 uv : TEXCOORD0, centroid float4 more[2] : MORE, bool front : SV_IsFrontFace,
                    uint sample_ : SV_SampleIndex) {
    Results r;
    float4 c = flat_.SampleBias(smooth, uv.xy, 0.5, int2(1, -1)) + flat_.SampleLevel(smooth, uv.xy, 2) + flat_.SampleGrad(smooth, uv.xy, uv.xz, uv.yz);
    c += layers.Sample(smooth, uv) + volume.Sample(smooth, uv, int3(1, 2, 3)) + cube.Sample(smooth, uv) + cubes.SampleLevel(smooth, uv.xyzz, 0);
    c += line_.Sample(smooth, uv.x) + line_.SampleGrad(smooth, uv.x, uv.y, uv.z) + samples.Load(int2(at.xy), sample_) + cube.SampleGrad(smooth, uv, uv, uv.zyx);
    c += shadow.SampleCmp(compare, uv.xy, uv.z) + shadows.SampleCmpLevelZero(compare, uv, 0.5) + shadow.GatherCmp(compare, uv.xy, uv.z);
    c += flat_.GatherGreen(smooth, uv.xy, int2(1, 1)) + shadow.Load(int3(at.xy, 0)) + layers.Gather(smooth, uv);
    c += flat_.CalculateLevelOfDetail(smooth, uv.xy) + flat_.CalculateLevelOfDetailUnclamped(smooth, uv.xy);
    uint w, h, n, m;
    layers.GetDimensions(1, w, h, n, m);
    samples.GetDimensions(h, m, n);
    c += w + h + n + m + ddx(uv.x) + ddy_fine(uv.y) + fwidth(uv.z) + more[sample_ & 1];
    clip(c.a - 0.5);
    if (!front) discard;
    r.color = lerp(c, atan2(c, c.yxwz) + pow(abs(c), 2.2), step(0.5, c.x));
    r.numbers = whole.Load(int3(at.xy, 1), int2(1, 0)) + QuadReadAcrossX(w);
    r.depth = at.z + 0.1;
    r.coverage = 5;
    return r;
}

// Metal does not take as many textures that are read and written as arguments.
RWTexture2D<uint> many[13] : register(u0, space3);

[numthreads(4, 1, 1)]
void cs_many(uint3 id : SV_DispatchThreadID) {
    uint old = 0;
    [unroll] for (uint i = 0; i < 12; i++) {
        old += many[i][id.xy];
        many[i][id.xy] = old * 2 + i;
    }
    InterlockedAdd(many[12][uint2(0, 0)], old, old);
}

RWTexture2D<float4> image : register(u3);
RWTexture2DArray<float2> images : register(u4);
RWTexture3D<uint> cells : register(u5);
RWBuffer<uint> numbers_typed : register(u6);
AppendStructuredBuffer<Item> added : register(u7);
ConsumeStructuredBuffer<Item> taken : register(u8);
RWBuffer<float4> colors : register(u9);

[numthreads(8, 8, 1)]
void cs_buffers(uint3 id : SV_DispatchThreadID, uint3 inside : SV_GroupThreadID) {
    Item i = items[id.x];
    i.a = mul(i.c, i.a.xy).xyx + bytes.Load3(id.y * 4 + 2) + texels[id.x].xyz;
    if (i.b & 1) added.Append(i);
    else i = taken.Consume();
    image[id.xy] = image[id.xy + 1] * 0.5 + float4(i.a, i.b);
    images[id] = i.a.xy;
    uint old;
    InterlockedCompareExchange(numbers_typed[id.x], 3, 4, old);
    InterlockedExchange(cells[id], old, old);
    numbers_typed[id.y] = old + cells[id + 1];
    colors[id.x] = colors[id.y].wzyx;
    uint n, stride;
    items.GetDimensions(n, stride);
    raw.Store<uint64_t>(id.x * 8, uint64_t(n) << 33);
    raw.Store(id.x, reversebits(countbits(n)) + firstbitlow(n) + firstbithigh(int(n)) + inside.y);
    double unused = 0;
}

// Loops in loops, which are left from the middle in several ways.
[numthreads(4, 4, 4)]
void cs_jumps(uint3 id : SV_DispatchThreadID) {
    // tests/exe/d3d12.cpp has the same code.
    uint sum = id.z, steps = 0;
    [loop] for (uint i = 0; i < id.x + 2; i++) {
        [loop] for (uint j = 0; j < id.y + 2; j++) {
            uint k = raw.Load((sum & 15) * 4);
            [loop] while (k > 3 && ++steps < 200) {
                if (k == 7) { sum += 2; break; }
                if (k == 9 && steps > 9) return;
                k = raw.Load(((k + j) & 15) * 4);
                if (k == 11) continue;
                sum ^= k;
            }
            if (sum > 100) break;
            [branch] switch (k) {
            case 0: case 1: sum++; break;
            case 2: sum += raw.Load(8); continue;
            default: if (sum & 1) sum += 5; break;
            }
            sum += 3;
        }
        if ((sum & 15) == 5) { sum += 1000 + i; break; }
        do sum += raw.Load(((sum + i) & 15) * 4); while ((sum & 4) && ++steps < 200);
    }
    [branch] if (sum > 30 && (id.z == 1 || raw.Load(12) == 2)) sum += 5000;
    numbers[id.z * 16 + id.y * 4 + id.x] = sum;
}

// -enable-16bit-types makes these really small.
struct Small { half4 a; uint16_t2 b; int16_t c; half d; };
StructuredBuffer<Small> small : register(t13);
RWStructuredBuffer<Small> small_out : register(u10);
cbuffer SmallConstants : register(b2) { half4 small_a; int16_t small_b; float after; };

[numthreads(8, 1, 1)]
void cs_small(uint3 id : SV_DispatchThreadID) {
    Small s = small[id.x];
    s.a = sin(s.a) * small_a + half(after) + dot(s.a, s.a);
    s.b = max(s.b >> 1, uint16_t2(3, 4)) + uint16_t(small_b);
    s.c = -s.c / int16_t(3) + int16_t(s.a.x);
    s.d = half(s.c) + WaveActiveMax(s.d);
    small_out[id.x] = s;
}

// The same functions with 64 bits. The numbers of threads are in both halves, and the sums carry.
[numthreads(16, 1, 1)]
void cs_waves(uint i : SV_GroupIndex) {
    uint64_t before = WavePrefixSum((uint64_t(i) << 32) | (0xffffffffu - i));
    if (i < 8) raw.Store<uint64_t>(i * 8, before);
}
[numthreads(16, 1, 1)]
void cs_waveproducts(uint i : SV_GroupIndex) {
    uint64_t value = (uint64_t(i) << 32) | (2 * i + 1);
    uint64_t prefix = WavePrefixProduct(value);
    uint64_t product = WaveActiveProduct(value);
    if (i < 7) raw.Store<uint64_t>(i * 8, prefix);
    if (i == 7) raw.Store<uint64_t>(56, product);
}

[numthreads(16, 1, 1)]
void cs_wavesums(uint i : SV_GroupIndex) {
    uint64_t value = (uint64_t(i) << 32) | (0xffffffffu - i);
    int64_t negative = int64_t(3) - int64_t(i);
    uint64_t results[8] = {
        WaveActiveSum(value), WaveActiveMin(value), WaveActiveMax(value), uint64_t(WaveActiveMin(negative)),
        uint64_t(WaveActiveMax(negative)), WaveActiveBitOr(value), WaveReadLaneAt(value, 5),
        (WaveActiveAllEqual(value) ? 1 : 2) + (WaveReadLaneAt(i == 5, 5) ? 4 : 0) + (WaveReadLaneFirst(i == 0) ? 8 : 0),
    };
    if (i < 8) raw.Store<uint64_t>(i * 8, results[i]);
}

[numthreads(16, 1, 1)]
void cs_groups(uint3 group : SV_GroupID, uint i : SV_GroupIndex) {
    common[i] = i;
    GroupMemoryBarrierWithGroupSync();
    uint old;
    InterlockedAdd(common[0], i, old);
    raw.InterlockedMax(0, old);
    numbers[i] = WaveActiveSum(i) + WavePrefixCountBits(i > 2) + WaveReadLaneFirst(group.x) + common[(i + 1) & 15];
}

// Like Unreal Engine fills volumes: the geometry shader only copies, and names the layer.
struct Slice {
    float2 uv : TEXCOORD0;
    float4 position : SV_Position;
    uint layer : TEXCOORD1;
};
struct Placed {
    float2 uv : TEXCOORD0;
    float4 position : SV_Position;
    uint layer : SV_RenderTargetArrayIndex;
};
Slice vs_slice(uint i : SV_VertexID, uint instance : SV_InstanceID) {
    Slice v;
    v.uv = float2(i == 1 ? 2 : 0, i == 2 ? 2 : 0);
    v.position = float4(v.uv * 2 - 1, 0, 1);
    v.layer = instance;
    return v;
}
[maxvertexcount(3)]
void gs_slice(triangle Slice v[3], inout TriangleStream<Placed> stream) {
    Placed a = {v[0].uv, v[0].position, v[0].layer};
    Placed b = {v[1].uv, v[1].position, v[1].layer};
    Placed c = {v[2].uv, v[2].position, v[2].layer};
    stream.Append(a);
    stream.Append(b);
    stream.Append(c);
}
float4 ps_slice(Placed p) : SV_Target { return float4(p.uv, p.layer, 1); }

// A geometry shader that makes squares from points, one texel each, and leaves out some.
struct Spot {
    float value : VALUE;
    uint2 place : PLACE;
};
struct Square {
    float4 position : SV_Position;
    nointerpolation float4 color : COLOR;
};
Spot vs_spot(uint i : SV_VertexID, uint instance : SV_InstanceID) {
    Spot s = {i * 0.5 + 1, uint2(i, instance * 2)};
    return s;
}
[maxvertexcount(6)]
[instance(2)]
void gs_squares(point Spot spots[1], uint primitive : SV_PrimitiveID, uint again : SV_GSInstanceID, inout TriangleStream<Square> stream) {
    if (primitive == 2) return;
    Square s;
    s.color = float4(spots[0].value, primitive, again, 1);
    float2 corner = float2(spots[0].place.x, spots[0].place.y + again);
    for (uint i = 0; i < 4; i++) {
        s.position = float4((corner + float2(i & 1, i >> 1)) / float2(4, 4) * float2(2, -2) + float2(-1, 1), 0, 1);
        stream.Append(s);
    }
    stream.RestartStrip();
}
float4 ps_square(Square s) : SV_Target { return s.color; }

// Views of buffers that start in the middle of 16 bytes.
Buffer<uint> parts[3] : register(t0, space5);
Buffer<uint> part : register(t3, space5);
RWBuffer<uint> part_out : register(u0, space5);
[numthreads(1, 1, 1)]
void cs_parts() {
    uint size;
    part.GetDimensions(size);
    // The last two are outside.
    part_out[0] = part[0] + 1000 * size;
    part_out[1] = part[size];
    part_out[2] = part[~0u];
    for (uint i = 0; i < 3; i++) part_out[3 + i] = parts[i][i];
    part_out.GetDimensions(size);
    part_out[size] = 77;
    part_out[~0u] = 77;
}

// Numbers of type double, which Metal does not have.
struct Wide { double a; double b; int whole; uint pad; };
StructuredBuffer<Wide> wide : register(t0, space6);
RWStructuredBuffer<double> wide_out : register(u0, space6);
RWStructuredBuffer<uint> flags_out : register(u1, space6);
cbuffer Doubles : register(b0, space6) { double tiny; double others[2]; };
groupshared double kept[2];
[numthreads(1, 1, 1)]
void cs_double() {
    double a = wide[0].a, b = wide[0].b;
    wide_out[0] = a + b;
    wide_out[1] = a - b * tiny;
    wide_out[2] = a / b;
    wide_out[3] = fma(a, b, others[1]);
    wide_out[4] = max(a, b) + min(a, double(wide[0].whole));
    double sum = 0;
    for (int i = 0; i < 10; i++) sum += 0.1L * i;
    wide_out[5] = sum;
    kept[1] = -abs(a);
    wide_out[6] = kept[1];
    uint low, high;
    asuint(b, low, high);
    wide_out[7] = asdouble(low, high ^ 0x80000000u);
    flags_out[0] = (a > b ? 1 : 0) | (a < b ? 2 : 0) | (a == wide[0].a ? 4 : 0) | (a != b ? 8 : 0);
    flags_out[1] = asuint(float(a / 3));
    flags_out[2] = uint(int(b * -2.5));
    flags_out[3] = uint(a * 1000);
}

#if __SHADER_TARGET_MINOR >= 6
// Atomic functions with 64 bits that Metal does not have.
RWStructuredBuffer<uint64_t> sums : register(u0, space7);
groupshared uint64_t group_sum;
groupshared int64_t group_low;
[numthreads(32, 4, 1)]
void cs_longsum(uint3 id : SV_DispatchThreadID, uint index : SV_GroupIndex) {
    if (index == 0) group_sum = 0, group_low = 5;
    GroupMemoryBarrierWithGroupSync();
    uint64_t old, value = 0xffffffffull + id.x;
    InterlockedAdd(sums[0], value, old);
    InterlockedXor(sums[1], old);
    InterlockedMax(sums[2], old);
    // Counts up with comparing.
    uint64_t seen = sums[3], before;
    for (uint n = 0; n < 100000; n++) {
        InterlockedCompareExchange(sums[3], seen, seen + 0x100000001ull, before);
        if (before == seen) break;
        seen = before;
    }
    InterlockedAdd(group_sum, value);
    InterlockedMin(group_low, -int64_t(id.x) * 0x100000000ll);
    GroupMemoryBarrierWithGroupSync();
    if (index == 0) {
        InterlockedAdd(sums[4], group_sum);
        InterlockedMin(sums[5], uint64_t(group_low) & 0x7fffffffffffffffull);
    }
}
#endif

// Geometry shaders after a vertex shader or a domain shader. The second patch makes everything twice.
#define ECHO(name, shape, count, Stream) \
[maxvertexcount(count * 2)] \
void name(shape Corner corners[count], uint id : SV_PrimitiveID, inout Stream<Corner> stream) { \
    for (uint n = 0; n < (id == 1 ? 2 : 1); n++) { \
        for (uint i = 0; i < count; i++) { \
            Corner c = corners[i]; \
            c.color = float3(id + 1, i, corners[i].color.x); \
            stream.Append(c); \
        } \
        stream.RestartStrip(); \
    } \
}
ECHO(gs_echo_point, point, 1, PointStream)
ECHO(gs_echo_line, line, 2, LineStream)
ECHO(gs_echo_triangle, triangle, 3, TriangleStream)
