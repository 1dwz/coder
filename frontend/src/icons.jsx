// 图标：统一的 SVG 基座 + 各具体图标。
//
// 从 App.jsx 抽出：这些是**纯展示、无状态**的叶子组件，与主界面逻辑无关，
// 却占了主文件开头 25 行。抽出的另一收益是图标可以被其它模块复用而不必
// 从 App.jsx 里 import（那会形成循环依赖）。

const Svg = ({ children, size = 15, ...rest }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
    strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" {...rest}>{children}</svg>
)
export const IcoTerminal = (p) => <Svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M7 10l2.5 2L7 14M12.5 14H17" /></Svg>
export const IcoFolder = (p) => <Svg {...p}><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" /></Svg>
export const IcoFile = (p) => <Svg {...p}><path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" /><path d="M14 3v5h5" /></Svg>
export const IcoEdit = (p) => <Svg {...p}><path d="M12 20h9" /><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z" /></Svg>
export const IcoWrench = (p) => <Svg {...p}><path d="M14.7 6.3a4 4 0 0 0 5 5l-9.4 9.4a2.8 2.8 0 0 1-4-4z" /></Svg>
export const IcoClock = (p) => <Svg {...p}><circle cx="12" cy="12" r="9" /><path d="M12 7v5l3 2" /></Svg>
export const IcoChevron = ({ size = 13 }) => <Svg size={size}><path d="M6 9l6 6 6-6" /></Svg>
export const IcoChevronRight = ({ size = 13 }) => <Svg size={size}><path d="M9 6l6 6-6 6" /></Svg>
export const IcoSearch = (p) => <Svg {...p}><circle cx="11" cy="11" r="7" /><path d="M20 20l-3.2-3.2" /></Svg>
export const IcoPlus = (p) => <Svg {...p}><path d="M12 5v14M5 12h14" /></Svg>
export const IcoTrash = (p) => <Svg {...p}><path d="M4 7h16M9 7V5a1 1 0 0 1 1-1h4a1 1 0 0 1 1 1v2M6 7l1 13a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-13" /></Svg>
export const IcoPin = ({ filled, size = 13 }) => (
  <Svg size={size} fill={filled ? 'currentColor' : 'none'}>
    <path d="M9 4h6l-1 6 3.5 3.5H6.5L10 10z" /><path d="M12 13.5V20" />
  </Svg>
)
export const IcoSidebar = (p) => <Svg {...p}><rect x="3" y="4" width="18" height="16" rx="3" /><path d="M9.5 4v16" /></Svg>
export const IcoBrain = (p) => <Svg {...p}><path d="M12 5a3 3 0 0 0-3 3v.5A2.5 2.5 0 0 0 7 11a2.5 2.5 0 0 0 .6 5A3 3 0 0 0 12 19V5z" /><path d="M12 5a3 3 0 0 1 3 3v.5A2.5 2.5 0 0 1 17 11a2.5 2.5 0 0 1-.6 5A3 3 0 0 1 12 19" /></Svg>
export const IcoUp = (p) => <Svg strokeWidth="2.2" {...p}><path d="M12 19V5M5 12l7-7 7 7" /></Svg>
export const IcoQuestion = (p) => <Svg {...p}><circle cx="12" cy="12" r="9" /><path d="M9.4 9.4a2.6 2.6 0 0 1 5.1.7c0 1.7-2.5 1.9-2.5 3.4" /><path d="M12 17.1v.3" /></Svg>
export const IcoSun = (p) => <Svg {...p}><circle cx="12" cy="12" r="4" /><path d="M12 2.5v2.4M12 19.1v2.4M2.5 12h2.4M19.1 12h2.4M4.9 4.9l1.7 1.7M17.4 17.4l1.7 1.7M19.1 4.9l-1.7 1.7M6.6 17.4l-1.7 1.7" /></Svg>
export const IcoMoon = (p) => <Svg {...p}><path d="M20.2 14.2A8.5 8.5 0 0 1 9.8 3.8a8.5 8.5 0 1 0 10.4 10.4z" /></Svg>
/// 目标（靶心）：外圆 + 内圆 + 中心点（长期目标条 / /goal 命令用）。
export const IcoGoal = (p) => (
  <Svg {...p}><circle cx="12" cy="12" r="8.5" /><circle cx="12" cy="12" r="4.2" /><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none" /></Svg>
)
/// 暂停：圆圈内两竖（目标条「停止目标」）。
export const IcoPause = (p) => (
  <Svg {...p}><circle cx="12" cy="12" r="8.5" /><path d="M10 8.5v7M14 8.5v7" /></Svg>
)
/// 恢复（播放）：圆圈内三角（目标条「恢复」——与 IcoPause 同位置互斥出现）。
/// 用 play 语义而不是「重做/刷新」箭头：恢复是「接着上次继续跑」，不是从头重来。
export const IcoPlay = (p) => (
  <Svg {...p}><circle cx="12" cy="12" r="8.5" /><path d="M10.2 8.6l5.3 3.4-5.3 3.4z" /></Svg>
)
