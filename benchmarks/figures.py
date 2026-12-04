"""Regenerate the README's benchmark figures and the recorded demo's preview.

Use matplotlib 3.10.9. All measurements come from the tracked reports.
"""
import json
from pathlib import Path
import re

import matplotlib
matplotlib.use("Agg")
from matplotlib import pyplot as plt
from matplotlib.patches import FancyBboxPatch

ROOT = Path(__file__).resolve().parents[1]
MEDIA = ROOT / "docs/media"
BLUE = "#486589"
GREEN = "#167761"
INK = "#152831"


def query_medians():
    report = (ROOT / "docs/performance-query.md").read_text(encoding="utf-8")
    rows = dict(re.findall(r"^\| ((?:Eager|Compact), run [12]) \| (\d+\.\d+) ms", report, re.M))
    return [(float(rows[f"Eager, run {i}"]), float(rows[f"Compact, run {i}"])) for i in (1, 2)]


def panel(axis, title, labels, values, decimals):
    axis.set_title(title, loc="left", fontweight="bold", color=INK, pad=14)
    axis.barh(labels, values, color=[BLUE, GREEN] * (len(values) // 2), height=0.61)
    axis.invert_yaxis()
    axis.set_xlim(0, max(values) * 1.30)
    for index, value in enumerate(values):
        axis.text(value + max(values) * .025, index, f"{value:.{decimals}f}", va="center", color=INK)
    axis.spines[:].set_visible(False)
    axis.tick_params(length=0, colors=INK)
    axis.tick_params(axis="x", bottom=False, labelbottom=False)


def benchmarks():
    query = query_medians()
    storage = json.loads((ROOT / "benchmarks/storage/results.json").read_bytes())["sql_profile"]["summary"]
    fig, axis = plt.subplots(figsize=(9.2, 3.0), layout="constrained")
    panel(axis, "Rust reverse-dependency query p50 (ms)",
          ["Eager, run 1", "Compact, run 1", "Eager, run 2", "Compact, run 2"],
          [value for pair in query for value in pair], 2)
    axis.set_xlabel("10,160 nodes · 10,080 edges · Includes per-request index construction", loc="left")
    fig.savefig(MEDIA / "rust-query.png", dpi=144, facecolor="white")
    plt.close(fig)

    fig, axes = plt.subplots(1, 2, figsize=(10.4, 2.3), layout="constrained")
    fig.suptitle("ClickHouse latest-state query · 4,096 historical observations",
                 x=.02, ha="left", fontweight="bold", color=INK)
    labels = ["By version", "By partition"]
    plans = [storage[key] for key in ("baseline", "current")]
    panel(axes[0], "Client p50 (ms)", labels, [p["client_ms_p50"] for p in plans], 1)
    panel(axes[1], "Median tracked query memory (MB)", labels,
          [p["memory_usage_median"] / 1_000_000 for p in plans], 1)
    fig.savefig(MEDIA / "clickhouse.png", dpi=144, facecolor="white")
    plt.close(fig)


def preview():
    dark = "#101a20"
    fig = plt.figure(figsize=(12.8, 6.4), dpi=100, facecolor=dark)
    axis = fig.add_axes([0, 0, 1, 1], xlim=(0, 1280), ylim=(0, 640))
    axis.set_axis_off()
    axis.text(80, 500, "Software\nKnowledge Graph", color="#eef5f3", fontsize=59,
              fontweight="bold", linespacing=1.03, va="top")
    axis.text(84, 251, "Trace a dependency fix to the release\nthat’s still running.", color="#a5ead7",
              fontsize=24, linespacing=1.25, va="top")
    axis.text(84, 91, "RUST  /  NATS JETSTREAM  /  CLICKHOUSE", color="#bdcfce",
              fontsize=13, fontweight="bold")
    capture = json.loads((ROOT / "docs/demo/data/capture.json").read_bytes())
    path = capture["production_path_after_source_fix"]
    labels = ["Security advisory", "Locked package", "Build artifact", "Deployment", "Environment"]
    assert [edge["kind"] for edge in path] == ["affects", "depends_on", "deploys", "runs_in"]
    for i, label in enumerate(labels):
        y = 493 - i * 96
        if i:
            axis.plot([1060, 1060], [y + 48, y + 96], color="#79b6a9", lw=2)
        axis.add_patch(FancyBboxPatch((927, y), 267, 48, boxstyle="round,pad=0,rounding_size=7",
                                     facecolor="#19282f", edgecolor="#547078", lw=1.3))
        axis.text(946, y + 24, label, color="#eef5f3", fontsize=13, va="center")
    fig.savefig(ROOT / "docs/demo/social-preview.png", facecolor=dark)
    plt.close(fig)


if __name__ == "__main__":
    benchmarks()
    preview()
