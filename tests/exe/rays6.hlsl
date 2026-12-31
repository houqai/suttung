// A library of shaders for ray tracing. shaders6.sh compiles it, since that needs dxc.

RaytracingAccelerationStructure scene : register(t0);
RWStructuredBuffer<float4> image : register(u0);
Texture2D<float4> pictures[] : register(t0, space1);
SamplerState nearest : register(s0);
SamplerState own_nearest : register(s0, space3);
cbuffer Settings : register(b0) {
    uint flags, mask, add, times;
};
// These come from the shader tables.
cbuffer Own : register(b0, space3) {
    float3 tint;
    uint picture;
};
ByteAddressBuffer own : register(t0, space3);

struct Payload {
    float4 color;
    uint depth;
    uint seen;
};
struct Shadow {
    bool is_lit;
};
struct Ball {
    float3 normal;
};
struct Sum {
    float a, b;
};

[shader("raygeneration")]
void rg_main() {
    uint2 at = DispatchRaysIndex().xy;
    RayDesc ray = {float3(at + 0.5, -1), 0, float3(0, 0, 1), 100};
    Payload p = {float4(0, 0, 0, 0), 0, 0};
    TraceRay(scene, flags, mask, add, times, 0, ray, p);
    Sum sum = {p.color.w, p.seen};
    CallShader(0, sum);
    image[at.y * DispatchRaysDimensions().x + at.x] = float4(p.color.xyz, sum.a);
}
[shader("miss")]
void ms_sky(inout Payload p) {
    p.color = float4(WorldRayDirection().z * 0.5, tint.x, RayTCurrent(), p.depth);
}
[shader("miss")]
void ms_light(inout Shadow s) {
    s.is_lit = true;
}
[shader("closesthit")]
void ch_triangle(inout Payload p, in BuiltInTriangleIntersectionAttributes at) {
    // A second ray goes back from here. What it meets throws a shadow.
    Shadow s = {false};
    if (p.depth == 0) {
        RayDesc ray = {WorldRayOrigin() + WorldRayDirection() * RayTCurrent(), 0.01, float3(0, 0, -1), 100};
        TraceRay(scene, RAY_FLAG_SKIP_CLOSEST_HIT_SHADER | RAY_FLAG_ACCEPT_FIRST_HIT_AND_END_SEARCH, 2, 0, 0, 1, ray, s);
    }
    p.color = float4(at.barycentrics, tint.y + PrimitiveIndex(), InstanceID() + InstanceIndex() * 0.25 + (s.is_lit ? 1000 : 0));
    p.color.xyz *= pictures[NonUniformResourceIndex(picture)].SampleLevel(nearest, 0.5, 0).xyz;
    p.color.x += own.Load<float>(4) + GeometryIndex();
}
[shader("anyhit")]
void ah_triangle(inout Payload p, in BuiltInTriangleIntersectionAttributes at) {
    p.seen++;
    if (at.barycentrics.x > 0.5) IgnoreHit();
    if (tint.z == 9) AcceptHitAndEndSearch();
}
[shader("intersection")]
void is_ball() {
    // A ball with a radius of 1 around (1, 1, 0).
    float3 o = ObjectRayOrigin() - float3(1, 1, 0), d = ObjectRayDirection();
    float b = dot(o, d), c = dot(o, o) - 1, r = b * b - c;
    if (r < 0) return;
    Ball ball = {o + d * (-b - sqrt(r))};
    if (!ReportHit(-b - sqrt(r), 7, ball)) return;
    ball.normal = 5;
    ReportHit(-b + sqrt(r), 8, ball); // is farther away
}
[shader("closesthit")]
void ch_ball(inout Payload p, in Ball ball) {
    p.color = float4(ball.normal * tint.x, HitKind() + RayTMin());
}
[shader("callable")]
void ca_sum(inout Sum sum) {
    sum.a = sum.a + sum.b * 100 + tint.x + pictures[1].SampleLevel(own_nearest, 0.5, 0).x - 2;
}
