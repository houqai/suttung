// Each patch has at most 64 lines. Compute their offsets in patch order so the
// output is deterministic even when different lines finish out of order.
struct Isolines {
    uint first, count, instance, partition, corners;
};
// The draw arguments give the exact number of vertices, including for a culled patch.
// A short stream output buffer only takes whole primitives.
static uint line_words(uint vertices, uint used, uint4 layout) {
    uint room = layout.w > used ? (layout.w - used) / 4u : 0u;
    uint words = layout.y * layout.z;
    return min(vertices / layout.z, room / words) * words;
}
kernel void output_lines(device uint* to [[buffer(0)]], const device uint* from [[buffer(1)]],
                         const device uint* words [[buffer(2)]], const device uint& used [[buffer(3)]],
                         const device uint& vertices [[buffer(4)]], constant uint4& layout [[buffer(5)]],
                         uint id [[thread_position_in_grid]], uint total [[threads_per_grid]]) {
    uint count = line_words(vertices, used, layout);
    for (uint i = id; i < count; i += total) {
        uint word = words[i % layout.y];
        if (word != ~0u) to[used / 4u + i] = from[i / layout.y * layout.x + word];
    }
}
kernel void advance_lines(device uint& used [[buffer(0)]], const device uint& vertices [[buffer(1)]],
                          constant uint4& layout [[buffer(2)]]) {
    used += 4u * line_words(vertices, used, layout);
}
static uint segments(float f, uint partition) {
    uint n = uint(ceil(clamp(f, 1.0f, 64.0f)));
    if (partition == 2u) return 1u << (32u - clz(n - 1u));
    if (partition == 3u) return min(n | 1u, 63u);
    if (partition == 4u) return (n + 1u) & ~1u;
    return n;
}
static float position_on_line(uint i, uint n, float f, uint partition) {
    if (i == 0u) return 0.0f;
    if (i == n) return 1.0f;
    if (partition < 3u || n == 2u) return float(i) / float(n);
    f = partition == 3u ? clamp(f, 1.0f, 63.0f) : clamp(f, 2.0f, 64.0f);
    float outer = (f - float(n - 2u)) / (2.0f * float(n));
    return outer + float(i - 1u) * (1.0f - 2.0f * outer) / float(n - 2u);
}
kernel void isolines(device uint4* coords [[buffer(0)]], device uint4* args [[buffer(1)]],
                     const device half2* factors [[buffer(2)]], constant Isolines& s [[buffer(3)]],
                     uint id [[thread_position_in_grid]]) {
    uint local_id = id / 64u, line = id % 64u;
    uint at = 0u;
    for (uint p = 0u; p <= local_id; ++p) {
        uint index = s.first + p;
        float2 f = float2(factors[index]);
        bool active_patch = all(f > 0.0f) && !any(isnan(f));
        uint density = active_patch ? uint(ceil(min(f.x, 64.0f))) : 0u;
        uint n = active_patch ? segments(f.y, s.partition) : 1u;
        uint length = s.corners == 1u ? n + 1u : n * 2u;
        if (p == local_id && line < density) {
            float v = float(line) / float(density);
            for (uint j = 0; j < length; ++j) {
                uint i = s.corners == 1u ? j : (j + 1u) / 2u;
                float u = position_on_line(i, n, f.y, s.partition);
                coords[at + line * length + j] = uint4(as_type<uint2>(float2(u, v)), index, s.instance);
            }
        }
        at += density * length;
    }
    if (local_id + 1u == s.count && line == 0u) {
        args[0] = uint4(at, 1u, 0u, s.instance);
        args[1] = uint4((at + 31u) / 32u, 1u, 1u, 0u);
        // The last threadgroup may be short. Padding must never run the domain shader.
        for (uint j = at; j % 32u; ++j) coords[j] = uint4(~0u);
    }
}
