/** 设置 → 通用：外观（只存本机）+ 局域网访问读数。 */
import { api } from '../../../api/client'
import { usePoll } from '../../../state/hooks'
import { Button, Field, Segmented, Spinner } from '../../../components/kit'

export function General({
  theme,
  onTheme,
  density,
  onDensity,
  fontScale,
  onFontScale,
}: {
  theme: string
  onTheme: (v: string) => void
  density: string
  onDensity: (v: string) => void
  fontScale: number
  onFontScale: (v: number) => void
}) {
  const { data, error, reload } = usePoll(() => api.settings(), [], 0)
  return (
    <>
      <h3 className="set__h2">外观</h3>
      <p className="set__desc">这些偏好只存在本机浏览器，不写服务端设置。</p>
      <section className="set__section">
        <div className="set__grid">
          <Field label="主题">
            <Segmented
              ariaLabel="主题"
              value={theme}
              onChange={onTheme}
              options={[
                { value: 'dark', label: '深色' },
                { value: 'light', label: '浅色' },
                { value: 'night', label: '夜间' },
              ]}
            />
          </Field>
          <Field label="工具行密度">
            <Segmented
              ariaLabel="工具行密度"
              value={density}
              onChange={onDensity}
              options={[
                { value: 'compact', label: '紧凑' },
                { value: 'comfortable', label: '舒适' },
                { value: 'loose', label: '宽松' },
              ]}
            />
          </Field>
          <Field label={`正文字号 ${Math.round(fontScale * 100)}%`}>
            <input
              type="range"
              min={0.9}
              max={1.25}
              step={0.05}
              value={fontScale}
              onChange={(e) => onFontScale(Number(e.target.value))}
            />
          </Field>
        </div>
      </section>

      <h3 className="set__h2">局域网访问</h3>
      <p className="set__desc">同一网段的设备可以直接打开下面的地址；口令由服务端生成。</p>
      <section className="set__section">
        {error ? (
          <>
            <p className="notice notice--err">读取局域网设置失败：{error}</p>
            <Button size="sm" onClick={reload}>
              重新读取
            </Button>
          </>
        ) : !data ? (
          <Spinner label="读取设置" />
        ) : data.lan_enabled ? (
          <div className="list">
            {(data.lan_urls ?? []).map((u) => (
              <div key={u} className="list__row">
                <span className="mono">{u}</span>
              </div>
            ))}
            <div className="list__row">
              <span>口令</span>
              <b className="mono">{data.lan_token || '（未设置）'}</b>
            </div>
          </div>
        ) : (
          <p className="set__rowhint">局域网访问未开启（只监听本机回环）</p>
        )}
      </section>
    </>
  )
}
