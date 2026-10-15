// 设置页「模型」分区：用途绑定 + 模型库 + 失效引用（自 App.jsx 抽出，2026-10-15）。
//
// 目标不是「一堆模型卡」，而是先回答「谁在用哪个模型」，再管模型本身。
// 三块共用同一个真值：`purposeRows(settings.model_purposes, settings.llm_models, null)`
// ——用途区与模型卡上的「被 N 处引用」必须同源，否则会出现自相矛盾的一屏。
//
// 传 `null` 作草稿：**不再有草稿**。每个改动都当场写回服务端（`putSettingsNow`，由宿主提供），
// `settings` 就是已保存值，因此解析链直接按它算。
import { PurposeSection, DanglingSection, ModelLibraryList } from './settingsCardsModel.jsx'
import { purposeRows, draftFromSettings } from './settingsModel.js'

export function SettingsModelPanel({
  settings, defaultModelName, pickPurposeModel, openModelDialog, removeModel, clearPurposeBinding,
}) {
  const rows = purposeRows(settings.model_purposes, settings.llm_models, null)
  const bindings = draftFromSettings(settings)
  return (
    <>
      <PurposeSection
        purposes={settings.model_purposes}
        models={settings.llm_models}
        draft={bindings}
        onPick={pickPurposeModel}
      />

      <ModelLibraryList
        models={settings.llm_models}
        rows={rows}
        thinking={settings.thinking}
        defaultName={defaultModelName}
        onEdit={openModelDialog}
        onDelete={removeModel}
      />

      <DanglingSection
        rows={rows}
        models={settings.llm_models}
        onClear={clearPurposeBinding}
      />

      <p className="hint">
        上下文窗口用于自动压缩/裁剪历史（0 = 不限制）；最大输出为 0 时使用上游默认；
        Base URL 为空的模型不参与调用（但仍可留在列表里备用）。
        所有改动（含用途绑定与模型）一改就落盘，无需再点保存。
        子代理的模型在<strong>每个子代理进程启动时</strong>解析一次，改完对本任务内已派发的子代理不生效。
      </p>
    </>
  )
}
