import { describe, expect, it } from 'vitest'

import { loginUrl, pickQrUrl, stripTokenHash, tokenFromHash } from '@/state/lanLink'

/**
 * 扫码登录链路的纯逻辑。
 *
 * 每一条都对应一种「界面上看着正常、实际登不进去」的失败形态：
 * 1. 口令进了查询串 → 它随请求发给服务端、进访问日志与 `Referer`；
 * 2. 口令留在地址栏 → 进浏览历史与书签，下一个人打开浏览器就直接进；
 * 3. 半截链接 → 扫出来是打不开的地址，用户去怪网络；
 * 4. 选过的地址从候选里消失后仍沿用 → 二维码指向一个不存在的地址。
 */

const TOKEN = 'e963ffea02f331f100564611b7ff444e'

describe('扫码登录链接', () => {
  it('口令进哈希而不是查询串（查询串会随请求发给服务端）', () => {
    const url = loginUrl('http://192.168.1.5:7610', TOKEN)
    expect(url).toBe(`http://192.168.1.5:7610/#t=${TOKEN}`)
    expect(url.includes('?')).toBe(false)
  })

  it('地址末尾的斜杠被剥掉（两种写法得到同一个链接，不出现 //#t=）', () => {
    expect(loginUrl('http://192.168.1.5:7610/', TOKEN)).toBe(loginUrl('http://192.168.1.5:7610', TOKEN))
    expect(loginUrl('http://192.168.1.5:7610//', TOKEN).includes('//#')).toBe(false)
  })

  it('缺任一半就返回空串，不拼出半截链接', () => {
    expect(loginUrl('', TOKEN)).toBe('')
    expect(loginUrl('http://192.168.1.5:7610', '')).toBe('')
    expect(loginUrl('  ', `  ${TOKEN}  `)).toBe('') // 空白也算缺
    // 两端空白被 trim 掉，其余照常
    expect(loginUrl(' http://x:7610 ', ` ${TOKEN} `)).toBe(`http://x:7610/#t=${TOKEN}`)
  })

  it('口令经 encodeURIComponent，回读对称（含百分号也不丢）', () => {
    const weird = 'a%2+b c&d=e'
    const url = loginUrl('http://x:7610', weird)
    const hash = url.slice(url.indexOf('#'))
    expect(tokenFromHash(hash)).toBe(weird)
  })
})

describe('从地址栏读口令', () => {
  it('正常哈希能读出来', () => {
    expect(tokenFromHash(`#t=${TOKEN}`)).toBe(TOKEN)
    expect(tokenFromHash(`t=${TOKEN}`)).toBe(TOKEN) // 不带 # 也认
  })

  it('不是扫码进来的（哈希里没有 t）返回空串', () => {
    expect(tokenFromHash('')).toBe('')
    expect(tokenFromHash('#')).toBe('')
    expect(tokenFromHash('#other=1')).toBe('')
  })

  it('坏输入不抛错（这条路径在首屏，抛出去就是白屏）', () => {
    expect(() => tokenFromHash('#t=%')).not.toThrow()
    expect(tokenFromHash('#t=%')).toBe('%')
  })
})

describe('抹掉地址栏里的口令', () => {
  it('只去掉 hash，保留 path 与 query', () => {
    expect(stripTokenHash(`http://x:7610/s/abc?x=1#t=${TOKEN}`)).toBe('/s/abc?x=1')
    expect(stripTokenHash(`http://x:7610/#t=${TOKEN}`)).toBe('/')
  })

  it('结果里不含口令（否则它进了浏览历史与书签）', () => {
    const cleaned = stripTokenHash(`http://x:7610/#t=${TOKEN}`)
    expect(cleaned.includes(TOKEN)).toBe(false)
    expect(cleaned.includes('#')).toBe(false)
  })
})

describe('多网卡时的二维码首选地址', () => {
  const urls = ['http://192.168.1.5:7610', 'http://10.0.0.7:7610']

  it('没有候选时返回空串（不生成指向空气的二维码）', () => {
    expect(pickQrUrl([], '')).toBe('')
    expect(pickQrUrl([], 'http://stale:7610')).toBe('')
  })

  it('选过的地址仍在候选里就沿用它', () => {
    expect(pickQrUrl(urls, urls[1] as string)).toBe(urls[1])
  })

  it('选过的地址已消失时回落第一个（否则二维码指向不存在的地址而界面看着正常）', () => {
    expect(pickQrUrl(urls, 'http://192.168.9.9:7610')).toBe(urls[0])
    expect(pickQrUrl(urls, '')).toBe(urls[0])
  })
})
