---
description: Pake 桌面壳（Coder.msi）的窗口尺寸与高 DPI
---
# Pake 桌面壳（Coder.msi）的窗口尺寸与高 DPI

适用条件：改 `dist/pake/Coder.msi` 的打包参数、排查 Pake 壳的窗口尺寸/DPI 表现、
或升级 pake-cli 时。服务端（`dist/coder/coder.exe`）与本文无关。

## 载体与版本

- CLI：`pake-cli`（npx 缓存安装）。本仓 2026-10-03 打出的 MSI 用的是 **3.16.4**；
  上游最新为 **3.17.5**（2026-10-15 查）。
- 构建脚本：`D:\MyFiles\workspace\skills\pake-webapp\scripts\build-pake.ps1`。
- **MSI 里的 exe 内嵌了完整的 `pake.json`**（明文 JSON，可直接读出真值）：
  解出 MSI 后在 exe 的字节流里搜 `"min_width"` 即可。本仓出厂值实测为
  `width:1200, height:780, min_width:800, min_height:600, zoom:100`。

## 已验证的缺陷：Windows 上两个尺寸字段的**单位不一致**

`pake-cli/src-tauri/src/app/window.rs`（3.16.4 的第 480-519 行；**3.17.5 逐字相同**，升级不解决）：

```rust
#[cfg(target_os = "windows")]
{
    let scale_factor = app.primary_monitor()...map(|m| m.scale_factor()).unwrap_or(1.0);
    let logical_width  = window_config.width  / scale_factor;   // --width 被当成「物理」像素
    let logical_height = window_config.height / scale_factor;
    window_builder = window_builder.inner_size(logical_width, logical_height);
}
#[cfg(not(target_os = "windows"))]
window_builder = window_builder.inner_size(window_config.width, window_config.height);  // 不除

// 之后（无平台分支）：
window_builder = window_builder.min_inner_size(min_w, min_h);   // --min-width 被当成「逻辑」像素
```

非 Windows 分支不除 → **原意是逻辑像素**，Windows 分支那次除法是单边加的。

**后果（用本仓出厂值实算）**：

| 缩放 | `--width/--height` 生效逻辑值 | min 约束（逻辑） | 最终逻辑 | 最终物理 |
|---|---|---|---|---|
| 100% | 1200.0 x 780.0 | 800x600 | 1200x780 | 1200x780 |
| 125% | 960.0 x 624.0 | 800x600 | 960x624 | 1200x780 |
| **150%** | **800.0 x 520.0** | 800x600 | **800x600** | 1200x900 |
| 175% | 685.7 x 445.7 | 800x600 | 800x600 | 1400x1050 |
| 200% | 600.0 x 390.0 | 800x600 | 800x600 | 1600x1200 |

2K 屏的 Windows 默认缩放就是 150% —— 那一行说明：
**`--min-width/--min-height` 在 ≥150% 缩放下会直接变成窗口尺寸，`--width/--height` 完全不起作用。**
（用户报告「窗口是 800x600」，与该行逐字吻合。）

**推论（改打包参数前先想清）**：在 Windows 上想让窗口有确定的**逻辑**尺寸，
唯一可靠的手段是把目标逻辑尺寸写进 `--min-width/--min-height`（并保证 `--width/--height`
不小于它）；按 `--width` 写会得到「目标物理像素」而非常见的「目标逻辑像素」。
反过来，若某台机器上窗口小得反常，先查它的显示缩放，而不是查打包参数。

## 已排除（排查同类问题时不必重查）

| 候选 | 排除依据 |
|---|---|
| `--zoom` 造成的缩放模糊 | 出厂 `zoom:100`；`inject/event.js` 只在 `zoom !== 100` 时才调 `set_zoom`；`factor = percent/100` 在 100 时是 no-op |
| 应用自定义 manifest 写错 DPI awareness | `src-tauri` 内无 `.manifest`，`build.rs` 仅 `tauri_build::build()`；awareness 由 tao 默认（PerMonitorV2）决定 |
| Pake 在 resize 时改窗口/缩放 | 全仓唯一 `on_window_event`（`lib.rs:360`）处理的是 `CloseRequested`（最小化到托盘），不碰尺寸与缩放 |
| CSS 伪缩放（`transform: scale` / `html.style.zoom`） | Pake 明确弃用 CSS 方案，走原生 `ZoomFactor`（`invoke.rs:251-254` 注释） |
| coder 前端自身有固定分辨率合成层 | `styles.css` 全量只有 2 处 `backdrop-filter: blur()`，都在模态/门禁遮罩上，非全局 |

## 未决：高 DPI 下 UI 模糊的直接机制

报告：2K 屏下窗口拖到半屏宽或全屏时 UI 模糊，只有铺满全屏那一瞬间短暂清晰。
**上述单位缺陷解释的是「窗口为什么是 800x600」，不是「为什么模糊」。**
模糊需要现场判据才能定因——本机缩放是 100%，无法复现；改缩放会影响用户整个桌面，未擅自执行。

三条候选机制与各自的**决定性现场判据**（只能靠现场观测区分，三者修法完全不同，
所以在没有判据前改代码就是猜）：

| # | 候选机制 | 决定性判据 | 若成立该怎么改 |
|---|---|---|---|
| H1 | 窗口/WebView 的 DPI 与显示器不匹配 → Windows 对窗口做位图拉伸 | 页面内 `window.devicePixelRatio` ≠ 系统缩放（如 1.0 而系统 1.5）；截图放大后**整窗**发虚（含原生边框文字） | 改 DPI 声明/`window_config` 的缩放换算 |
| H2 | WebView2 的 `RasterizationScale` 停在旧值 → 页面按 1× 栅格化后被放大 | `devicePixelRatio` 正确，但只有**页面内容**糊、标题栏清晰 | 改 WebView2 栅格化缩放 |
| H3 | 合成器复用了缩放后的陈旧帧（DWM/WebView2 侧） | 拖动/resize 期间清晰，静止后变糊；改窗口尺寸能短暂恢复 | 纯上游问题，本地无法修 |

**下次接手**：先要一张故障现场的原图（截图能直接量出「整窗发虚」（H1）还是「只页面发虚」（H2）），
或在 ≥150% 缩放机器上跑一次，再动代码。**不要在没判据的情况下改打包参数。**
已排除的六个方向见上表（`--zoom` / manifest DPI awareness / resize 改窗口 / CSS 伪缩放 /
coder 前端合成层 / 自定义 manifest）。
