# -*- coding: utf-8 -*-
"""一键把 HTML 材料输出为 PDF（使用系统自带 Edge，无需联网）。

用法：双击「一键输出PDF.bat」，或在命令行运行 `python make_pdf.py`。
输出到同目录的 预览PDF\\ 文件夹；若目标 PDF 正被阅读器打开占用，
会另存为 「xxx_新.pdf」并提示。
"""
import os
import shutil
import subprocess
import sys
import tempfile
import time

BASE = os.path.dirname(os.path.abspath(__file__))
OUT_DIR = os.path.join(BASE, "预览PDF")
TEMP_DIR = os.path.join(os.environ.get("TEMP", BASE), "pzm-make-pdf")

# (源 HTML, 输出 PDF 名)
JOBS = [
    ("01_项目研究报告.html", "01_项目研究报告.pdf"),
    ("02_答辩提纲.html", "02_答辩提纲.pdf"),
    ("03_查新报告.html", "03_查新报告.pdf"),
]

EDGE_CANDIDATES = [
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
]

WAIT_AFTER_PRINT = 45   # 等待 Edge 写出 PDF 的最长时间（秒）
COPY_RETRY = 5          # 目标文件被占用时的重试次数


def find_edge():
    for path in EDGE_CANDIDATES:
        if os.path.isfile(path):
            return path
    return None


def wait_file(path, timeout):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if os.path.isfile(path) and os.path.getsize(path) > 4096:
            return True
        time.sleep(1)
    return False


def print_one(edge, html_path, pdf_name):
    """渲染单个 HTML → 临时 PDF → 拷贝到 预览PDF。返回 (状态, 提示)。"""
    html_path = os.path.join(BASE, html_path)
    if not os.path.isfile(html_path):
        return "skip", "找不到源文件 " + html_path

    os.makedirs(TEMP_DIR, exist_ok=True)
    tmp_pdf = os.path.join(TEMP_DIR, pdf_name)
    if os.path.isfile(tmp_pdf):
        os.remove(tmp_pdf)

    profile = tempfile.mkdtemp(prefix="edge-pdf-")
    url = "file:///" + html_path.replace("\\", "/")
    cmd = [
        edge, "--headless", "--disable-gpu", "--no-first-run",
        "--user-data-dir=" + profile,
        "--no-pdf-header-footer",
        "--print-to-pdf=" + tmp_pdf,
        url,
    ]
    subprocess.run(cmd, capture_output=True)

    if not wait_file(tmp_pdf, WAIT_AFTER_PRINT):
        shutil.rmtree(profile, ignore_errors=True)
        return "fail", "Edge 未能生成 PDF（请确认没有其他 Edge 进程卡住）"

    os.makedirs(OUT_DIR, exist_ok=True)
    target = os.path.join(OUT_DIR, pdf_name)
    for _ in range(COPY_RETRY):
        try:
            shutil.copy2(tmp_pdf, target)
            shutil.rmtree(profile, ignore_errors=True)
            return "ok", target
        except PermissionError:
            time.sleep(2)
    # 目标被阅读器占用 → 另存为 _新
    alt = os.path.join(OUT_DIR, pdf_name.replace(".pdf", "_新.pdf"))
    shutil.copy2(tmp_pdf, alt)
    shutil.rmtree(profile, ignore_errors=True)
    return "busy", alt


def main():
    print("=" * 46)
    print("PZManager 参赛材料 · 一键输出 PDF")
    print("=" * 46)

    edge = find_edge()
    if not edge:
        print("[错误] 未找到 Microsoft Edge，请确认系统已安装 Edge。")
        return 1

    results = []
    for html_name, pdf_name in JOBS:
        print("\n正在输出：%s ..." % pdf_name)
        status, info = print_one(edge, html_name, pdf_name)
        if status == "ok":
            print("  [完成] %s" % info)
        elif status == "busy":
            print("  [注意] 目标 PDF 正被阅读器占用，已另存为：\n         %s" % info)
        elif status == "skip":
            print("  [跳过] %s" % info)
        else:
            print("  [失败] %s" % info)
        results.append((pdf_name, status))

    print("\n说明：00_使用说明.html 打印时会自动隐藏，故不生成 PDF。")
    try:
        os.startfile(OUT_DIR)
        print("已打开输出文件夹：%s" % OUT_DIR)
    except Exception:
        print("输出文件夹：%s" % OUT_DIR)

    failed = [n for n, s in results if s in ("fail",)]
    print("\n全部完成！" if not failed else "\n有 %d 项失败，请查看上方提示。" % len(failed))
    return 0


if __name__ == "__main__":
    if hasattr(sys.stdout, "reconfigure"):
        try:
            sys.stdout.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass
    sys.exit(main())
