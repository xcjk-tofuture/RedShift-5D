"""
VERA20K 3D Muzzle & First-Person Camera Calibration Server.

Zero third-party web dependencies (Python stdlib http.server + numpy).
Serves an interactive WebGL2 studio on http://127.0.0.1:8765 and saves
calibrations directly to F:/Vera20k3DAssets/assets_3d/unit_3d_calibration.json
which the game hot-reloads within ~1 second.
"""

from __future__ import annotations

import argparse
import base64
import json
import math
import pathlib
import shutil
import struct
import subprocess
import threading
import urllib.parse
import webbrowser
from http import HTTPStatus
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Any

import numpy as np

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
_FALLBACK_ROOT = pathlib.Path(r"F:\vera20k")
ASSETS_3D_DIR = pathlib.Path(r"F:\Vera20k3DAssets\assets_3d")
MANIFEST_PATH = ASSETS_3D_DIR / "INFANTRY_POSES" / "manifest.txt"
CALIBRATION_PATH = ASSETS_3D_DIR / "unit_3d_calibration.json"
INI_DIR = (REPO_ROOT / "ini") if (REPO_ROOT / "ini" / "rulesmd.ini").is_file() else (_FALLBACK_ROOT / "ini")
ASSET_EXE = (
    (REPO_ROOT / "target" / "fast" / "asset.exe")
    if (REPO_ROOT / "target" / "fast" / "asset.exe").is_file()
    else (_FALLBACK_ROOT / "target" / "fast" / "asset.exe")
)
TOOL_DIR = pathlib.Path(__file__).resolve().parent
CACHE_DIR = TOOL_DIR / ".vxl_cache"

VXL_TO_WORLD_SCALE = 1.0 / (30.0 * math.sqrt(2.0))
LEPTON_TO_VXL_XY = (1.0 / 256.0) / VXL_TO_WORLD_SCALE  # ~0.16572815
LEPTON_TO_VXL_Z = (0.4082483 / 104.0) / VXL_TO_WORLD_SCALE  # ~0.166530
ELEVATION_TO_WORLD = 0.4082483

# House remap RGB [0..255] matching common RA2/YR factions for visual preview
HOUSE_COLORS: dict[str, tuple[int, int, int]] = {
    "AlliedBlue": (56, 136, 255),
    "SovietRed": (240, 44, 44),
    "YuriPurple": (184, 68, 240),
    "Gold": (245, 200, 45),
    "Green": (52, 205, 86),
    "Teal": (45, 210, 215),
    "Orange": (248, 136, 36),
    "Pink": (245, 118, 205),
}

_ASSET_EXTRACT_LOCK = threading.Lock()
_PALETTE_CACHE: np.ndarray | None = None
_INI_CACHE: tuple[dict[str, dict[str, str]], dict[str, dict[str, str]]] | None = None
_CATALOG_CACHE: list[dict[str, Any]] | None = None

# Canonical unit aliases: calibrating the primary key automatically applies to its model-sharing clones
UNIT_ALIASES: dict[str, list[str]] = {
    "GHOST": ["SEAL"],
    "ADOG": ["YADOG"],
    "DOG": ["YDOG"],
    "HTNK": ["XCOMET", "UTNK"],
    "MAYAN": ["CAMEX01"],
}

# Excluded non-combat, duplicate-alias, cut beta, or unused placeholder entries
EXCLUDED_UNITS: set[str] = {
    # Unarmed / non-combat / unused infantry
    "ENGINEER", "SENGINEER", "YENGINEER", "SPY", "RA3_RIROCKET",
    # Model-sharing aliases (covered by UNIT_ALIASES)
    "SEAL", "YADOG", "YDOG", "XCOMET", "UTNK", "CAMEX01",
    # Cut beta / unarmed trucks
    "TRUCKA", "TRUCKB",
}

CATEGORY_ZH: dict[str, str] = {
    "infantry": "步兵",
    "vehicle": "载具",
    "aircraft": "空军",
    "building": "防御建筑",
}

# Authentic Red Alert 2: Yuri's Revenge Simplified Chinese unit names
ZH_NAMES: dict[str, str] = {
    # Infantry
    "E1": "美国大兵",
    "E1_DEPLOYED": "美国大兵（部署）",
    "GGI": "重装大兵",
    "GGI_DEPLOYED": "重装大兵（部署）",
    "JUMPJET": "火箭飞行兵",
    "SNIPE": "狙击手",
    "CLEG": "超时空军团兵",
    "GHOST": "海豹部队",
    "TANY": "谭雅",
    "CCOMAND": "超时空突击队",
    "ADOG": "盟军军犬",
    "E2": "动员兵",
    "FLAKT": "防空步兵",
    "SHK": "磁暴步兵",
    "IVAN": "疯狂伊文",
    "CIVAN": "超时空伊文",
    "DESO": "辐射工兵",
    "TERROR": "恐怖分子",
    "BORIS": "鲍里斯",
    "DOG": "苏联军犬",
    "INIT": "尤里新兵",
    "BRUTE": "狂兽人",
    "VIRUS": "病毒狙击手",
    "PTROOP": "心灵部队士兵",
    "YURI": "尤里复制人",
    "YURIPR": "尤里X",
    "CIVA": "德州平民 A", "CIVB": "德州平民 B", "CIVC": "德州平民 C",
    "PENTGEN": "五角大楼将军",
    # Vehicles & Naval
    "MTNK": "灰熊坦克",
    "FV": "多功能步兵车",
    "MGTK": "幻影坦克",
    "SREF": "光棱坦克",
    "TNKD": "坦克杀手",
    "ROBO": "遥控坦克",
    "BFRT": "战斗要塞",
    "CMIN": "超时空采矿车",
    "DEST": "驱逐舰",
    "AEGIS": "神盾巡洋舰",
    "CARRIER": "航空母舰",
    "DLPH": "海豚",
    "CDEST": "海岸巡逻艇",
    "HTNK": "犀牛坦克",
    "APOC": "天启坦克",
    "HTK": "防空履带车",
    "DRON": "恐怖机器人",
    "TTNK": "磁能坦克",
    "V3": "V3火箭发射车",
    "DTRUCK": "自爆卡车",
    "HARV": "武装采矿车",
    "ZEP": "基洛夫空艇",
    "SCHP": "武装直升机（飞行）",
    "SCHD": "武装直升机（部署）",
    "SHAD": "夜鹰直升机",
    "SUB": "台风攻击潜艇",
    "HYD": "海蝎",
    "DRED": "无畏级战舰",
    "VLAD": "维拉迪摩指挥舰",
    "SQD": "巨型乌贼",
    "LTNK": "狂风坦克",
    "YTNK": "盖特坦克",
    "TELE": "磁电坦克",
    "CAOS": "神经突击车",
    "MIND": "精神控制车",
    "SMIN": "奴隶矿车",
    "DISK": "镭射幽浮",
    "BSUB": "雷鸣攻击潜艇",
    # Aircraft
    "ORCA": "入侵者战机",
    "BEAG": "黑鹰战机",
    "HORNET": "大黄蜂战机",
    "ASW": "鱼鹰反潜机",
    "BPLN": "米格战机",
    "PDPLANE": "伞兵运输机",
    "SPYP": "侦察机",
    # Defense Buildings
    "GAPILL": "机枪碉堡",
    "NASAM": "爱国者飞弹",
    "ATESLA": "光棱塔",
    "GTGCAN": "巨炮",
    "NALASR": "哨戒炮",
    "NAFLAK": "防空炮",
    "TESLA": "磁暴线圈",
    "YAGGUN": "盖特机炮",
    "YAPSYT": "心灵控制塔",
    "YAREFN": "奴隶矿场（部署）",
    "CAOUTP": "科技前哨站",
    "CAPARS01": "埃菲尔铁塔（磁暴）",
    "MAYAN": "玛雅金字塔（光棱）",
    "CAEAST01": "复活节岛石像（光棱）",
}


def _valid_weapon(w: str | None) -> str:
    if not w:
        return ""
    s = w.strip()
    return "" if s.lower() == "none" else s


def _zh_name_for(uid: str, fallback_en: str) -> str:
    return ZH_NAMES.get(uid, fallback_en or uid)


def load_ra2_ini(path: pathlib.Path) -> dict[str, dict[str, str]]:
    sections: dict[str, dict[str, str]] = {}
    cur: str | None = None
    for raw in path.read_text(encoding="latin-1", errors="ignore").splitlines():
        line = raw.split(";", 1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            cur = line[1:-1].strip().upper()
            sections.setdefault(cur, {})
        elif "=" in line and cur is not None:
            k, v = line.split("=", 1)
            sections[cur][k.strip().upper()] = v.strip()
    return sections


def get_inis() -> tuple[dict[str, dict[str, str]], dict[str, dict[str, str]]]:
    global _INI_CACHE
    if _INI_CACHE is None:
        rules = load_ra2_ini(INI_DIR / "rulesmd.ini")
        art = load_ra2_ini(INI_DIR / "artmd.ini")
        _INI_CACHE = (rules, art)
    return _INI_CACHE


def parse_flh(val: str | None) -> list[float] | None:
    if not val:
        return None
    parts = [p.strip() for p in val.split(",")]
    if len(parts) < 3:
        return None
    try:
        f, l, h = float(parts[0]), float(parts[1]), float(parts[2])
        # RA2 FLH: (+F forward, +L right or lateral, +H up). VXL: (+X fwd, +Y left, +Z up)
        return [
            round(f * LEPTON_TO_VXL_XY, 3),
            round(-l * LEPTON_TO_VXL_XY, 3),
            round(h * LEPTON_TO_VXL_Z, 3),
        ]
    except ValueError:
        return None


def get_base_palette() -> np.ndarray:
    global _PALETTE_CACHE
    if _PALETTE_CACHE is None:
        for cand in [ASSETS_3D_DIR / "SNIPE.vxl", ASSETS_3D_DIR / "E1.vxl"]:
            if cand.is_file():
                b = cand.read_bytes()
                _PALETTE_CACHE = np.frombuffer(b[33 : 33 + 768], dtype=np.uint8).reshape(256, 3).copy()
                break
        if _PALETTE_CACHE is None:
            _PALETTE_CACHE = np.full((256, 3), 32, dtype=np.uint8)
    return _PALETTE_CACHE


def palette_for_house(vxl_pal_vga: np.ndarray, house_name: str) -> np.ndarray:
    rgb = np.clip(vxl_pal_vga.astype(np.float32) * (255.0 / 63.0), 0.0, 255.0)
    base = np.array(HOUSE_COLORS.get(house_name, HOUSE_COLORS["AlliedBlue"]), dtype=np.float32)
    for i in range(16, 32):
        # Match engine house color ramp brightness curve (16 = brightest, 31 = darkest)
        t = max(0.10, 1.0 - (i - 16) / 15.5)
        rgb[i] = np.clip(base * (0.25 + 0.85 * t), 0.0, 255.0)
    return rgb.astype(np.uint8)


def extract_retail_asset(filename: str) -> pathlib.Path | None:
    CACHE_DIR.mkdir(parents=True, exist_ok=True)
    extracted = CACHE_DIR / "extract" / filename
    if extracted.is_file():
        return extracted
    neg_marker = CACHE_DIR / f".missing_{filename.lower()}"
    if neg_marker.is_file():
        return None
    if not ASSET_EXE.is_file():
        return None
    with _ASSET_EXTRACT_LOCK:
        if extracted.is_file():
            return extracted
        if neg_marker.is_file():
            return None
        try:
            proc = subprocess.run(
                [str(ASSET_EXE), "extract", filename, "--out", str(CACHE_DIR)],
                cwd=str(REPO_ROOT),
                capture_output=True,
                text=True, encoding="utf-8", errors="replace",
                timeout=15,
            )
            if proc.returncode == 0 and extracted.is_file():
                return extracted
        except Exception:
            pass
        neg_marker.write_text("missing", encoding="utf-8")
        return None


def resolve_vxl_hva_pair(stem: str, allow_retail: bool = True) -> tuple[pathlib.Path, pathlib.Path | None] | None:
    upper = stem.upper()
    custom_vxl = ASSETS_3D_DIR / f"{upper}.vxl"
    if custom_vxl.is_file():
        custom_hva = ASSETS_3D_DIR / f"{upper}.hva"
        return custom_vxl, custom_hva if custom_hva.is_file() else None
    if not allow_retail:
        return None
    low = stem.lower()
    rv = extract_retail_asset(f"{low}.vxl")
    if rv is None:
        return None
    rh = extract_retail_asset(f"{low}.hva")
    return rv, rh


def parse_hva(hva_path: pathlib.Path | None) -> tuple[int, int, list[list[float]]]:
    if hva_path is None or not hva_path.is_file():
        return 0, 0, []
    raw = hva_path.read_bytes()
    if len(raw) < 24:
        return 0, 0, []
    frame_count, limb_count = struct.unpack_from("<II", raw, 16)
    pos = 24 + limb_count * 16
    mats: list[list[float]] = []
    total = frame_count * limb_count
    for _ in range(total):
        if pos + 48 > len(raw):
            break
        mats.append(list(struct.unpack_from("<12f", raw, pos)))
        pos += 48
    return frame_count, limb_count, mats


def hva_to_mat4(raw12: list[float], scale: float) -> np.ndarray:
    m = np.eye(4, dtype=np.float32)
    m[0, 0], m[0, 1], m[0, 2], m[0, 3] = raw12[0], raw12[1], raw12[2], raw12[3] * scale
    m[1, 0], m[1, 1], m[1, 2], m[1, 3] = raw12[4], raw12[5], raw12[6], raw12[7] * scale
    m[2, 0], m[2, 1], m[2, 2], m[2, 3] = raw12[8], raw12[9], raw12[10], raw12[11] * scale
    return m


def decode_vxl_and_mesh(
    vxl_path: pathlib.Path,
    hva_path: pathlib.Path | None,
    house_name: str,
    frame_idx: int = 0,
    special_custom_unit: str | None = None,
) -> dict[str, Any]:
    raw = vxl_path.read_bytes()
    if len(raw) < 802 + 28 or not raw.startswith(b"Voxel Animation"):
        raise ValueError(f"Invalid VXL: {vxl_path}")
    n_limbs = struct.unpack_from("<I", raw, 20)[0]
    body_size = struct.unpack_from("<I", raw, 28)[0]
    vxl_pal_vga = np.frombuffer(raw[33 : 33 + 768], dtype=np.uint8).reshape(256, 3)
    pal_rgb = palette_for_house(vxl_pal_vga, house_name)

    hva_frames, hva_limbs, hva_mats = parse_hva(hva_path)
    body_base = 802 + n_limbs * 28
    tail_base = body_base + body_size

    limb_names: list[str] = []
    for i in range(n_limbs):
        nm = raw[802 + i * 28 : 802 + i * 28 + 16].split(b"\x00", 1)[0].decode("ascii", "ignore")
        limb_names.append(nm)

    root_scale = 1.0
    limb_meshes: list[dict[str, Any]] = []

    all_pos: list[np.ndarray] = []
    all_norm: list[np.ndarray] = []
    all_col: list[np.ndarray] = []
    bmin_all = np.array([1e9, 1e9, 1e9], dtype=np.float32)
    bmax_all = np.array([-1e9, -1e9, -1e9], dtype=np.float32)

    # Separate turret limb for NAFLAK/GTGCAN custom split-limb buildings so calibrator can rotate turret preview
    split_turret_pos: list[np.ndarray] = []
    split_turret_norm: list[np.ndarray] = []
    split_turret_col: list[np.ndarray] = []
    turret_bmin = np.array([1e9, 1e9, 1e9], dtype=np.float32)
    turret_bmax = np.array([-1e9, -1e9, -1e9], dtype=np.float32)

    for li in range(n_limbs):
        t = tail_base + li * 92
        if t + 92 > len(raw):
            break
        span_s, span_e, span_d, lscale = struct.unpack_from("<3If", raw, t)
        if li == 0:
            root_scale = lscale if lscale > 0 else 1.0
        raw12 = list(struct.unpack_from("<12f", raw, t + 16))
        bounds = struct.unpack_from("<6f", raw, t + 64)
        sx, sy, sz, _norm_mode = struct.unpack_from("<4B", raw, t + 88)
        if sx == 0 or sy == 0 or sz == 0:
            continue

        grid = np.zeros((sx, sy, sz), dtype=np.uint8)
        for oy in range(sy):
            for ox in range(sx):
                ci = oy * sx + ox
                s = struct.unpack_from("<i", raw, body_base + span_s + ci * 4)[0]
                e = struct.unpack_from("<i", raw, body_base + span_e + ci * 4)[0]
                if s < 0 or e < 0:
                    continue
                pos = body_base + span_d + s
                end_pos = body_base + span_d + e + 1
                z = 0
                while pos < end_pos and z < sz:
                    skip = raw[pos]
                    pos += 1
                    z += skip
                    if pos >= end_pos:
                        break
                    cnt = raw[pos]
                    pos += 1
                    for _ in range(cnt):
                        c = raw[pos]
                        pos += 2
                        if 0 <= z < sz:
                            grid[ox, oy, z] = c
                        z += 1
                    pos += 1

        occ = grid > 0
        if not np.any(occ):
            continue

        # Vectorized exposed 6-face extraction
        step_x = (bounds[3] - bounds[0]) / float(sx)
        step_y = (bounds[4] - bounds[1]) / float(sy)
        step_z = (bounds[5] - bounds[2]) / float(sz)

        # Match world_3d.rs:1234-1244 local transform
        if hva_frames > 0 and li < hva_limbs:
            fr = frame_idx % hva_frames
            idx = fr * hva_limbs + li
            bone = hva_to_mat4(hva_mats[idx], root_scale) if idx < len(hva_mats) else hva_to_mat4(raw12, lscale)
        else:
            bone = hva_to_mat4(raw12, lscale)

        sec_tr = np.eye(4, dtype=np.float32)
        sec_tr[0, 3], sec_tr[1, 3], sec_tr[2, 3] = bounds[0], bounds[1], bounds[2]
        local_xf = bone @ sec_tr

        # Match view_3d.rs:2053-2068 custom turret resting alignments
        is_special_turret = False
        if special_custom_unit == "NAFLAK" and li == 1:
            is_special_turret = True
            ang = math.radians(-62.8)
            rz = np.eye(4, dtype=np.float32)
            rz[0, 0], rz[0, 1] = math.cos(ang), -math.sin(ang)
            rz[1, 0], rz[1, 1] = math.sin(ang), math.cos(ang)
            local_xf = rz @ local_xf
        elif special_custom_unit == "GTGCAN" and li == 1:
            is_special_turret = True
            px, py = -5.5, -5.2
            t_in = np.eye(4, dtype=np.float32); t_in[0, 3], t_in[1, 3] = -px, -py
            t_out = np.eye(4, dtype=np.float32); t_out[0, 3], t_out[1, 3] = px, py
            ang = -math.pi * 0.25
            rz = np.eye(4, dtype=np.float32)
            rz[0, 0], rz[0, 1] = math.cos(ang), -math.sin(ang)
            rz[1, 0], rz[1, 1] = math.sin(ang), math.cos(ang)
            local_xf = (t_out @ rz @ t_in) @ local_xf

        scale_diag = np.eye(4, dtype=np.float32)
        scale_diag[0, 0], scale_diag[1, 1], scale_diag[2, 2] = step_x, step_y, step_z
        mat_vox_to_part = local_xf @ scale_diag
        rot3 = local_xf[:3, :3]

        # Face definitions: (axis, sign, normal_vec, 4 quad corners in unit voxel cube)
        face_defs = [
            (0, +1, (1.0, 0.0, 0.0), ((1, 0, 0), (1, 1, 0), (1, 1, 1), (1, 0, 1))),
            (0, -1, (-1.0, 0.0, 0.0), ((0, 0, 0), (0, 0, 1), (0, 1, 1), (0, 1, 0))),
            (1, +1, (0.0, 1.0, 0.0), ((0, 1, 0), (0, 1, 1), (1, 1, 1), (1, 1, 0))),
            (1, -1, (0.0, -1.0, 0.0), ((0, 0, 0), (1, 0, 0), (1, 0, 1), (0, 0, 1))),
            (2, +1, (0.0, 0.0, 1.0), ((0, 0, 1), (1, 0, 1), (1, 1, 1), (0, 1, 1))),
            (2, -1, (0.0, 0.0, -1.0), ((0, 0, 0), (0, 1, 0), (1, 1, 0), (1, 0, 0))),
        ]

        part_pos_list: list[np.ndarray] = []
        part_norm_list: list[np.ndarray] = []
        part_col_list: list[np.ndarray] = []

        for axis, sgn, nvec, corners in face_defs:
            nbr = np.zeros_like(occ)
            if axis == 0 and sgn == +1:
                nbr[:-1, :, :] = occ[1:, :, :]
            elif axis == 0 and sgn == -1:
                nbr[1:, :, :] = occ[:-1, :, :]
            elif axis == 1 and sgn == +1:
                nbr[:, :-1, :] = occ[:, 1:, :]
            elif axis == 1 and sgn == -1:
                nbr[:, 1:, :] = occ[:, :-1, :]
            elif axis == 2 and sgn == +1:
                nbr[:, :, :-1] = occ[:, :, 1:]
            else:
                nbr[:, :, 1:] = occ[:, :, :-1]

            fmask = occ & (~nbr)
            ox, oy, oz = fmask.nonzero()
            if len(ox) == 0:
                continue
            cols = pal_rgb[grid[ox, oy, oz]]  # (F, 3)

            # 6 vertices (2 triangles) per exposed face
            c6 = [corners[0], corners[1], corners[2], corners[0], corners[2], corners[3]]
            verts_vox = np.empty((len(ox), 6, 3), dtype=np.float32)
            base_pts = np.stack([ox, oy, oz], axis=1).astype(np.float32)
            for vi, (cx, cy, cz) in enumerate(c6):
                verts_vox[:, vi, 0] = base_pts[:, 0] + cx
                verts_vox[:, vi, 1] = base_pts[:, 1] + cy
                verts_vox[:, vi, 2] = base_pts[:, 2] + cz

            flat = verts_vox.reshape(-1, 3)
            pos_world_part = (flat @ mat_vox_to_part[:3, :3].T) + mat_vox_to_part[:3, 3]
            nw = np.array(nvec, dtype=np.float32) @ rot3.T
            nlen = float(np.linalg.norm(nw))
            if nlen > 1e-6:
                nw /= nlen
            norms = np.broadcast_to(nw, pos_world_part.shape).copy()
            cols6 = np.repeat(cols, 6, axis=0)

            part_pos_list.append(pos_world_part)
            part_norm_list.append(norms)
            part_col_list.append(cols6)

        if not part_pos_list:
            continue

        lp = np.concatenate(part_pos_list, axis=0)
        ln = np.concatenate(part_norm_list, axis=0)
        lc = np.concatenate(part_col_list, axis=0)

        if is_special_turret:
            split_turret_pos.append(lp)
            split_turret_norm.append(ln)
            split_turret_col.append(lc)
            turret_bmin = np.minimum(turret_bmin, lp.min(axis=0))
            turret_bmax = np.maximum(turret_bmax, lp.max(axis=0))
        else:
            all_pos.append(lp)
            all_norm.append(ln)
            all_col.append(lc)
            bmin_all = np.minimum(bmin_all, lp.min(axis=0))
            bmax_all = np.maximum(bmax_all, lp.max(axis=0))

    def pack_part(pos_list: list[np.ndarray], norm_list: list[np.ndarray], col_list: list[np.ndarray], b0: np.ndarray, b1: np.ndarray) -> dict[str, Any] | None:
        if not pos_list:
            return None
        p = np.ascontiguousarray(np.concatenate(pos_list, axis=0), dtype=np.float32)
        n = np.ascontiguousarray(np.concatenate(norm_list, axis=0), dtype=np.float32)
        c = np.ascontiguousarray(np.concatenate(col_list, axis=0), dtype=np.uint8)
        return {
            "vertex_count": int(p.shape[0]),
            "bounds": [float(b0[0]), float(b0[1]), float(b0[2]), float(b1[0]), float(b1[1]), float(b1[2])],
            "positions_b64": base64.b64encode(p.tobytes()).decode("ascii"),
            "normals_b64": base64.b64encode(n.tobytes()).decode("ascii"),
            "colors_b64": base64.b64encode(c.tobytes()).decode("ascii"),
            "_pos_np": p,
        }

    main_part = pack_part(all_pos, all_norm, all_col, bmin_all, bmax_all)
    split_part = pack_part(split_turret_pos, split_turret_norm, split_turret_col, turret_bmin, turret_bmax)
    return {"main": main_part, "split_turret": split_part}


def estimate_muzzle_from_vertices(pos_np: np.ndarray, is_infantry: bool = False) -> list[float]:
    if pos_np is None or len(pos_np) == 0:
        return [8.0, 0.0, 12.0]
    bmin = pos_np.min(axis=0)
    bmax = pos_np.max(axis=0)
    h = max(1.0, float(bmax[2] - bmin[2]))
    z_lo = float(bmin[2] + (0.38 if is_infantry else 0.25) * h)
    z_hi = float(bmin[2] + (0.88 if is_infantry else 0.96) * h)
    band = pos_np[(pos_np[:, 2] >= z_lo) & (pos_np[:, 2] <= z_hi)]
    if len(band) == 0:
        band = pos_np
    max_x = float(band[:, 0].max())
    tip_pts = band[band[:, 0] >= max_x - 0.8]
    if len(tip_pts) == 0:
        return [round(max_x, 2), float(round((bmin[1] + bmax[1]) * 0.5, 2)), round((z_lo + z_hi) * 0.5, 2)]
    return [
        round(max_x + 0.15, 2),
        round(float(np.median(tip_pts[:, 1])), 2),
        round(float(np.median(tip_pts[:, 2])), 2),
    ]


def parse_manifest_infantry() -> dict[str, dict[str, tuple[int, str]]]:
    units: dict[str, dict[str, tuple[int, str]]] = {}
    if not MANIFEST_PATH.is_file():
        return units
    for line in MANIFEST_PATH.read_text(encoding="utf-8", errors="ignore").splitlines():
        parts = [p.strip() for p in line.split("|")]
        if len(parts) != 4:
            continue
        u, st, cnt_s, pref = parts
        try:
            cnt = int(cnt_s)
        except ValueError:
            continue
        if cnt <= 0:
            continue
        units.setdefault(u.upper(), {})[st.upper()] = (cnt, pref)
    return units


def build_unit_catalog() -> list[dict[str, Any]]:
    global _CATALOG_CACHE
    if _CATALOG_CACHE is not None:
        return _CATALOG_CACHE

    rules, art = get_inis()
    manifest_inf = parse_manifest_infantry()
    catalog: list[dict[str, Any]] = []
    seen: set[str] = set()

    # 1. Infantry units with ACTION pose + deployed E1/GGI
    for uid, poses in sorted(manifest_inf.items()):
        if uid in EXCLUDED_UNITS or "ACTION" not in poses:
            continue
        r = rules.get(uid, {})
        pri = _valid_weapon(r.get("PRIMARY"))
        sec = _valid_weapon(r.get("SECONDARY"))
        img = r.get("IMAGE", uid).upper()
        a = art.get(uid) or art.get(img) or {}
        pose_map = {k: v[0] for k, v in poses.items() if k in ("ACTION", "FIREPRONE", "DEPLOYEDFIRE", "SECONDARYFIRE", "SECONDARYPRONE", "WETATTACK", "FIREFLY", "IDLE", "MOVE", "PRONE", "CHEER", "DEPLOY", "DEATH")}
        seen.add(uid)
        en_name = r.get("NAME", uid)
        catalog.append({
            "id": uid,
            "aliases": UNIT_ALIASES.get(uid, []),
            "category": "infantry",
            "category_zh": CATEGORY_ZH["infantry"],
            "name_zh": _zh_name_for(uid, en_name),
            "label": en_name,
            "weapon": pri or sec,
            "image": img,
            "has_turret": False,
            "turret_offset_vxl": 0.0,
            "flh": parse_flh(a.get("PRIMARYFIREFLH")),
            "flh2": parse_flh(a.get("SECONDARYFIREFLH")),
            "poses": pose_map,
            "source": "INFANTRY_POSES",
        })

    for dep_id, base_id in [("E1_DEPLOYED", "E1"), ("GGI_DEPLOYED", "GGI")]:
        if (ASSETS_3D_DIR / f"{dep_id}.vxl").is_file():
            r = rules.get(base_id, {})
            a = art.get(base_id, {})
            seen.add(dep_id)
            catalog.append({
                "id": dep_id,
                "aliases": [],
                "category": "infantry",
                "category_zh": CATEGORY_ZH["infantry"],
                "name_zh": _zh_name_for(dep_id, f"{base_id} Deployed"),
                "label": f"{base_id} Deployed",
                "weapon": _valid_weapon(r.get("SECONDARY")) or _valid_weapon(r.get("PRIMARY")),
                "image": dep_id,
                "has_turret": False,
                "turret_offset_vxl": 0.0,
                "flh": parse_flh(a.get("SECONDARYFIREFLH") or a.get("PRIMARYFIREFLH")),
                "flh2": None,
                "poses": {"STATIC": 1},
                "source": "assets_3d",
            })

    # 2. Armed Vehicles & Aircraft from rulesmd.ini
    seen_images: set[tuple[str, str]] = set()
    for list_sec, cat_name in [("VEHICLETYPES", "vehicle"), ("AIRCRAFTTYPES", "aircraft")]:
        for _, raw_id in rules.get(list_sec, {}).items():
            uid = raw_id.strip().upper()
            if not uid or uid in seen or uid in EXCLUDED_UNITS:
                continue
            r = rules.get(uid, {})
            primary = _valid_weapon(r.get("PRIMARY")) or _valid_weapon(r.get("WEAPON1"))
            secondary = _valid_weapon(r.get("SECONDARY")) or _valid_weapon(r.get("WEAPON2"))
            if not primary and not secondary:
                continue
            img = r.get("IMAGE", uid).upper()
            if (cat_name, img) in seen_images:
                continue
            a = art.get(img) or art.get(uid) or {}
            # Check custom 3D or Voxel=yes retail model
            is_voxel = a.get("VOXEL", "").lower() in ("yes", "true", "1")
            has_custom = (ASSETS_3D_DIR / f"{uid}.vxl").is_file() or (ASSETS_3D_DIR / f"{img}.vxl").is_file()
            if not is_voxel and not has_custom:
                continue
            has_turret = r.get("TURRET", "").lower() in ("yes", "true", "1")
            toff = 0.0
            try:
                toff = float(a.get("TURRETOFFSET", "0")) * LEPTON_TO_VXL_XY
            except ValueError:
                pass
            seen.add(uid)
            seen_images.add((cat_name, img))
            en_name = r.get("NAME", uid)
            catalog.append({
                "id": uid,
                "aliases": UNIT_ALIASES.get(uid, []),
                "category": cat_name,
                "category_zh": CATEGORY_ZH[cat_name],
                "name_zh": _zh_name_for(uid, en_name),
                "label": en_name,
                "weapon": primary or secondary,
                "image": img,
                "has_turret": has_turret,
                "turret_offset_vxl": round(toff, 4),
                "flh": parse_flh(a.get("PRIMARYFIREFLH") or a.get("WEAPON1FLH")),
                "flh2": parse_flh(a.get("SECONDARYFIREFLH") or a.get("WEAPON2FLH")),
                "poses": {"STATIC": 1},
                "source": "assets_3d" if has_custom else "retail_vxl",
            })

            # IFV passenger roles share a hull but select four separate VXL turrets.
            if uid == "FV":
                hull = catalog[-1]
                for index, title, weapon_slot in (
                    (1, "步兵炮塔", 3), (2, "维修炮塔", 2), (3, "特殊炮塔", 7)
                ):
                    variant = f"FV_TUR{index}"
                    seen.add(variant)
                    catalog.append({
                        **hull, "id": variant, "aliases": [], "turret_index": index,
                        "name_zh": f"多功能步兵车 · {title}",
                        "label": f"IFV turret {index}",
                        "weapon": r.get(f"WEAPON{weapon_slot}", ""),
                        "flh": parse_flh(a.get(f"WEAPON{weapon_slot}FLH")), "flh2": None,
                    })

    # 3. Armed Defense Buildings that have custom 3D VXLs in assets_3d/
    for _, raw_id in rules.get("BUILDINGTYPES", {}).items():
        uid = raw_id.strip().upper()
        if not uid or uid in seen or uid in EXCLUDED_UNITS:
            continue
        r = rules.get(uid, {})
        primary = _valid_weapon(r.get("PRIMARY")) or _valid_weapon(r.get("WEAPON1"))
        if not primary:
            continue
        img = r.get("IMAGE", uid).upper()
        if ("building", img) in seen_images:
            continue
        a = art.get(uid) or art.get(img) or {}
        if not ((ASSETS_3D_DIR / f"{uid}.vxl").is_file() or (ASSETS_3D_DIR / f"{img}.vxl").is_file()):
            continue
        has_turret = (
            r.get("TURRET", "").lower() in ("yes", "true", "1")
            or r.get("TURRETANIMISVOXEL", "").lower() in ("yes", "true", "1")
            or uid in ("NAFLAK", "GTGCAN", "ATESLA", "YAGGUN")
        )
        seen.add(uid)
        seen_images.add(("building", img))
        en_name = r.get("NAME", uid)
        catalog.append({
            "id": uid,
            "aliases": UNIT_ALIASES.get(uid, []),
            "category": "building",
            "category_zh": CATEGORY_ZH["building"],
            "name_zh": _zh_name_for(uid, en_name),
            "label": en_name,
            "weapon": primary,
            "image": img,
            "has_turret": has_turret,
            "turret_offset_vxl": 0.0,
            "flh": parse_flh(a.get("PRIMARYFIREFLH") or a.get("WEAPON1FLH")),
            "flh2": parse_flh(a.get("SECONDARYFIREFLH") or a.get("WEAPON2FLH")),
            "poses": {"STATIC": 1},
            "source": "assets_3d",
        })

    _CATALOG_CACHE = catalog
    return catalog


def load_calibrations() -> dict[str, Any]:
    if not CALIBRATION_PATH.is_file():
        return {"version": 1, "units": {}}
    try:
        data = json.loads(CALIBRATION_PATH.read_text(encoding="utf-8"))
        if not isinstance(data, dict):
            return {"version": 1, "units": {}}
        units = data.get("units")
        if not isinstance(units, dict):
            units = {}
        return {"version": int(data.get("version", 1)), "units": units}
    except Exception:
        return {"version": 1, "units": {}}


def save_calibrations(payload: dict[str, Any]) -> dict[str, Any]:
    ASSETS_3D_DIR.mkdir(parents=True, exist_ok=True)
    if CALIBRATION_PATH.is_file():
        bak = CALIBRATION_PATH.with_suffix(".json.bak")
        if not bak.exists():
            shutil.copy2(CALIBRATION_PATH, bak)
    tmp = CALIBRATION_PATH.with_suffix(".json.tmp")
    out = {
        "version": int(payload.get("version", 1)),
        "units": dict(sorted(payload.get("units", {}).items())),
    }
    tmp.write_text(json.dumps(out, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    tmp.replace(CALIBRATION_PATH)
    return out


def default_fp_camera_for(unit_info: dict[str, Any], parts: dict[str, Any]) -> dict[str, Any]:
    cat = unit_info["category"]
    uid = unit_info["id"]
    if cat == "infantry":
        if uid.endswith("_DEPLOYED"):
            return {
                "anchor": "body",
                "eye": [-0.5, 0.0, 17.8],
                "ads_eye": [3.0, -0.5, 16.0],
                "clip_head_z": 16.6,
                "near": 0.03,
                "follow_pitch": True,
            }
        return {
            "anchor": "body",
            "eye": [0.6, -0.4, 20.4],
            "ads_eye": [4.2, -0.8, 17.6],
            "clip_head_z": 19.2,
            "near": 0.03,
            "follow_pitch": True,
        }
    turret = parts.get("turret")
    body = parts.get("body")
    if cat != "aircraft" and turret is not None:
        b = turret["bounds"]
        mid_y = round((b[1] + b[4]) * 0.5, 2)
        return {
            "anchor": "turret",
            "eye": [round(b[0] * 0.15, 2), mid_y, round(b[5] + 2.8, 2)],
            "ads_eye": [round(b[3] * 0.35, 2), mid_y, round(b[5] + 1.4, 2)],
            "clip_head_z": None,
            "near": 0.04,
            "follow_pitch": False,
        }
    if body is not None:
        b = body["bounds"]
        mid_x = round(b[0] + (b[3] - b[0]) * 0.35, 2)
        mid_y = round((b[1] + b[4]) * 0.5, 2)
        return {
            "anchor": "body",
            "eye": [mid_x, mid_y, round(b[5] + 2.6, 2)],
            "ads_eye": None,
            "clip_head_z": None,
            "near": 0.04,
            "follow_pitch": False,
        }
    return {
        "anchor": "body",
        "eye": [0.0, 0.0, 14.0],
        "ads_eye": None,
        "clip_head_z": None,
        "near": 0.04,
        "follow_pitch": False,
    }


def build_unit_mesh_payload(unit_id: str, pose: str, frame: int, house: str) -> dict[str, Any]:
    uid = unit_id.upper()
    catalog = {u["id"]: u for u in build_unit_catalog()}
    if uid not in catalog:
        raise KeyError(f"Unknown unit: {uid}")
    info = catalog[uid]
    manifest_inf = parse_manifest_infantry()

    parts: dict[str, Any] = {}
    body_verts_for_est = None
    muzzle_verts_for_est = None
    est_anchor = "body"

    pose_key = ""
    if uid in manifest_inf:
        poses = manifest_inf[uid]
        chosen_pose = pose.upper() if pose.upper() in poses else ("ACTION" if "ACTION" in poses else next(iter(poses)))
        cnt, pref = poses[chosen_pose]
        fidx = frame % max(cnt, 1)
        pose_key = pref + ("" if pref.endswith("_") else "/") + f"{fidx:03d}"
        vxl_p = ASSETS_3D_DIR / (pose_key + ".vxl")
        hva_p = vxl_p.with_suffix(".hva")
        if not vxl_p.is_file():
            pair = resolve_vxl_hva_pair(uid, allow_retail=False)
            if pair is None:
                raise FileNotFoundError(f"Missing VXL for {uid} pose {chosen_pose}")
            vxl_p, hva_p = pair
        decoded = decode_vxl_and_mesh(vxl_p, hva_p, house, 0)
        if decoded["main"] is not None:
            body_verts_for_est = decoded["main"].pop("_pos_np")
            parts["body"] = decoded["main"]
            muzzle_verts_for_est = body_verts_for_est
    elif info["category"] == "infantry":
        pair = resolve_vxl_hva_pair(uid, allow_retail=False)
        if pair is None:
            raise FileNotFoundError(f"Missing deployed VXL for {uid}")
        decoded = decode_vxl_and_mesh(pair[0], pair[1], house, 0)
        if decoded["main"] is not None:
            body_verts_for_est = decoded["main"].pop("_pos_np")
            parts["body"] = decoded["main"]
            muzzle_verts_for_est = body_verts_for_est
    else:
        # Vehicle / Aircraft / Building
        img = info["image"]
        special = uid if uid in ("NAFLAK", "GTGCAN") else None
        pair = resolve_vxl_hva_pair(img, allow_retail=True) or resolve_vxl_hva_pair(uid, allow_retail=True)
        if pair is None:
            raise FileNotFoundError(f"Missing body VXL for {uid} ({img})")
        decoded = decode_vxl_and_mesh(pair[0], pair[1], house, frame, special_custom_unit=special)
        if decoded["main"] is not None:
            body_verts_for_est = decoded["main"].pop("_pos_np")
            parts["body"] = decoded["main"]
            muzzle_verts_for_est = body_verts_for_est
        if decoded["split_turret"] is not None:
            tverts = decoded["split_turret"].pop("_pos_np")
            parts["turret"] = decoded["split_turret"]
            muzzle_verts_for_est = tverts
            est_anchor = "turret"

        # Turret & barrel parts for retail/split vehicles
        if "turret" not in parts and info["has_turret"]:
            suffix = info.get("turret_index") or ""
            tur_pair = resolve_vxl_hva_pair(f"{img}TUR{suffix}", allow_retail=True)
            if tur_pair is None and uid != img and not suffix:
                tur_pair = resolve_vxl_hva_pair(f"{uid}TUR", allow_retail=True)
            if tur_pair is not None:
                td = decode_vxl_and_mesh(tur_pair[0], tur_pair[1], house, frame)
                if td["main"] is not None:
                    tverts = td["main"].pop("_pos_np")
                    parts["turret"] = td["main"]
                    muzzle_verts_for_est = tverts
                    est_anchor = "turret"
            barl_pair = resolve_vxl_hva_pair(f"{img}BARL{suffix}", allow_retail=True)
            if barl_pair is None and uid != img and not suffix:
                barl_pair = resolve_vxl_hva_pair(f"{uid}BARL", allow_retail=True)
            if barl_pair is not None:
                bd = decode_vxl_and_mesh(barl_pair[0], barl_pair[1], house, frame)
                if bd["main"] is not None:
                    bverts = bd["main"].pop("_pos_np")
                    parts["barrel"] = bd["main"]
                    muzzle_verts_for_est = bverts
                    est_anchor = "barrel"

    est_primary = estimate_muzzle_from_vertices(muzzle_verts_for_est, is_infantry=(info["category"] == "infantry"))
    cals = load_calibrations().get("units", {})
    saved = cals.get(uid)
    rec_fp = default_fp_camera_for(info, parts)
    if info.get("turret_index"):
        rec_fp = (cals.get("FV") or {}).get("fp_camera") or rec_fp

    return {
        "unit": info,
        "parts": parts,
        "auto_muzzle": {
            "anchor": est_anchor,
            "primary": est_primary,
        },
        "recommended_fp_camera": rec_fp,
        "calibration": saved,
        "pose_key": pose_key.upper(),
    }


class CalibratorHandler(BaseHTTPRequestHandler):
    def log_message(self, format: str, *args: Any) -> None:
        return

    def _send_json(self, obj: Any, status: int = 200) -> None:
        raw = json.dumps(obj, ensure_ascii=False).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path in ("/", "/index.html"):
            html = (TOOL_DIR / "index.html").read_bytes()
            self.send_response(HTTPStatus.OK)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(html)))
            self.end_headers()
            self.wfile.write(html)
            return

        if parsed.path == "/api/units":
            cals = load_calibrations().get("units", {})
            items = []
            for u in build_unit_catalog():
                entry = dict(u)
                cal = cals.get(u["id"])
                entry["calibrated_muzzle"] = bool(cal and cal.get("muzzle"))
                entry["calibrated_fp"] = bool(cal and cal.get("fp_camera"))
                items.append(entry)
            self._send_json({
                "calibration_path": str(CALIBRATION_PATH),
                "houses": list(HOUSE_COLORS.keys()),
                "units": items,
            })
            return

        if parsed.path == "/api/calibration":
            self._send_json(load_calibrations())
            return

        if parsed.path == "/api/mesh":
            qs = urllib.parse.parse_qs(parsed.query)
            unit_id = (qs.get("unit") or [""])[0].strip().upper()
            pose = (qs.get("pose") or ["ACTION"])[0].strip().upper()
            try:
                frame = int((qs.get("frame") or ["0"])[0])
            except ValueError:
                frame = 0
            house = (qs.get("house") or ["AlliedBlue"])[0].strip()
            try:
                payload = build_unit_mesh_payload(unit_id, pose, frame, house)
                self._send_json(payload)
            except Exception as exc:
                self._send_json({"error": str(exc)}, status=400)
            return

        self.send_error(HTTPStatus.NOT_FOUND)

    def do_POST(self) -> None:
        parsed = urllib.parse.urlparse(self.path)
        if parsed.path != "/api/calibration":
            self.send_error(HTTPStatus.NOT_FOUND)
            return
        try:
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length)
            req = json.loads(body.decode("utf-8"))
        except Exception as exc:
            self._send_json({"error": f"Invalid JSON: {exc}"}, status=400)
            return

        if "unit_id" in req:
            uid = str(req["unit_id"]).strip().upper()
            if not uid:
                self._send_json({"error": "Empty unit_id"}, status=400)
                return
            current = load_calibrations()
            aliases = UNIT_ALIASES.get(uid, [])
            if req.get("delete"):
                current["units"].pop(uid, None)
                for al in aliases:
                    current["units"].pop(al, None)
            else:
                entry = req.get("entry", {})
                offsets = (current["units"].get(uid, {}).get("muzzle") or {}).get("pose_offsets")
                if offsets and entry.get("muzzle"):
                    entry["muzzle"]["pose_offsets"] = offsets
                current["units"][uid] = entry
                for al in aliases:
                    current["units"][al] = entry
            saved = save_calibrations(current)
            self._send_json({"ok": True, "calibration_path": str(CALIBRATION_PATH), "data": saved})
            return

        if "units" in req:
            saved = save_calibrations(req)
            self._send_json({"ok": True, "calibration_path": str(CALIBRATION_PATH), "data": saved})
            return

        self._send_json({"error": "Expected unit_id+entry or full units payload"}, status=400)


def main() -> None:
    parser = argparse.ArgumentParser(description="VERA20K 3D Unit Muzzle & 1P Camera Calibrator")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=8765)
    parser.add_argument("--open", action="store_true", help="Open browser automatically")
    args = parser.parse_args()

    server = ThreadingHTTPServer((args.host, args.port), CalibratorHandler)
    url = f"http://{args.host}:{args.port}/"
    print(f"VERA20K 3D Calibrator listening on {url}")
    print(f"Saving to {CALIBRATION_PATH}")
    if args.open:
        threading.Timer(0.4, lambda: webbrowser.open(url)).start()
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
