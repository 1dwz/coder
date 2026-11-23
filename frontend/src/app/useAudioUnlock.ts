import { useEffect } from 'react'

import { unlockAudio } from '@/app/sound'

/**
 * 首次用户手势时解锁音频（浏览器自动播放策略）。
 *
 * 放在应用外壳里只挂一次：pointerdown / keydown 覆盖鼠标、触摸与键盘三类手势。
 * 两个监听各自 `once`，且依赖数组为空——解锁只做一次，与提示音开关无关
 * （关着时解锁是静音操作，无副作用；用户中途打开也来得及）。
 */
export function useAudioUnlock(): void {
  useEffect(() => {
    if (typeof window === 'undefined') return undefined
    const unlock = () => unlockAudio()
    window.addEventListener('pointerdown', unlock, { once: true })
    window.addEventListener('keydown', unlock, { once: true })
    return () => {
      window.removeEventListener('pointerdown', unlock)
      window.removeEventListener('keydown', unlock)
    }
  }, [])
}
