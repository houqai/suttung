// A library whose ray tracing descriptions are inside it, not in the state object.

struct Payload { float4 color; };

GlobalRootSignature MyGlobalRootSignature = { "UAV(u0)" };
LocalRootSignature MyLocalRootSignature = { "RootConstants(num32BitConstants = 1, b0)" };
SubobjectToExportsAssociation MyLocalAssociation = { "MyLocalRootSignature", "rg_main;MyHitGroup" };
TriangleHitGroup MyHitGroup = { "", "ch_main" };
RaytracingShaderConfig MyShaderConfig = { 16, 8 };
RaytracingPipelineConfig MyPipelineConfig = { 1 };

RWStructuredBuffer<uint> output : register(u0);
cbuffer Local : register(b0) { uint value; };

[shader("raygeneration")]
void rg_main() {
    output[0] = value;
}

[shader("closesthit")]
void ch_main(inout Payload p, in BuiltInTriangleIntersectionAttributes at) {
    p.color = float4(at.barycentrics, 0, 1);
}
