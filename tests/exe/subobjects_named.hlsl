// Two local root signatures, which the state object associates by name.

struct Payload { float4 color; };

RaytracingAccelerationStructure scene : register(t0, space2);
GlobalRootSignature MyGlobal = { "UAV(u0), SRV(t0, space=2)" };
LocalRootSignature FirstLocal = { "RootConstants(num32BitConstants = 1, b0)" };
LocalRootSignature SecondLocal = { "RootConstants(num32BitConstants = 1, b1)" };

RWStructuredBuffer<uint> output : register(u0);
cbuffer First : register(b0) { uint first; };
cbuffer Second : register(b1) { uint second; };

[shader("raygeneration")]
void rg_first() {
    output[0] = first;
    RayDesc ray = { float3(10, 10, -1), 0, float3(0, 0, 1), 100 };
    Payload p = (Payload)0;
    TraceRay(scene, RAY_FLAG_NONE, 0xff, 0, 1, 0, ray, p);
}

[shader("miss")]
void miss_second(inout Payload p) {
    output[1] = second;
}
