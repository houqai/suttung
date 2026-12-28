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

[numthreads(16, 1, 1)]
void cs_groups(uint3 group : SV_GroupID, uint i : SV_GroupIndex) {
    common[i] = i;
    GroupMemoryBarrierWithGroupSync();
    uint old;
    InterlockedAdd(common[0], i, old);
    raw.InterlockedMax(0, old);
    numbers[i] = WaveActiveSum(i) + WavePrefixCountBits(i > 2) + WaveReadLaneFirst(group.x) + common[(i + 1) & 15];
}
