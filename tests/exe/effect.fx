// The effect for d3d10.cpp. effect.fxo is this file compiled for fx_4_0. effect_child.fxo is the same as a child effect,
// which gets what is shared from a pool, and effect.fxo serves as the pool.
cbuffer Globals {
    float4x4 World : WORLD;
    float4 Tint = float4(1, 0.5, 0.25, 1);
    float Power <string UIName = "power"; float UIMin = 0.5;> = 2;
    bool On = true;
    int Count[3] = {1, 2, 3};
    row_major float3x2 Small;
    float3x2 Turned = {1, 2, 3, 4, 5, 6};
    uint Which;
};
cbuffer Lit { struct { float3 place; float range; float4 colors[2]; } Lights[2]; };
shared cbuffer Everywhere { float4 Common; };
tbuffer Table { float4 Rows[4]; };
Texture2D Diffuse <string File = "a.dds";>;
Texture2D Many[3];
shared Texture2D Shared;
SamplerState Point { Filter = MIN_MAG_MIP_POINT; AddressU = Wrap; MaxLOD = 5; };
BlendState Add { BlendEnable[0] = TRUE; SrcBlend = ONE; DestBlend = ONE; BlendOp = ADD; RenderTargetWriteMask[0] = 0x07; };
DepthStencilState NoDepth { DepthEnable = FALSE; StencilReadMask = 0x0f; BackFaceStencilPass = INCR; };
RasterizerState Solid { CullMode = NONE; DepthBias = 3; };
RasterizerState Both[2] { { CullMode = NONE; }, { FillMode = WIREFRAME; CullMode = NONE; } };
RenderTargetView Target;
string Title = "hello";

struct Out { float4 place : SV_Position; float2 at : TEXCOORD0; };
Out vs(float3 place : POSITION, float2 at : TEXCOORD0, uniform float size) {
    Out o;
    o.place = mul(float4(place * size, 1), World);
    o.at = at;
    return o;
}
float4 tinted(Out i) : SV_Target { return On ? Tint * Power / 4 : 0; }
float4 textured(Out i) : SV_Target { return Diffuse.Sample(Point, i.at) * 0.5 + Many[2].Sample(Point, i.at) * 0.5; }
float4 stored(Out i) : SV_Target { return Rows[2] + Lights[1].colors[1] + Common + Count[2] * 0.1 + Small[2][1]; }
float4 shared_one(Out i) : SV_Target { return Shared.Sample(Point, i.at) + Common; }
[maxvertexcount(3)] void gs(triangle Out i[3], inout TriangleStream<Out> s) { for (int k = 0; k < 3; k++) s.Append(i[k]); }

VertexShader Usual = CompileShader(vs_4_0, vs(1));
PixelShader All[3] = { CompileShader(ps_4_0, tinted()), CompileShader(ps_4_0, textured()), CompileShader(ps_4_0, stored()) };

technique10 First <int order = 1;> {
    pass Plain <string note = "n";> {
        SetVertexShader(CompileShader(vs_4_0, vs(0.5)));
        SetGeometryShader(NULL);
        SetPixelShader(CompileShader(ps_4_0, tinted()));
        SetBlendState(NULL, float4(0.1, 0.2, 0.3, 0.4), 0xffffffff);
        SetDepthStencilState(NoDepth, 5);
        SetRasterizerState(Solid);
    }
    pass Chosen {
        SetVertexShader(Usual);
        SetGeometryShader(CompileShader(gs_4_0, gs()));
        SetPixelShader(All[Which + 1]);
        SetBlendState(Add, Tint * 2, 0xffffffff);
        SetDepthStencilState(NoDepth, Which + 1);
        SetRasterizerState(Both[Which / 2]);
    }
}
technique10 Second {
    pass { SetRenderTargets(Target, NULL); SetVertexShader(Usual); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, shared_one())); }
    pass Streams { SetVertexShader(Usual); SetGeometryShader(ConstructGSWithSO(CompileShader(vs_4_0, vs(1)), "SV_Position.xyzw; TEXCOORD0.xy")); SetPixelShader(NULL); }
}
