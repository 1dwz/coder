# 缺陷：高分辨率（2K）下 Pake 壳窗口 UI 模糊

**特性目录**：`specs/015-pake-window-blur/`
**报告**（用户原话）：PC 端开了 2K 分辨率后，窗口拉到一半宽或者全屏时，软件 UI 变得模糊，
只有铺满全屏那一下短暂清晰。窗口是 800x600。
**载体**：Pake 3.16.4 打包的 `Coder.msi`（Tauri 2 / WebView2），不是 coder 服务端本身。
**状态**：定因中（已证实 1 处真实缺陷；模糊的直接机制待确认）

---

## 复现

**环境条件**（缺一不可，这也是本机无法复现的原因）：

| 条件 | 本机实测 | 报告者 |
|---|---|---|
| 显示器 | 2560x1440（**同一规格**） | 2K |
| Windows 显示缩放 | **100%**（`LOGPIXELSX = 96`，`Win8DpiScaling = 0`） | 推测 ≥150% |
| 应用 | 已装 MSI 才能看 | 已装 |

**症状**：窗口拖到约半屏宽、或铺满全屏时 UI 模糊；只有「铺满全屏那一瞬间」短暂清晰。

**本机为何没能复现**：缩放是 100%。改缩放会影响用户正在使用的整个桌面（且需重启资源管理器），
属破坏性操作，未擅自执行。

---

## 已证实（可复核）

### A. 出厂 exe 内嵌的窗口配置（实证，非推断）

从 `dist/pake/Coder.msi` 解出 exe（`.tmp/probe_pake_cfg.py`），其内嵌 `pake.json` 片段：

```json
{ "url": "http://127.0.0.1:7610", "width": 1200, "height": 780,
  "resizable": true, "zoom": 100, "min_width": 800, "min_height": 600 }
```

即：**`--min-width 800 --min-height 600` 是显式传入的；`--width/--height` 用的是默认 1200x780。**

### B. Pake 3.16.4 在 Windows 上的窗口尺寸**单位不一致**（读码实证）

`pake-cli/src-tauri/src/app/window.rs:480-519`：

```rust
#[cfg(target_os = "windows")]
{
    let scale_factor = app.primary_monitor()....map(|m| m.scale_factor()).unwrap_or(1.0);
    let logical_width  = window_config.width  / scale_factor;   // ← 除以缩放：--width 被当成「物理」像素
    let logical_height = window_config.height / scale_factor;
    window_builder = window_builder.inner_size(logical_width, logical_height);
}
#[cfg(not(target_os = "windows"))]
window_builder = window_builder.inner_size(window_config.width, window_config.height);  // ← 非 Windows 不除

// 随后（无平台分支）：
window_builder = window_builder.min_inner_size(min_w, min_h);   // ← 不除：--min-width 被当成「逻辑」像素
```

**同一份配置里两个字段用了两套单位**。非 Windows 分支不除，说明**原意是逻辑像素**，
Windows 分支那次除法是单边加的。

### C. 由此算出的实际窗口（与报告者的「800x600」吻合）

| 缩放 | `--width/--height` 生效逻辑值 | min 约束（逻辑） | **最终逻辑** | 最终物理 |
|---|---|---|---|---|
| 100% | 1200.0 x 780.0 | 800x600 | 1200x780 | 1200x780 |
| 125% | 960.0 x 624.0 | 800x600 | 960x624 | 1200x780 |
| **150%** | **800.0 x 520.0** | 800x600 | **800x600** | **1200x900** |
| 175% | 685.7 x 445.7 | 800x600 | 800x600 | 1400x1050 |
| 200% | 600.0 x 390.0 | 800x600 | 800x600 | 1600x1200 |

**2K 屏的 Windows 默认缩放就是 150%**，该行正是「最终 800x600」——
与报告者说的「窗口是 800x600」逐字吻合。也就是说：
**传进去的 `--min-width/--min-height` 在 ≥150% 缩放下直接变成了窗口尺寸，而 `--width/--height` 完全没起作用。**

### D. 上游（截至 3.17.5）**未修**——升级 pake-cli 不解决 B/C

把 3.17.5 的 tarball 拉下来逐行比对 `src-tauri/src/app/window.rs`：

- `inner_size(window_config.width / scale_factor)` —— **逐字相同**
- `min_inner_size(min_w, min_h)`（不换算） —— **逐字相同**

两版之间的差异全在 secondary window（`pake-N` 标签）、`title_bar.js` 注入、capability 用例等，
与窗口尺寸/DPI 无关。3.17.x 的发布说明里也没有 DPI / 模糊相关条目
（只新增了 GitHub Action 的 `--min-width/--min-height` 参数）。
**结论：升级不是解法；要不要改只能在我们自己的打包参数层或给上游提 issue。**

---

## 已排除（附排除依据）

| 候选 | 排除依据 |
|---|---|
| **`--zoom` 造成的缩放模糊** | `zoom: 100`（出厂配置）。`inject/event.js:1436` 只在 `zoom !== 100` 时才调 `set_zoom`；且 `invoke.rs:257` 的 `factor = percent/100` 在 100 时是 `1.0`（no-op）。 |
| **应用自定义 manifest 写错 DPI awareness** | `src-tauri` 内没有 `.manifest`，`build.rs` 仅调 `tauri_build::build()`；DPI awareness 由 tao 的默认（PerMonitorV2）决定。 |
| **Pake 在 resize 时改窗口/缩放** | 全仓只有一处 `on_window_event`（`lib.rs:360`），处理的是 `CloseRequested`（最小化到托盘），不碰尺寸与缩放。 |
| **CSS `transform: scale` / `html.style.zoom` 伪缩放** | Pake 明确弃用 CSS 方案（`invoke.rs:251-254` 的注释），走原生 `ZoomFactor`。 |
| **coder 前端自身有固定分辨率的合成层** | `frontend/src/styles.css` 全量只有 2 处 `backdrop-filter: blur()`（模态遮罩 `:1509`、门禁遮罩 `:1967`），都是局部遮罩，不产生全页固定分辨率图层；`index.html` 的 viewport 也是常规写法。 |
| **Pake 有自定义 manifest 覆盖 DPI awareness** | `src-tauri` 内无 `.manifest`；`build.rs` 只有 `tauri_build::build()`。 |

---

## 待证：模糊的直接机制（需要报告者的信息）

上面 A/B/C 解释的是「窗口为什么是 800x600」，**不是**「为什么模糊」。模糊需要额外的机制，
以下三个候选都能产生「尺寸相关 + 全屏瞬间短暂清晰」这一组合，但**只能通过现场观测区分**：

| # | 候选机制 | 现场判据（决定性） |
|---|---|---|
| H1 | **窗口/WebView 的 DPI 与显示器不匹配** → Windows 对窗口做位图拉伸 | 页面内 `window.devicePixelRatio` ≠ 系统缩放（如 1.0 而系统 1.5）；截屏放大会看到整窗一致的发虚（含原生边框文字） |
| H2 | **WebView2 的 `RasterizationScale` 停在旧值** → 页面按 1× 栅格化后被放大 | `devicePixelRatio` 正确，但只有**页面内容**糊、窗口标题栏清晰 |
| H3 | **合成器复用了缩放后的陈旧帧**（DWM/WebView2 侧的合成问题） | 拖动/resize 期间清晰，静止后变糊；改窗口尺寸能短暂恢复 |

三者要的修法完全不同（改 DPI 声明 / 改 WebView2 栅格化缩放 / 纯上游问题无法本地修），
因此**在没有现场判据前改代码就是猜**。

---

## 影响面

- **只影响 Pake 壳**（`dist/pake/Coder.msi`），不影响 coder 服务端；同一 MSI 的所有用户都可能遇到。
- **`--width/--height` 在 Windows 上语义与文档/其它平台不一致**（B/C 条）：这是独立于模糊的**确定缺陷**，
  任何人按文档传 `--width 1400` 都会得到 1400 物理像素而非 1400 逻辑像素的窗口。
  已记入 `.coder/memory/pake桌面壳.md` 与 pake 技能的 `references/gotchas.md`。
- 无数据污染：纯 UI 渲染问题，不写库、不改文件。

---

## 结论（本轮）

**`partial`**：

- **已定因并留痕**：窗口尺寸异常（B/C，可复核）；四条候选原因已用证据排除。
- **未定因**：模糊的直接机制 —— 缺现场判据，**本机缩放 100% 无法复现**，
  改系统缩放会影响用户正在使用的整个桌面，未擅自执行。
- **未改任何代码**：符合「没有复现证据不许改代码」。B/C 虽是确定缺陷，但其修法在
  **第三方包内**（改 npx 缓存不持久、升级无效），且它**不解释模糊**，因此不在本轮落地。
- **尚需用户回答**：已问过一次「你找到的模糊原因是什么」（附三个候选机制），**超时未答**。
  下次接手的首选动作是**要一张故障现场的原图**（能直接区分「整窗发虚」还是「只页面发虚」，
  即 H1/H2 之别），而不是继续在本地猜。
