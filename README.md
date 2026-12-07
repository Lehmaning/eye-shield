# Eye-Shield for Windows

> Windows 屏幕防窥工具。抓屏后做高斯模糊与互补色棋盘格合成，再以分层窗口覆盖到屏幕上。近处看是正常画面，远处看是模糊画面。
> 这是依据论文描述独立实现的版本，没有使用论文作者发布的代码。

## 状态

个人使用与内部研究阶段。当前只在本机 Windows 11 上验证过。

## 专利风险提示

算法思想来自 USENIX Security 2023 论文《Eye-Shield: Real-Time Protection of Mobile Device Screen Information from Shoulder Surfing》。
该算法可能落入密歇根大学已授权专利 US 12,792,787 B2 的权利要求范围。
本仓库不包含专利有效性判断，也不构成法律意见。公开分发或商业使用前，请自行做专利自由实施分析，或联系密歇根大学技术转移部门取得许可。

## 构建

需要 Rust 1.85 以上、Windows 10 以上、带 D3D11 的显卡。

```powershell
cargo build --release
```

产物是 `target/release/eyeshield_native.exe` 与 `target/release/eyeshield_service.exe`。

## 运行方式

覆盖层程序直接运行 `eyeshield_native.exe`。服务由 `eyeshield_service.exe` 安装后提供开机自启与进程监管。
服务安装脚本位于部署目录的 `install-service.ps1`，需要管理员权限运行。

## 配置

运行时配置在 `%LOCALAPPDATA%\EyeShield\config.toml`。程序每秒检查一次文件修改时间，改动后自动热重载。
配置项说明见仓库内的 `docs` 目录。

## 热键

- `Ctrl+Alt+F`：切换防窥效果开启或关闭。
- `Ctrl+Alt+B`：切换亮度档位。
- `Ctrl+Alt+Q`：退出覆盖层程序。

## 日志

覆盖层日志写在 `%LOCALAPPDATA%\EyeShield\overlay.log`。

## 许可证

本项目采用 Apache-2.0 许可证，见 `LICENSE`。
注意本项目的算法实现涉及前述专利风险，许可证不提供专利授权，也不免除使用者自行评估专利的义务。

## 引用

```bibtex
@inproceedings{tang2023eyeshield,
  title     = {Eye-Shield: Real-Time Protection of Mobile Device Screen Information from Shoulder Surfing},
  author    = {Tang, Brian and Shin, Kang G.},
  booktitle = {32nd USENIX Security Symposium (USENIX Security 23)},
  year      = {2023},
  url       = {https://www.usenix.org/conference/usenixsecurity23/presentation/tang}
}
```