/** 设置分区键（App 持有当前分区，Settings 只渲染它）。 */
export type SettingsTab =
  | 'general'
  | 'models'
  | 'agents'
  | 'inventory'
  | 'preview'
  | 'ext'
  | 'schedules'
  | 'runtime'
