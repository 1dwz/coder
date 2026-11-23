/**
 * `ui/` 的唯一入口。
 *
 * 分层铁律（ADR-11）：`ui/**` 只接受 props —— 不读全局状态、不发请求、不 import
 * `state/` `api/` `features/`。由 `gates/archBoundary.test.mjs` 机械检查。
 */
export { Badge } from './Badge'
export { Bar } from './Bar'
export { Box } from './Box'
export { Button } from './Button'
export { ErrorBoundary } from './ErrorBoundary'
export { Field } from './Field'
export { ListPicker, type PickerOption } from './ListPicker'
export { Modal } from './Modal'
export { Row } from './Row'
export { Toolbar } from './Toolbar'
