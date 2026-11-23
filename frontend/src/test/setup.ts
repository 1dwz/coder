import { afterEach } from 'vitest'
import { cleanup } from '@testing-library/react'

// happy-dom 不会在用例之间清 DOM：不清的话上一条用例的节点会留在 body 里，
// 断言 `getByText` 就可能命中「上一条的残留」，表现为偶发红/偶发绿（本仓踩过）。
afterEach(() => {
  cleanup()
  document.body.innerHTML = ''
  localStorage.clear()
})
