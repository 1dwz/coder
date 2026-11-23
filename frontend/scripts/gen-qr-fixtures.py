#!/usr/bin/env python3
"""用**独立实现**（python-qrcode）生成 `frontend/src/text/qr.fixtures.ts` 的基准矩阵。

为什么需要它：`frontend/src/text/qr.ts` 是从零手写的二维码编码器。它错了不会抛异常、
不会类型不匹配，只会让手机扫不出来——所以每一处都必须拿一个独立实现逐模块比对。
这个脚本就是基准数据的**来源**，fixture 文件顶部注明了它的存在与用法。

用法（在仓库根目录）：

    python -m pip install --target .tmp/pylibs qrcode
    python frontend/scripts/gen-qr-fixtures.py

可选：装 zxing-cpp 后加 `--roundtrip`，会用 ZXing 参考解码器把同一批矩阵解码回读，
是「手机真能扫出来」最接近的离线证据。

    python -m pip install --target .tmp/pylibs zxing-cpp pillow numpy
    python frontend/scripts/gen-qr-fixtures.py --roundtrip

**不要用 segno 当逐模块基准**：它的 `write_padding_bits` 在比特流已对齐时仍补 8 个 0 比特
（`8 - len % 8`），多出一个 0x00 填充码字；标准、Nayuki qrcodegen 与 python-qrcode 都是
`(8 - len % 8) % 8`。两者产出都可解码，但矩阵不同，逐模块比对会全红。
（这条是旧树实测留下的，别重新踩。）
"""
import argparse
import json
import os
import random
import string
import sys

sys.path.insert(0, os.path.join('.tmp', 'pylibs'))
import qrcode  # noqa: E402
from qrcode.constants import ERROR_CORRECT_M  # noqa: E402
from qrcode.util import QRData, MODE_8BIT_BYTE, lost_point  # noqa: E402

# 等级 M 各版本的字节容量（4 + 计数位 + 8n <= 容量 × 8）
CAP_M = {1: 14, 2: 26, 3: 42, 4: 62, 5: 84, 6: 106, 7: 122, 8: 152, 9: 180, 10: 213}
ALPHABET = string.ascii_lowercase + string.digits + ':/.-_#?=&+'
random.seed(20261116)
OUT = os.path.join('frontend', 'src', 'text', 'qr.fixtures.ts')


def matrix_of(text, version, mask):
    qr = qrcode.QRCode(version=version, error_correction=ERROR_CORRECT_M,
                       box_size=1, border=0, mask_pattern=mask)
    # 显式字节模式：QRData 默认选「最紧凑」模式，纯数字/大写载荷会走数字或字母数字模式，
    # 那样比对的就不是同一份比特流了。
    qr.add_data(QRData(text.encode('utf-8'), mode=MODE_8BIT_BYTE))
    qr.make(fit=False)
    return [[1 if b else 0 for b in row] for row in qr.get_matrix()]


def rand(n):
    return ''.join(random.choice(ALPHABET) for _ in range(n))


def build_cases():
    """返回 `[{text, version, mask, scores, bestMask, rows}]`（roundtrip 与 to_ts 共用这一形状）。"""
    token = 'e963ffea02f331f100564611b7ff444e'
    specs = [
        # (载荷, 版本, 要落盘的强制掩码)
        ('A', 1, 3),
        ('https://example.com', 2, 2),
        (f'http://192.168.1.5:7610/#t={token}', 4, 6),
        (rand(CAP_M[7]), 7, 1),
        (rand(CAP_M[10]), 10, 7),
        # 非 ASCII：钉住 UTF-8 取字节这条路径（qr.ts 用 TextEncoder，这里是 encode('utf-8')）
        (f'扫码登录：http://192.168.1.5:7610/#t={token}', 5, 4),
        # 真实使用形态：多网卡场景下最长的候选地址（IPv4 四段数字 + 端口 + 口令）
        (f'http://192.168.100.200:65535/#t={token}', 6, 0),
    ]
    out = []
    for text, version, mask in specs:
        # 8 个掩码的罚分：用于验证 qr.ts 的「自动选掩码」与参考实现一致。
        # 注意 argmin 可能不是 specs 里那个 mask——那是**有意的**：`mask` 是强制值，
        # 用来逐模块比对矩阵；`bestMask` 用来验证罚分函数。两者是不同的判据。
        scores = [lost_point(matrix_of(text, version, m)) for m in range(8)]
        best = min(range(8), key=lambda m: scores[m])
        out.append({
            'text': text,
            'version': version,
            'mask': mask,
            'scores': scores,
            'bestMask': best,
            'rows': [''.join(str(b) for b in row) for row in matrix_of(text, version, mask)],
        })
    return out


def roundtrip(cases):
    """用 ZXing 参考解码器把矩阵解码回读；未安装 zxing-cpp 时跳过。"""
    try:
        import numpy as np
        from PIL import Image
        import zxingcpp
    except ImportError:
        print('（未安装 zxing-cpp / pillow / numpy，跳过解码回读）')
        return 0
    scale, quiet = 8, 4
    failed = 0
    for c in cases:
        mods = [[int(ch) for ch in row] for row in c['rows']]
        n = len(mods)
        size = (n + quiet * 2) * scale
        img = np.full((size, size), 255, dtype=np.uint8)
        for y in range(n):
            for x in range(n):
                if mods[y][x]:
                    y0, x0 = (y + quiet) * scale, (x + quiet) * scale
                    img[y0:y0 + scale, x0:x0 + scale] = 0
        got = [r for r in zxingcpp.read_barcodes(Image.fromarray(img))
               if r.format == zxingcpp.BarcodeFormat.QRCode and r.text == c['text']]
        if not got:
            failed += 1
            print(f"FAIL 解码回读失败: v{c['version']} mask{c['mask']} {c['text'][:40]!r}")
        else:
            print(f"  ok 解码回读: v{c['version']} mask{c['mask']} ec={got[0].ec_level}")
    return failed


HEADER = '''/**
 * 二维码基准矩阵——**由独立实现生成，请勿手改**。
 *
 * 来源：python-qrcode（`qrcode.QRCode(version=…, error_correction=ERROR_CORRECT_M,
 * mask_pattern=…).make(fit=False)` + `QRData(…, mode=MODE_8BIT_BYTE)`），
 * 生成脚本 `frontend/scripts/gen-qr-fixtures.py`（`--roundtrip` 会用 ZXing 解码回读）。
 *
 * 用途：`qr.test.ts` 用它逐模块比对 `qr.ts` 的输出。二维码错了不会抛异常，只会让手机
 * 扫不出来——所以这部分必须由独立实现钉住，而不是靠「看起来像二维码」。
 *
 * `scores` 是该实现的罚分函数（ISO/IEC 18004 §7.8.3 四条）算出的 8 个掩码得分，
 * `bestMask` 为其 argmin——用于验证 `qr.ts` 的罚分与选掩码行为。
 *
 * 重新生成（改了载荷或想扩展版本覆盖时）：
 *
 *     python -m pip install --target .tmp/pylibs qrcode
 *     python frontend/scripts/gen-qr-fixtures.py
 */

export type QrFixture = {
  text: string
  version: number
  mask: number
  scores: number[]
  bestMask: number
  rows: string[]
}

export const QR_FIXTURES: QrFixture[] = [
'''


def to_ts(cases):
    parts = [HEADER]
    for c in cases:
        rows = ',\n'.join(f"      '{r}'" for r in c['rows'])
        text = json.dumps(c['text'], ensure_ascii=False)
        parts.append('  {')
        parts.append(f'    text: {text},')
        parts.append(f"    version: {c['version']},")
        parts.append(f"    mask: {c['mask']},")
        parts.append(f"    scores: [{', '.join(str(s) for s in c['scores'])}],")
        parts.append(f"    bestMask: {c['bestMask']},")
        parts.append('    rows: [')
        parts.append(rows)
        parts.append('    ],')
        parts.append('  },')
    parts.append(']')
    return '\n'.join(parts) + '\n'


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--roundtrip', action='store_true', help='额外用 zxing-cpp 解码回读')
    args = ap.parse_args()
    if not os.path.isdir(os.path.join('.tmp', 'pylibs')):
        sys.exit('缺少依赖：先执行 python -m pip install --target .tmp/pylibs qrcode')
    cases = build_cases()
    if args.roundtrip:
        failed = roundtrip(cases)
        if failed:
            sys.exit(f'解码回读失败 {failed} 项，未写入 fixture')
    with open(OUT, 'w', encoding='utf-8', newline='\n') as fh:
        fh.write(to_ts(cases))
    print(f'已写入 {OUT}（{len(cases)} 个用例，{os.path.getsize(OUT)} 字节）')


if __name__ == '__main__':
    main()
