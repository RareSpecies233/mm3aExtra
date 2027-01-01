#!/usr/bin/env python3
"""获取并校验 MOONDROP MM3A 官方 1.2.5 FOT 镜像。

默认写入 mm3aExtra/firmware-cache/MM3A-1.2.5.fot。
该产物为专有固件，禁止提交 Git；本脚本不连接或写入任何硬件设备。
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import struct
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DEFAULT_DIR = ROOT / "firmware-cache"
OFFICIAL_125 = {
    "version": "1.2.5",
    "product": "MOONDROP MM3A",
    "filename": "MM3A-1.2.5.fot",
    "url": "https://cdn.moondroplab.tech/ota-config-file/SUt5OPW3Gc9Ami4Xk2Kr6.fot",
    "size": 857088,
    "sha256": "e5e65eb57442ca1118b0a94057cb71356153391c5880666329cc04fe9c74a95e",
    "boot_tag": "QUEN",
    "rom_product_id": 0xC6A3A868,
}
BOOT_OFFSET = 0xD0400
BOOT_KEY = 0x474D564C
LFSR_POLY = 0xA3000000
BOOT_CHECK_LEN = 64


def lfsr_stream_xor(data: bytes, key: int) -> bytes:
    """逐字节 LFSR 流密码，仅用于解出 boot header 的明文标识。"""
    out = bytearray()
    state = key & 0xFFFFFFFF
    for byte in data:
        low = state & 0xFF
        out.append(byte ^ low)
        v = low
        for _ in range(8):
            v = (v >> 1) ^ (LFSR_POLY if (v & 1) else 0)
        state = (state >> 8) ^ v
    return bytes(out)


def verify_image(path: Path) -> dict[str, object]:
    if not path.is_file():
        raise ValueError(f"镜像不存在: {path}")
    data = path.read_bytes()
    expected = OFFICIAL_125
    if len(data) != expected["size"]:
        raise ValueError(f"文件大小错误: {len(data)}，期望 {expected['size']}")
    sha256 = hashlib.sha256(data).hexdigest()
    if sha256 != expected["sha256"]:
        raise ValueError(f"SHA-256 不匹配: {sha256}")
    if data[:4] != b"FOT\0":
        raise ValueError(f"FOT 魔数错误: {data[:4]!r}")
    rom_id = struct.unpack_from("<I", data, 0x20)[0]
    if rom_id != expected["rom_product_id"]:
        raise ValueError(f"ROM Product ID 错误: 0x{rom_id:08X}")
    if len(data) < BOOT_OFFSET + BOOT_CHECK_LEN:
        raise ValueError("镜像过短，缺少 boot header")
    boot = lfsr_stream_xor(
        data[BOOT_OFFSET : BOOT_OFFSET + BOOT_CHECK_LEN], BOOT_KEY
    )
    if boot[4:8] != expected["boot_tag"].encode("ascii"):
        raise ValueError(f"Boot Tag 错误: {boot[4:8]!r}")
    return {
        "path": str(path),
        "size": len(data),
        "sha256": sha256,
        "version": expected["version"],
        "boot_tag": boot[4:8].decode("ascii"),
        "rom_product_id": f"0x{rom_id:08X}",
    }


def fetch_payload(url: str, timeout: int = 60) -> bytes:
    request = urllib.request.Request(
        url, headers={"User-Agent": "mm3aExtra-fetch/0.1"}
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            if response.status != 200:
                raise RuntimeError(f"HTTP {response.status}")
            return response.read()
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        raise RuntimeError(f"下载失败: {exc}") from exc


def store_verified(payload: bytes, destination: Path) -> None:
    destination.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(
        prefix=".MM3A-1.2.5-", suffix=".tmp", dir=destination.parent
    )
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        verify_image(tmp_path)
        os.replace(tmp_path, destination)
    finally:
        try:
            tmp_path.unlink()
        except FileNotFoundError:
            pass


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--output", type=Path, default=DEFAULT_DIR, help="输出目录（默认 firmware-cache）"
    )
    parser.add_argument(
        "--verify-only", action="store_true", help="只校验已有缓存，不联网下载"
    )
    parser.add_argument("--force", action="store_true", help="即使缓存有效也重新下载")
    parser.add_argument("--json", action="store_true", help="只输出 JSON")
    args = parser.parse_args()
    destination = args.output / OFFICIAL_125["filename"]

    try:
        info: dict[str, object] | None = None
        if args.verify_only:
            info = verify_image(destination)
        elif destination.exists() and not args.force:
            try:
                info = verify_image(destination)
            except ValueError as exc:
                print(f"现有缓存无效：{exc}；将重新下载。", file=sys.stderr)

        if info is None:
            print(f"下载 {OFFICIAL_125['url']}", file=sys.stderr)
            payload = fetch_payload(OFFICIAL_125["url"])
            if len(payload) != OFFICIAL_125["size"]:
                raise RuntimeError(
                    f"下载大小错误: {len(payload)}，期望 {OFFICIAL_125['size']}"
                )
            digest = hashlib.sha256(payload).hexdigest()
            if digest != OFFICIAL_125["sha256"]:
                raise RuntimeError(f"下载内容 SHA-256 不匹配: {digest}")
            store_verified(payload, destination)
            info = verify_image(destination)

        if args.json:
            print(json.dumps(info, ensure_ascii=False))
        else:
            for key, value in info.items():
                print(f"{key}: {value}")
            if args.verify_only or (not args.force and info):
                print("校验通过。")
        return 0
    except Exception as exc:  # noqa: BLE001 - CLI 顶层统一输出错误
        print(f"错误：{exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
