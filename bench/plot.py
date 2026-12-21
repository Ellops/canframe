"""Render canframe Intel, Motorola, and CAN-FD 1M-frame throughput chart.

    python bench/plot.py        # writes docs/bench.png
"""

from __future__ import annotations

from pathlib import Path

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

SURFACE, INK, INK_2, GRID, AXIS = "#ffffff", "#191919", "#666666", "#e7e7e7", "#c2c2c2"
BLUE, GREEN = "#257de0", "#0aac23"
OUT = Path(__file__).resolve().parent.parent / "docs" / "bench.png"


def style(ax, ylabel: str) -> None:
    ax.set_facecolor(SURFACE)
    ax.set_ylabel(ylabel, color=INK_2)
    ax.grid(axis="y", color=GRID, linewidth=0.6)
    ax.set_axisbelow(True)
    for side in ("top", "right"):
        ax.spines[side].set_visible(False)
    for side in ("left", "bottom"):
        ax.spines[side].set_color(AXIS)
    ax.tick_params(colors=INK_2, length=0)


def main() -> None:
    plt.rcParams.update({"font.family": ["Segoe UI", "DejaVu Sans"], "font.size": 9})
    fig, ax = plt.subplots(figsize=(9.6, 4.2), dpi=160, facecolor=SURFACE)

    labels = [
        "Intel 8 B\n(3 signals)",
        "Motorola 8 B\n(3 signals)",
        "CAN-FD 64 B\n(5 mixed signals)",
    ]
    enc_m = [6.535, 3.190, 2.925]
    dec_m = [19.575, 4.774, 5.903]
    enc_ns = [153.0, 313.5, 341.9]
    dec_ns = [51.1, 209.5, 169.4]

    x = np.arange(len(labels))
    w = 0.34
    b1 = ax.bar(x - w / 2, enc_m, width=w, color=BLUE, label="Encode")
    b2 = ax.bar(x + w / 2, dec_m, width=w, color=GREEN, label="Decode")
    for bar, val, ns in zip(b1, enc_m, enc_ns):
        ax.text(bar.get_x() + bar.get_width() / 2, val + 0.4, f"{val:.2f}M/s\n({ns:.1f} ns)", ha="center", va="bottom", fontsize=8, color=INK)
    for bar, val, ns in zip(b2, dec_m, dec_ns):
        ax.text(bar.get_x() + bar.get_width() / 2, val + 0.4, f"{val:.2f}M/s\n({ns:.1f} ns)", ha="center", va="bottom", fontsize=8, color=INK)

    ax.set_xticks(x, labels)
    ax.set_ylim(0, 24.0)
    style(ax, "throughput (million frames / second)")
    ax.set_title(
        "canframe: no_std runtime codec throughput across 1,000,000 frames per workload",
        loc="left",
        color=INK,
        fontsize=12,
        fontweight="bold",
        pad=14,
    )
    ax.text(
        0.0,
        1.01,
        "Windows 11 AMD64, single-threaded --release, zero heap allocation  |  source: bench/results.md",
        transform=ax.transAxes,
        color=INK_2,
        fontsize=8,
    )
    ax.legend(frameon=False, loc="upper right", ncol=2, fontsize=8.5, labelcolor=INK_2)
    fig.tight_layout()
    OUT.parent.mkdir(parents=True, exist_ok=True)
    fig.savefig(OUT, facecolor=SURFACE)
    print(f"wrote {OUT}")


if __name__ == "__main__":
    main()
