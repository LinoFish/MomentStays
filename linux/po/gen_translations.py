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
try:
    from opencc import OpenCC as _OpenCC
except ImportError:
    _OpenCC = None

# Pure-Python Simplified -> Taiwan Traditional fallback when opencc is not
# installed (e.g. default macOS Python during `core/messages/generate.py`).
_TW_PHRASES = [
    ("文件夹", "資料夾"),
    ("文件名", "檔名"),
    ("文件", "檔案"),
    ("相册", "相簿"),
    ("入册", "加入相簿"),
    ("图库", "圖庫"),
    ("视频", "影片"),
    ("支持", "支援"),
    ("默认", "預設"),
    ("信息", "資訊"),
    ("菜单", "選單"),
    ("本地", "本機"),
    ("原片", "原圖"),
    ("兼容", "相容"),
    ("关联", "關聯"),
    ("复用", "重複使用"),
    ("备用", "備用"),
    ("普通", "一般"),
    ("当前", "目前"),
    ("通过", "透過"),
    ("目录", "目錄"),
    ("记录", "記錄"),
    ("报告", "報告"),
    ("验证", "驗證"),
    ("识别", "識別"),
    ("实验", "實驗"),
    ("转换", "轉換"),
    ("导出", "匯出"),
    ("导入", "匯入"),
    ("输出", "輸出"),
    ("选择", "選擇"),
    ("静态", "靜態"),
    ("连拍", "連拍"),
    ("荣耀", "榮耀"),
    ("华为", "華為"),
    ("苹果", "Apple"),
    ("安卓", "Android"),
    ("实况", "原況"),
]
_TW_CHARS = str.maketrans(
    "与为仅从体关册况准别华单只台图处备复夹实对导并库当录态报择无时样检没独确线结统置联荣视认记证识试请资转辅输迁连选闭间际静频验默",
    "與為僅從體關冊況準別華單只臺圖處備複夾實對導並庫當錄態報擇無時樣檢沒獨確線結統置聯榮視認記證識試請資轉輔輸遷連選閉間際靜頻驗默",
)


def _to_tw(zh: str) -> str:
    if _OpenCC is not None:
        tw = _OpenCC("s2twp").convert(zh)
    else:
        tw = zh
        for a, b in _TW_PHRASES:
            tw = tw.replace(a, b)
        tw = tw.translate(_TW_CHARS)
    for a, b in TW_TERMS:
        tw = tw.replace(a, b)
    return tw

MANUAL = {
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
    "Manual": "需人工",
    "Needs Check": "待检查",
    "Independent photos · Originals preserved": "独立照片 · 原件保留",
    "Missing frames allowed · Original indices preserved · Atomic group output": "允许缺帧 · 保留原序号 · 整组原子输出",
    "Sources changed. Scan again before selecting a cover": "来源已变化，请重新扫描后再选择封面",
    "No selectable main-video frames found": "未找到可选的主视频帧",
    "Select Dynamic Cover Manually": "手动选择动态封面",
    "The original cover timestamp could not be determined. Choose a motion marker frame and confirm it; the original camera still remains unchanged.": "无法确定原封面时间。请选择一个动态标记帧并确认；相机原始静态图保持不变。",
    "Previous Frame": "上一帧",
    "Next Frame": "下一帧",
    "Reading main video sample table…": "正在读取主视频样本表…",
    "Sources changed. Close this dialog and scan again": "来源已变化，请关闭此对话框并重新扫描",
    "Frame {frame} · {time} s (true PTS mapping)": "第 {frame} 帧 · {time} s（真实 PTS 映射）",
    "{kind} {seconds} s": "{kind} {seconds} s",
    "Source trailer: {raw}": "来源尾块：{raw}",
    "Source hints could not be placed; step through frames manually.": "无法定位来源提示位置，请手动逐帧选择。",
    "Some source hints could not be placed in the visible sample range.": "部分来源提示未能落在可见样本范围内。",
    "Live": "实况",
    "Experimental EHDR": "实验性 EHDR",
    "JPEG Only": "仅 JPEG",
    "Originals stay read-only; keep backups. Only the verified routes below are supported. Actual scope depends on inspection preview, and experimental HDR is off by default.": "原文件保持只读，请保留备份。仅支持下方已验证路线；实际范围以检查预览为准，实验性 HDR 默认关闭。",
    "Common Directions": "常用方向",
    "Verified primary migration routes": "已验证的主要迁移路线",
    "An experimental direction is currently selected. Continue on the right, or click a card above to switch.": "当前选择了实验性方向。可在右侧继续操作，或点击上方卡片切换。",
    "Apple Live Photos · Static HDR · Bursts unsupported": "Apple 实况 · 静态 HDR · 不支持连拍",
    "Targeted JPEG route only": "仅限特定 JPEG 路线",
    "Add Folder…": "添加文件夹…",
    "Add Photo Files…": "添加照片文件…",
    "Add files or folders, or drop them into the photo area on the left.": "添加文件或文件夹，或拖放到左侧照片区域。",
    "Remove Source": "移除来源",
    "Honor EHDR to Ultra HDR (experimental, off by default)": "荣耀 EHDR 转 Ultra HDR（实验性，默认关闭）",
    "Independent of Live Photo conversion; converts calibrated static and live Honor EHDR losslessly to standard Ultra HDR. When off, Live Photos are packaged normally with the private extension preserved.": "独立于实况转换；将已标定的静态和实况荣耀 EHDR 无损转为标准 Ultra HDR。关闭时，实况照片正常封装并保留私有扩展。",
    "Covers legacy Apple HDR, experimental OPPO UHDR, and similar paths, independent of the Honor EHDR switch. Unsupported items are listed in preview.": "涵盖旧版 Apple HDR、实验性 OPPO UHDR 等路径，独立于荣耀 EHDR 开关。不支持的项目会在预览中列出。",
    "Click a frame to inspect the burst member": "点击帧以检查连拍成员",
    "Return to Choose Features to Confirm Cover": "返回“选择功能”确认封面",
    "Show Output File": "显示输出文件",
    "Show Unchanged Output": "显示原样输出",
    "Legacy Huawei original cover position is undetermined. Choose a main video frame; the camera's original still is kept unchanged.": "旧式华为原封面位置未确定。请选择主视频帧；相机原始静态图保持不变。",
    "Confirmed frame {frame} · Choose Again…": "已确认第 {frame} 帧 · 重新选择…",
    "Choose Main Video Frame…": "选择主视频帧…",
    "The original cover timestamp is undetermined. Choose an available high-resolution cover or confirm using the video midpoint.": "原封面时间未确定。请选择可用的高清封面，或确认使用视频中点。",
    "Confirm Using Video Midpoint (Keep Original Still)": "确认使用视频中点（保留原静态图）",
    "Manual policy: using video midpoint while keeping the original still; original cover timestamp remains undetermined.": "人工策略：使用视频中点并保留原静态图；原封面时间仍未确定。",
    "No previewable video track": "没有可预览的视频轨",
    "Could not determine preview frame duration": "无法确定预览帧时长",
    "Invalid video duration; preview unavailable": "视频时长无效，预览不可用",
    "Original motion photo timeline": "原动态照片时间轴",
    "Cover position unavailable": "封面位置不可用",
    "Move pointer to preview; amber bar marks the cover": "移动指针即可预览；琥珀色竖线为封面位置",
    "Original": "原图",
    "HD {index}": "高清 {index}",
    "Import Photo Files": "导入照片文件",
    "Processed locally; originals stay read-only": "本地处理，原件保持只读",
    "Import Photos to Process": "导入待处理照片",
    "Photos will appear here as they are scanned": "扫描后照片将显示在这里",
    "Choose High-Resolution Cover…": "选择高清封面…",
    "Preview and Plan": "预览与计划",
    "Show Original File": "显示原文件",
    "Copied to clipboard": "已复制到剪贴板",
    "Partly executable; expand to inspect": "部分可执行，展开查看",
    "Mixed results; expand to inspect": "结果混合，展开查看",
    "{count} photos · Preview for members": "{count} 张 · 展开查看成员",
    "Select a file to see the full reason and output location": "选择文件查看完整原因与输出位置",
    "Show Result": "显示结果",
    "Show JSON Report": "显示 JSON 报告",
    "Photos and Live Photo Videos": "照片与实况视频",
    "All Files": "所有文件",
    "Add Photo Files": "添加照片文件",
    "These files cannot be opened as local paths.": "这些文件无法作为本地路径打开。",
    "Items inside the added folder were merged into it.": "已添加文件夹内的项目已自动合并。",
    "Stopping task before closing…": "正在停止任务后关闭…",
    "Select Shown Photos": "全选当前显示",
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
po = lambda s: s.replace("\\", "\\\\").replace('"', '\\"').replace("\n", "\\n")  # as in a .po string
out, missing = {}, []
for i in ids:
    plain = (
        i.replace("\\\\", "\x00")
        .replace('\\"', '"')
        .replace("\\n", "\n")
        .replace("\\t", "\t")
        .replace("\x00", "\\")
    )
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
    tw = _to_tw(zh)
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
