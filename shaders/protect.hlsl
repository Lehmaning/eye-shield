// 数据驱动效果管线（单一计算着色器 + cbuffer feature flags 运行时分支）
// flags 位：1=模糊目标可用（blur 已跑过）、2=棋盘格互补色、4=黑白抖动网点
// 棋盘格开启时优先于网点；全部关闭时直通显示原图（只受亮度系数缩放）
// 棋盘格公式 = Eye-Shield 论文 Algorithm 1（sRGB 编码值上计算 RMS 平均）

cbuffer Params : register(b0)
{
    uint  g_width;
    uint  g_height;
    uint  g_flags;
    uint  g_grid;
    uint  g_pixsize;
    float g_alpha;
    float g_gamma;
    float g_pad;
};

Texture2D<float4> g_src   : register(t0);
Texture2D<float4> g_targ  : register(t1);
RWTexture2D<float4> g_out : register(u0);

[numthreads(8, 8, 1)]
void main(uint3 dtid : SV_DispatchThreadID)
{
    uint2 p = dtid.xy;
    if (p.x >= g_width || p.y >= g_height) return;

    float3 img = saturate(g_src[p].rgb);
    float3 outp;

    if ((g_flags & 2u) != 0u)
    {
        // 棋盘格互补色：两格均方根均值正好等于模糊目标 targ
        uint2 cell = (g_grid == 1u) ? uint2(p.x, p.y) : (p / g_grid);
        bool masked = ((cell.x + cell.y) & 1u) != 0u;
        if (masked)
        {
            float3 targ = saturate(g_targ[p].rgb);
            float3 comp2 = 2.0 * targ * targ - img * img;
            outp = sqrt(max(comp2, 0.0));
        }
        else
        {
            // 未遮挡格：原样显示原始像素
            outp = img;
        }
    }
    else if ((g_flags & 4u) != 0u)
    {
        // 黑白抖动网点：一半格子压暗 50%（privscrn 同款的简化版）
        uint2 pc = p / max(g_pixsize, 1u);
        bool dithered = ((pc.x + pc.y) & 1u) != 0u;
        outp = dithered ? (img * 0.5) : img;
    }
    else
    {
        // 直通：只显示原图
        outp = img;
    }

    g_out[p] = float4(saturate(outp * g_alpha + g_gamma), 1.0);
}