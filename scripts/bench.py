#!/usr/bin/env python3
"""X-Monitor 自身开销配对基准（单进程同图层 A/B 交替开关实验）。

启动一个 --bench <secs> 进程，其主 runloop 每 tick 读一次 --bench-ctl 文件，
进程内切换 XMonDotBreath（不重启、不重建菜单、不引入启动噪声）。
本脚本按 ABBA 序列交替写控制文件，逐 tick 从 stdout 读取自身 RUSAGE_SELF
增量，并同步采集外部 WindowServer 累计 CPU 时间差分，输出 B-A 配对均值与 95% CI，
并对预热后的 A 态有效样本做绝对开销上限断言（性能回归护栏）。

禁止「操作前 N 秒 vs 操作后 M 秒」非配对差值：WindowServer 基线波动可达
±10~20pp，非配对差值会把噪声当成因果。
"""

import argparse
import json
import math
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN = ROOT / "target/release/x-monitor"
TICK_INTERVAL = 5.0  # 与 main.rs bench 模式固定的 ACTIVE_INTERVAL 一致

# t 分布双尾 95% 临界值（df 1..60）；更大样本近似正态
T_CRIT = [
    12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228,
    2.201, 2.179, 2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086,
    2.080, 2.074, 2.069, 2.064, 2.060, 2.056, 2.052, 2.048, 2.045, 2.042,
    2.040, 2.037, 2.035, 2.032, 2.030, 2.028, 2.026, 2.024, 2.023, 2.021,
    2.020, 2.018, 2.017, 2.015, 2.014, 2.013, 2.012, 2.011, 2.010, 2.009,
    2.008, 2.007, 2.006, 2.005, 2.004, 2.003, 2.002, 2.002, 2.001, 2.000,
]

# ABBA 块重复：A=0（呼吸关）B=1（呼吸开），相邻配对 B - A
PATTERN = (0, 1, 1, 0)

# A 态绝对开销护栏（仅对预热后的有效样本均值判定，留足机器与 CI 抖动余量）
GUARD_SAMPLE_MS = 25.0
GUARD_STATUS_MS = 10.0
GUARD_SELF_CORE_PCT = 1.5


def parse_ps_time(s: str) -> float:
    """ps 的 TIME 列 mm:ss.xx 或 hh:mm:ss.xx → 秒。"""
    parts = [float(x) for x in s.split(":")]
    if len(parts) == 3:
        return parts[0] * 3600 + parts[1] * 60 + parts[2]
    if len(parts) == 2:
        return parts[0] * 60 + parts[1]
    return parts[0] if parts else 0.0


def window_server_cpu_seconds() -> float | None:
    out = subprocess.check_output(["ps", "-A", "-o", "pid=,time=,comm="], text=True)
    for line in out.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3 and Path(parts[2]).name == "WindowServer":
            return parse_ps_time(parts[1])
    return None


def paired_stats(diffs: list[float]) -> tuple[float, float, float]:
    """返回 (均值, 95%CI 下界, 95%CI 上界)。"""
    n = len(diffs)
    if n == 0:
        return 0.0, 0.0, 0.0
    mean = statistics.fmean(diffs)
    if n < 2:
        return mean, mean, mean
    se = statistics.stdev(diffs) / math.sqrt(n)
    # T_CRIT[i] 对应 df=i+1；n 组配对自由度 df=n-1，故取 T_CRIT[n-2]
    t = T_CRIT[n - 2] if 2 <= n <= len(T_CRIT) + 1 else 1.96
    return mean, mean - t * se, mean + t * se


def fmt_ci(mean: float, lo: float, hi: float, unit: str) -> str:
    return f"{mean:+.3f}{unit} 95%CI [{lo:+.3f}, {hi:+.3f}]"


def main() -> int:
    ap = argparse.ArgumentParser(description="X-Monitor 单进程 A/B 交替配对基准")
    ap.add_argument("--binary", type=Path, default=DEFAULT_BIN, help="x-monitor 二进制路径")
    ap.add_argument("--rounds", type=int, default=12, help="有效 tick 数（须为偶数，默认 12 = 6 组配对）")
    ap.add_argument("--label", default="A/B", help="实验标签，便于区分不同全开状态")
    args = ap.parse_args()

    if not args.binary.exists():
        print(f"error: 二进制不存在 {args.binary}，先运行 cargo build --release", file=sys.stderr)
        return 2
    if args.rounds < 4 or args.rounds % 2 != 0:
        print("error: --rounds 须为 ≥4 的偶数", file=sys.stderr)
        return 2

    # 首个 tick 在 +1s，丢弃前 2 个 tick 做预热，使有效样本恰好从 ABBA 块起点开始；
    # 多留 6s 保证 exit timer 收尾
    warmup_ticks = 2
    total_secs = 1.0 + (args.rounds + warmup_ticks) * TICK_INTERVAL + 6.0
    print(
        f"[bench] {args.label} binary={args.binary} rounds={args.rounds} "
        f"duration={total_secs:.0f}s tick={TICK_INTERVAL:.0f}s (单进程 ABBA 交替)",
        flush=True,
    )

    prev_ws = window_server_cpu_seconds()
    if prev_ws is None:
        print("error: 未找到 WindowServer 进程，无法采集外部 CPU 差分", file=sys.stderr)
        return 1

    samples: list[dict] = []
    with tempfile.TemporaryDirectory(prefix="xmon-bench-") as tmp:
        ctl = Path(tmp) / "ctl"
        seq = 1
        # 控制文件格式：首行递增序号（供 Rust 侧握手等待写入完成），次行 0/1
        ctl.write_text(f"{seq}\n{PATTERN[0]}\n")
        proc = subprocess.Popen(
            [str(args.binary), "--bench", str(total_secs), "--bench-ctl", str(ctl)],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        assert proc.stdout is not None
        prev_mono = time.monotonic()
        tick_idx = 0
        # 启动处 apply_bench_ctl 读的是初始 ctl（PATTERN[0]），并在 t_0 立即 update_breath；
        # 之后每读完一行写新 ctl，它会在本 tick 末尾立即生效，成为下一行对应的区间状态
        expected = PATTERN[0]
        try:
            for line in proc.stdout:
                if not line.startswith("BENCH_TICK_JSON "):
                    continue
                tick = json.loads(line[len("BENCH_TICK_JSON "):])
                ctl_timeout = tick.get("ctl_timeout", 0)
                if ctl_timeout == 1:
                    raise RuntimeError(f"tick {tick_idx} ctl 握手超时（ctl_timeout=1）")
                ws = window_server_cpu_seconds()
                mono = time.monotonic()
                if ws is None or ws < prev_ws:
                    raise RuntimeError(
                        f"tick {tick_idx} WindowServer CPU 时间异常："
                        f"prev_ws={prev_ws}，ws={ws}（可能 WindowServer 重启）"
                    )
                # 交叉断言：打印 flag 与实际下发到圆点图层的 breath 必须一致，
                # 且都等于上一拍写入的 ctl；这一条能抓住「延迟一拍生效」的相位错
                if tick["flag"] != expected or tick["breath"] != expected:
                    raise RuntimeError(
                        f"tick {tick_idx} 相位错位：期望 ctl={expected}，"
                        f"实际 flag={tick['flag']} breath={tick['breath']}"
                    )
                # 前 warmup_ticks 个区间只用做基线与对齐；之后进入有效配对样本
                if tick_idx >= warmup_ticks:
                    wall = mono - prev_mono
                    seg_s = tick["seg_s"]
                    if abs(seg_s - TICK_INTERVAL) > 1.0:
                        raise RuntimeError(
                            f"tick {tick_idx} 区间长度 {seg_s:.2f}s ≠ {TICK_INTERVAL:.0f}s，"
                            "说明突发升级或降频打乱了配对节奏"
                        )
                    if tick["flag"] not in (0, 1):
                        raise RuntimeError(f"tick {tick_idx} flag={tick['flag']} 非法（相位未对齐）")
                    samples.append({
                        "flag": tick["flag"],
                        "self_core_pct": tick["seg_cpu_core_pct"],
                        "ws_core_pct": (ws - prev_ws) / wall * 100.0 if wall > 0 else 0.0,
                        "sample_ms": tick["sample_ns"] / 1e6,
                        "menu_ms": tick["menu_ns"] / 1e6,
                        "status_ms": tick["status_ns"] / 1e6,
                        "seg_s": seg_s,
                    })
                    s = samples[-1]
                    print(
                        f"  tick {tick_idx:2d} flag={s['flag']} breath={tick['breath']} "
                        f"ctl_timeout={ctl_timeout} seg={s['seg_s']:.2f}s "
                        f"self={s['self_core_pct']:.3f}% ws={s['ws_core_pct']:.3f}% "
                        f"sample={s['sample_ms']:.3f}ms menu={s['menu_ms']:.3f}ms "
                        f"status={s['status_ms']:.3f}ms",
                        flush=True,
                    )
                prev_ws, prev_mono = ws, mono
                tick_idx += 1
                # 本行输出后写下一拍 ctl（带递增序号），本 tick 末尾的 apply_bench_ctl
                # 等序号增长后立即生效，消除 stdout 与文件写入的竞态
                seq += 1
                expected = PATTERN[tick_idx % len(PATTERN)]
                ctl.write_text(f"{seq}\n{expected}\n")
                if len(samples) >= args.rounds:
                    break
            if len(samples) >= args.rounds:
                proc.terminate()
            err = proc.stderr.read() if proc.stderr else ""
            ret = proc.wait(timeout=10)
            if ret != 0 and len(samples) < args.rounds:
                raise RuntimeError(f"bench 进程退出码 {ret}:\n{err[-2000:]}")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=5)

    if len(samples) < args.rounds:
        print(f"error: 只采集到 {len(samples)}/{args.rounds} 个有效 tick", file=sys.stderr)
        return 1

    # 相邻两轮必为不同 flag，按 (B - A) 计算配对差；同 flag 直接报错，杜绝假配对
    pairs = []
    for i in range(0, args.rounds, 2):
        x, y = samples[i], samples[i + 1]
        if x["flag"] == y["flag"]:
            raise RuntimeError(f"第 {i // 2 + 1} 组配对 flag 均为 {x['flag']}，ABBA 对齐失败")
        pairs.append((x, y) if x["flag"] == 0 else (y, x))
    self_diffs = [b["self_core_pct"] - a["self_core_pct"] for a, b in pairs]
    ws_diffs = [b["ws_core_pct"] - a["ws_core_pct"] for a, b in pairs]
    a_rows = [r for r in samples if r["flag"] == 0]
    b_rows = [r for r in samples if r["flag"] == 1]

    def avg(rows, key):
        return statistics.fmean(r[key] for r in rows) if rows else 0.0

    print(f"[bench] {args.label} 结果（B=1 减 A=0，{len(pairs)} 组配对）：")
    print("  self (RUSAGE_SELF 单核%)   " + fmt_ci(*paired_stats(self_diffs), "pp"))
    print("  WindowServer (外部 ps 差分) " + fmt_ci(*paired_stats(ws_diffs), "pp"))
    print(
        f"  A: core={avg(a_rows, 'self_core_pct'):.3f}% "
        f"sample={avg(a_rows, 'sample_ms'):.3f}ms menu={avg(a_rows, 'menu_ms'):.3f}ms "
        f"status={avg(a_rows, 'status_ms'):.3f}ms"
    )
    print(
        f"  B: core={avg(b_rows, 'self_core_pct'):.3f}% "
        f"sample={avg(b_rows, 'sample_ms'):.3f}ms menu={avg(b_rows, 'menu_ms'):.3f}ms "
        f"status={avg(b_rows, 'status_ms'):.3f}ms"
    )
    print("  说明：--bench 自身 CPU 不含 WindowServer；WindowServer 由外部 ps 累计时间差分采集。")
    guards = [
        ("A sample_ms", avg(a_rows, "sample_ms"), GUARD_SAMPLE_MS, "ms"),
        ("A status_ms", avg(a_rows, "status_ms"), GUARD_STATUS_MS, "ms"),
        ("A self_core_pct", avg(a_rows, "self_core_pct"), GUARD_SELF_CORE_PCT, "%"),
    ]
    violated = [
        f"{name}={actual:.3f}{unit} > {limit:.3f}{unit}"
        for name, actual, limit, unit in guards
        if actual > limit
    ]
    if violated:
        print("[bench] 性能回归护栏失败：" + "; ".join(violated), file=sys.stderr)
        return 1
    print(
        f"[bench] 性能回归护栏通过（A 态有效样本均值上限：sample≤{GUARD_SAMPLE_MS:.1f}ms, "
        f"status≤{GUARD_STATUS_MS:.1f}ms, self_core≤{GUARD_SELF_CORE_PCT:.1f}%）"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
