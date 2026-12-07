// Eye-Shield 高斯模糊(生成模糊目标 targ)
// 论文在 sRGB 编码值上直接做模糊与 RMS 平均,这里保持一致

cbuffer BlurParams : register(b0)
{
    uint  g_width;
    uint  g_height;
    uint  g_radius;
    uint  g_horizontal;
    float g_sigma;
    float g_pad0;
    float g_pad1;
    float g_pad2;
};

Texture2D<float4> g_src  : register(t0);
RWTexture2D<float4> g_out : register(u0);

[numthreads(8, 8, 1)]
void main(uint3 dtid : SV_DispatchThreadID)
{
    uint2 p = dtid.xy;
    if (p.x >= g_width || p.y >= g_height) return;

    float4 sum = float4(0,0,0,0);
    float wsum = 0.0;
    float inv2s2 = -1.0 / (2.0 * g_sigma * g_sigma);
    [loop]
    for (int d = -(int)g_radius; d <= (int)g_radius; ++d)
    {
        int2 q = (g_horizontal != 0) ? int2((int)p.x + d, (int)p.y) : int2((int)p.x, (int)p.y + d);
        q = clamp(q, int2(0,0), int2((int)g_width-1, (int)g_height-1));
        float w = exp(float(d*d) * inv2s2);
        sum += g_src[uint2(q)] * w;
        wsum += w;
    }
    g_out[p] = sum / wsum;
}
