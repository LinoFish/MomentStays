#!/usr/bin/env python3
"""Maintainer helper: regenerate po/translations.py for the current msgids.

zh-Hans comes from the macOS app's catalog (apple/macos/packaging/
Workbench.en.json, Chinese source → English) so both apps use the same
wording; strings only the GNOME app has are in MANUAL. zh-Hant keeps the
existing translation, else is converted from zh-Hans with OpenCC (s2twp)
and the product terms used throughout the catalog. The core's message codes
(src/core_messages.rs) take their zh-Hans from core/messages/catalog.json.
Run from linux/ after `python3 po/extract.py`; needs `pip install opencc-python-reimplemented`.
"""
import json, re, sys, pathlib
sys.dont_write_bytecode = True
sys.path.insert(0, "po")
from translations import T
from opencc import OpenCC

MANUAL = {
    "Honor EHDR (experimental) is enabled: will convert losslessly to standard Ultra HDR": "荣耀 EHDR（实验性）已启用：将按双轨道无损转为标准 Ultra HDR",
    "Honor EHDR (experimental) is off: packages Live Photo only and preserves the private EHDR extension": "荣耀 EHDR（实验性）未启用：仅执行实况封装，原样保留私有 EHDR 扩展",
    "Honor private HDR is outside calibrated profiles: preserves the private extension without blocking Live Photo conversion": "荣耀私有 HDR 不在已标定范围内：原样保留私有扩展，仍可转换实况",
    "HDR follows available capabilities. Legacy and experimental private HDR conversion is enabled; unsupported HDR is reported and ignored without blocking other supported actions": "按现有能力处理 HDR。已开启旧版和实验性私有 HDR 转换，不支持的 HDR 会记录并跳过，其他受支持的操作可继续",
    "HDR follows the standard compatibility path. Other legacy and experimental private HDR conversions are off or do not apply to this output": "按标准兼容流程处理 HDR。其他旧版和实验性私有 HDR 转换已关闭或不适用于此输出",
    "Honor EHDR to Ultra HDR (experimental, off by default)": "荣耀 EHDR 转通用 Ultra HDR（实验性，默认关闭）",
    "Independent of Live Photo conversion; converts calibrated static and live Honor EHDR losslessly to standard Ultra HDR. When off, Live Photos are packaged normally with the private extension preserved.": "独立于实况转换开关；开启后将已标定的静态与动态荣耀 EHDR 按双轨道无损转为标准 Ultra HDR，关闭时仅做正常实况封装并原样保留私有扩展。",
    "Covers legacy Apple HDR, experimental OPPO UHDR, and similar paths, independent of the Honor EHDR switch. Unsupported items are listed in preview.": "支持旧版 Apple HDR、实验性 OPPO UHDR 等，与荣耀 EHDR 开关独立。不支持的项目会在预览中列出。",

    "Apple Live Photos → ": "苹果实况 → ",
    "Complete workflow in five steps": "完整操作流程，共五步",
    "Finish the earlier steps to open {step}": "完成前面的步骤后进入{step}",
    "View {step}, keeping the current selection and settings": "查看{step}，保留当前选择和设置",
    "Add folders of photos; subfolders are included.": "添加照片文件夹；包含子文件夹。",
    "If a motion container or HDR resource cannot be fully verified, it is not published or split into a still; see Export Preview for the reason.": "动态容器或 HDR 资源无法完整验证时不发布，也不会拆成静态图；请在导出预览查看原因。",
    "Verify and Reuse keeps complete results that match the current export.": "校验并复用会保留与本次导出一致的完整结果。",
    "Processed {done} / {total}": "已处理 {done} / {total}",
    "Converted {converted} · Unchanged {copied} · Existing {resumed} · Skipped {skipped} · Failed {failed}": "已转换 {converted} · 原样 {copied} · 已有 {resumed} · 跳过 {skipped} · 失败 {failed}",
    "Unchanged export: new {copied} · reused {resumed} · skipped {skipped} · failed {failed}": "原样导出：新增 {copied} · 复用 {resumed} · 跳过 {skipped} · 失败 {failed}",
    "File generation and unchanged exports are recorded separately; the report in the output folder lists every photo.": "文件生成与原样输出分别记录；输出文件夹中的报告列出每张照片。",
    "File generation and unchanged exports are recorded separately. Click a photo for its actual result and reason.": "文件生成与原样输出分别记录；点击照片查看实际结果与原因。",
    "Result": "结果",
    "High-resolution cover selected: candidate {index}": "已选择高清候选封面：第 {index} 个",
    "Show or hide the photo inspector (Ctrl+Alt+P)": "展开或收起照片检查器（Ctrl+Alt+P）",
    "Show or Hide the Photo Inspector": "展开或收起照片检查器",
    "Inspect burst groups: {groups} groups · {frames} frames": "检查连拍组：{groups} 组 · {frames} 帧",
    "Click a photo to inspect it. Use the check mark or Ctrl-click to include it. Filtering and preview do not change the processing scope": "点击照片查看特性与处理计划；用勾选标记或 Ctrl 点击纳入本轮。筛选与预览不改变处理范围",
    "Changing the cover does not affect the motion video. New covers are JPEG and do not preserve the original cover's HDR.": "更换封面不影响动态视频。新封面为 JPEG，不保留原封面的 HDR。",
    "Next Step": "下一步",
    "Workflow": "操作步骤",
    "Static HDR": "静态 HDR",
    "Existing Output": "已有输出时",
    "When a Result Exists": "已有输出时",
    "Save available reports, manifests, and source archives with the media.": "将可用的报告、清单和源文件归档与媒体一同保存。",
    "Local JPEG/HEIC motion photos, supported HDR, and bursts. Ordinary stills can be processed for dates only or exported unchanged in the next step.": "本地 JPEG / HEIC 实况、受支持的 HDR 与连拍；普通静态照片可在下一步仅处理时间或原样导出。",
    "Import complete Apple Live Photos (image and adjacent MOV). Static HDR follows the supported processing path.": "导入完整 Apple 实况照片（图片及同位置 MOV）；静态 HDR 按实际已支持能力处理。",
    "Verified Google Motion Photo JPEG → HONOR only, from local files. HEIC is unsupported.": "仅支持已验证的 Google Motion Photo JPEG → 荣耀；从本地文件导入，不支持 HEIC。",
    "Recognized HONOR Motion Photo JPEG → Google only, from local files. HEIC is unsupported.": "仅支持已识别的荣耀实况 JPEG → Google；从本地文件导入，不支持 HEIC。",
    "Add Source Folder": "添加来源文件夹",
    "Choose an output folder outside the source folders.": "请选择来源文件夹之外的输出文件夹。",
    "Results are in “{folder}”.": "结果已保存到“{folder}”。",
    "Cover {seconds} s": "封面 {seconds} 秒",
    "Choose Output Folder": "选择输出文件夹",
    "Remove Folder": "移除文件夹",
    "Watch for Changes": "监测变化",
    "No Matching Photos": "没有匹配的照片",
    "Try another filter or search.": "请尝试其他筛选或搜索。",
    "OK": "好",
}
TW_TERMS = [("實況", "原況"), ("安卓", "Android"), ("蘋果", "Apple"), ("圖庫", "圖庫")]

# The core's message codes (core/messages/catalog.json): zh-Hans is the exact
# text the core writes, so GNOME shows a core text in zh_CN as the core wrote it.
core = json.load(open("../core/messages/catalog.json", encoding="utf-8"))
CORE = {m["en"]: m["zh"] for m in core["messages"] + core["joins"]}

wb = json.load(open("../apple/macos/packaging/Workbench.en.json", encoding="utf-8"))["strings"]
rev = {}
for zh, en in wb.items():
    rev.setdefault(en, zh)

def from_wb(msgid):
    names = re.findall(r"\{([a-z]+)\}", msgid)
    key = msgid
    for i, n in enumerate(names):
        key = key.replace("{" + n + "}", "{%d}" % i, 1)
    zh = rev.get(key)
    if zh is None:
        return None
    for i, n in enumerate(names):
        zh = zh.replace("{%d}" % i, "{" + n + "}")
    return zh

pot = pathlib.Path("po/momentstays.pot").read_text(encoding="utf-8")
ids = re.findall(r'^msgid "(.*)"$', pot, re.M)[1:]
cc = OpenCC("s2twp")
po = lambda s: s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")  # as in a .po string
out, missing = {}, []
for i in ids:
    plain = json.loads(f'"{i}"')
    zh = CORE.get(plain) or MANUAL.get(plain) or from_wb(plain)
    old = T.get(i)
    if zh is None and old:
        out[i] = old
        continue
    if zh is None:
        missing.append(i)
        continue
    if old and old[0] == po(zh):
        out[i] = old
        continue
    tw = cc.convert(zh)
    for a, b in TW_TERMS:
        tw = tw.replace(a, b)
    out[i] = (po(zh), po(tw))
if missing:
    print("missing:", *missing, sep="\n  ")
    sys.exit(1)
esc = lambda s: s.replace("\\", "\\\\").replace('"', '\\"')
lines = ["# zh-Hans (zh_CN) and zh-Hant (zh_TW) translations, generated into *.po by",
         "# po/update.py. zh-Hans follows the macOS app's wording (see po/gen_translations.py).",
         "T = {"]
for k, (a, b) in out.items():
    lines.append(f'"{esc(k)}":\n ("{esc(a)}", "{esc(b)}"),')
lines.append("}")
pathlib.Path("po/translations.py").write_text("\n".join(lines) + "\n", encoding="utf-8")
print(len(out), "translations")
