#!/usr/bin/env python3
"""v2-mini 专用离线 Unicorn RV32IMC 验证（mm3aExtra 自有新增，不替代上游全量套件）。

只做离线仿真，不接触任何真实设备。覆盖：
  M-01 UAC1 Feature Unit ID=2 描述符与 17 档 EP0 音量；
  M-02 静态禁自动休眠（1,139 s 无信号待机 / 180 s BT 断连 / 9,000 s 自动关机钩子）；
  M-03 HID 0x25 亮度子集（GET/SET、默认仅 RAM、persist=1 才写 NVRAM、非法帧零副作用拒绝）；
  M-04 HID 0x26 page=0 快照 / page=1 VU 遥测（profile_id=4、无 18 段 PEQ 能力位、拒绝 page>=2 与 SET）；
  M-05 WS2812B 亮度过滤（0/128/255、忽略自定义 RGB 标志、返回后恢复原色）；
  M-06 冷启 v2_cfg 加载（默认值、合法 NVRAM、v2-mini 标志清理、非法 CRC 降级且零写入）；
  M-07 排除功能静态边界（BLE F5/F31、18 段 PEQ、动态休眠、HID 0x24/0x3B 等锚点保持原厂字节）。

用法：
  .venv/bin/python firmware/tools/mm3a_mini_unicorn_verify.py \
      --fot artifacts/v2-mini/v2-mini.fot \
      --baseline firmware-cache/MM3A-1.2.5.fot [--json]

退出码：0 全部通过；1 断言/仿真失败；2 缺少依赖或输入文件。
"""
from __future__ import annotations

import argparse
import hashlib
import json
import struct
import sys
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent
REPO_ROOT = TOOLS_DIR.parent.parent
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

try:
    from unicorn_verify import (  # noqa: E402
        A0,
        A1,
        A2,
        A4,
        DONE,
        FLASH,
        HID_OP_READ,
        HID_OP_WRITE,
        HID_REPORT_ID,
        RV32Emulator,
        S0,
        S1,
        create_v2_harness,
    )
    from unicorn_verify.rom_stubs import fot_tool  # noqa: E402
    from unicorn_verify.checks_core import (  # noqa: E402
        _assert_uac_fu2_descriptor,
        _verify_uac_ep0_on_xcod,
    )
except Exception as exc:  # noqa: BLE001 - 依赖缺失必须显式报告
    print(f"[SKIP] 缺少 Python 仿真依赖：{exc}", file=sys.stderr)
    raise SystemExit(2) from exc

import manifest_loader  # noqa: E402

MANIFEST = manifest_loader.load_manifest()
EXPECTED_FOT_SIZE = 857_088


def _load_fot(path: Path):
    raw = path.read_bytes()
    if len(raw) != EXPECTED_FOT_SIZE:
        raise AssertionError(f"{path} 大小 {len(raw)} != {EXPECTED_FOT_SIZE}")
    return raw, fot_tool.parse_fot(raw)


def case_static_boundaries(patched_xcod: bytes, baseline) -> dict:
    assert len(patched_xcod) == 622_080
    assert patched_xcod[0x024C6E:0x024C70] == b"\x01\x00", "9,000 s 自动关机钩子必须是 c.nop"
    assert patched_xcod[0x0038DE:0x0038E2] != MANIFEST.anchor_by_id("sleep_tick_gate").stock_bytes
    assert patched_xcod[0x01E92C:0x01E930] == bytes.fromhex("1307f0ff"), "180 s 断连路径应为 a4=-1"

    # 未启用的功能锚点必须保持原厂字节（证明未编译 full 分支、未改 F5/F31/18 段 PEQ 等）。
    excluded = [
        "hid_hi_dispatch",
        "hid_jt_24_master_vol",
        "hid_jt_29_boot_cfg",
        "hid_jt_2a_sleep_tmo",
        "hid_jt_2d_input_source",
        "hid_jt_30_lr_reverse_fix",
        "bt_cfg_multipoint_override",
        "bt_cfg_post_stack_init",
        "sr_acm_i2s_reinit",
        "gaia_f30_lr_persist",
        "gaia_f5_0a05_18band",
        "gaia_f5_0a06_18band",
        "gaia_dispatch_mux",
        "peq_18band_s11_hi",
        "peq_18band_s11_lo",
        "peq_18band_biquad_safe",
        "peq_18band_boot_load",
        "hid09_get_18band",
        "hid09_set_18band",
        "hid09_trigger_18band",
        "classic_tunnel_guard",
    ]
    for anchor_id in excluded:
        anchor = MANIFEST.anchor_by_id(anchor_id)
        assert anchor is not None, f"manifest 缺少锚点 {anchor_id}"
        actual = patched_xcod[anchor.xcod_offset : anchor.xcod_offset + anchor.length_bytes]
        assert actual == anchor.stock_bytes, f"{anchor_id} 应保持原厂字节，实际 {actual.hex()}"

    return {
        "static_no_idle_9000_nop": patched_xcod[0x024C6E:0x024C70].hex(),
        "excluded_anchors_unchanged": len(excluded),
        "baseline_available_for_section_compare": baseline is not None,
    }


def case_uac1(patched_xcod: bytes) -> dict:
    _desc, parsed = _assert_uac_fu2_descriptor(patched_xcod)
    ep0 = _verify_uac_ep0_on_xcod(patched_xcod)
    return {
        "descriptor_bytes": 203,
        "uac_entities": sorted(parsed["ac_entities"].keys()),
        "ep0_steps": ep0.get("steps", ep0.get("volume_steps", "verified")),
    }


def case_static_no_idle(patched_xcod: bytes) -> dict:
    emu = RV32Emulator(patched_xcod)
    emu.custom_hooks[FLASH + 0x1F93C] = lambda e, _a: (e.record("amp_standby"), e.ret(0), True)[2]
    emu.write_u(0x4E4C0, 8, 1)
    emu.write_u(0x4E558, 0x55, 2)
    emu.write_u(0x17E34, 0x55, 2)
    emu.write_u(0x4E55A, 1, 1)
    emu.u.reg_write(S0, 0x4E4EC)
    emu.run(0x000244D8, stop=0x00024524)
    assert emu.read_u(0x4E55A) == 1, "静态禁休眠：静音 tick 后 awake 仍应为 1"
    assert "amp_standby" not in emu.calls, "静态禁休眠：不得进入 amp standby"
    emu.run(FLASH + 0x1E92C, stop=FLASH + 0x1E930)
    assert emu.u.reg_read(A4) == 0xFFFFFFFF, "180 s BT 断连路径应置 a4=-1"
    return {"silent_tick_awake": 1, "amp_standby_calls": 0, "bt_disc_a4": "0xffffffff"}


def _make_send_hid(emu):
    def send_hid(packet: bytes):
        emu.hid_replies.clear()
        emu.u.mem_write(0x64000, packet.ljust(64, b"\x00"))
        emu.run(FLASH + 0x0C048, stop=DONE, args=(0x64000, 64), seed_sentinels=True)
        return emu.hid_replies[-1] if emu.hid_replies else None

    return send_hid


def _write_cfg(emu, **kwargs) -> None:
    emu.u.mem_write(0x2BBE0, fot_tool.encode_v2_cfg(fot_tool.V2Cfg(**kwargs)))


def case_hid_brightness(patched_xcod: bytes) -> dict:
    emu, state = create_v2_harness(patched_xcod)
    send_hid = _make_send_hid(emu)
    _write_cfg(emu, flags=0, led_brightness=200, custom_rgb=(0x11, 0x22, 0x33))

    reply = send_hid(bytes([HID_REPORT_ID, HID_OP_READ, 0x25, 0x00]))
    assert reply is not None and reply[:9] == bytes(
        [0x4B, 0x80, 0x25, 0x05, 0x00, 200, 0x11, 0x22, 0x33]
    ), f"0x25 GET 初始响应异常：{reply[:12].hex() if reply else None}"

    # 默认临时：只写 RAM，立即 led_update，零 NVRAM 写入
    emu.calls.clear()
    reply = send_hid(bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x00, 128, 0, 0, 0, 0x00]))
    assert reply is None
    assert emu.read_u(0x2BBE6) == 128
    assert len(emu.calls.get("led_update", [])) == 1
    assert "cm_write" not in emu.calls and "cm_sync" not in emu.calls

    # 显式 persist=1：写 NVRAM 并同步，CRC 可解码
    emu.calls.clear()
    reply = send_hid(bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x00, 64, 0, 0, 0, 0x01]))
    assert reply is None
    assert emu.read_u(0x2BBE6) == 64
    assert len(emu.calls.get("led_update", [])) == 1
    assert len(emu.calls.get("cm_write", [])) == 1 and len(emu.calls.get("cm_sync", [])) == 1
    persisted = state["nvram"][0xC0]
    decoded = fot_tool.decode_v2_cfg(persisted)
    assert decoded.led_brightness == 64 and decoded.flags == 0
    assert persisted == fot_tool.encode_v2_cfg(decoded), "持久化 v2_cfg CRC/编码不一致"

    # 非法帧：必须零副作用、无回包
    bad_packets = [
        bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x01, 5, 0, 0, 0, 0x00]),  # mode=1
        bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x00, 5, 1, 0, 0, 0x00]),  # RGB 非零
        bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x00, 5, 0, 0, 0, 0x02]),  # persist=2
        bytes([0x4B, HID_OP_WRITE, 0x25, 0x05, 0x00, 5, 0, 0, 0]),  # 长度 5
        bytes([0x4B, HID_OP_WRITE, 0x25, 0x02, 0x00, 5]),  # 长度 2
    ]
    for packet in bad_packets:
        emu.calls.clear()
        reply = send_hid(packet)
        assert reply is None, f"非法 0x25 SET 不应回包：{packet[:10].hex()}"
        assert emu.read_u(0x2BBE6) == 64, f"非法 0x25 SET 改写了亮度：{packet[:10].hex()}"
        assert "led_update" not in emu.calls and "cm_write" not in emu.calls

    # 合法 0 亮度：RAM 生效、完全熄灯由过滤例程保证
    emu.calls.clear()
    reply = send_hid(bytes([0x4B, HID_OP_WRITE, 0x25, 0x06, 0x00, 0, 0, 0, 0, 0x00]))
    assert reply is None and emu.read_u(0x2BBE6) == 0
    assert len(emu.calls.get("led_update", [])) == 1 and "cm_write" not in emu.calls
    reply = send_hid(bytes([0x4B, HID_OP_READ, 0x25, 0x00]))
    assert reply is not None and reply[:6] == bytes([0x4B, 0x80, 0x25, 0x05, 0x00, 0x00])

    return {
        "get_initial": "00 c8 11 22 33",
        "temporary_set_no_flash": True,
        "persist_set_writes_nvram": True,
        "invalid_frames_rejected_without_side_effect": len(bad_packets),
        "brightness_zero_accepted": True,
    }


def case_hid_snapshot_telemetry(patched_xcod: bytes) -> dict:
    emu, _state = create_v2_harness(patched_xcod)
    send_hid = _make_send_hid(emu)
    _write_cfg(emu, flags=0, sleep_timeout_sec=0, led_brightness=200,
               custom_rgb=(0x11, 0x22, 0x33), boot_default_source=0xFF)
    emu.write_u(0x4E557, 1, 1)  # source USB
    emu.write_u(0x4E4C0, 6, 1)  # MODE
    emu.write_u(0x4E4F1, 12, 1)  # master volume
    emu.write_u(0x4E575, 0x02, 1)  # mute bit
    emu.write_u(0x4E4F4, 0x3F, 1)  # EQ_ACTIVE = CustomPeq
    emu.u.mem_write(0x24FF2, bytes([0xFB, 0xAB]))  # pre_gain 原始两字节
    emu.write_u(0x4E551, 1, 1)  # lr reverse
    emu.write_u(0x4E53E, 10, 1)  # 96 kHz
    emu.write_u(0x4E53B, 1, 1)  # LDAC
    emu.write_u(0x4E54C, 1, 1)  # prompt mute
    emu.write_u(0x4E547, 2, 1)  # led state
    emu.write_u(0x4E55A, 1, 1)  # awake
    emu.write_u(0x14490, 1, 1)  # active boot slot

    expected_p0 = bytes(
        [0x20, 4, 1, 6, 12, 1, 0x3F, 0xFB, 0xAB, 1, 0x00, 0, 0, 200, 0x11, 0x22, 0x33,
         10, 1, 1, 0xFF, 2, 1, 1]
    )
    reply = send_hid(bytes([0x4B, HID_OP_READ, 0x26, 0x00]))
    assert reply is not None and reply[:28] == bytes([0x4B, 0x80, 0x26, 24]) + expected_p0, (
        f"0x26 page0 不匹配：{reply[:28].hex() if reply else None}"
    )
    # LEN=1 且 page=0 的等价请求同样返回 page0
    reply_alt = send_hid(bytes([0x4B, HID_OP_READ, 0x26, 0x01, 0x00]))
    assert reply_alt is not None and reply_alt[:28] == reply[:28]

    emu.write_u(0x14366, 0x1234, 2)
    emu.write_u(0x1436A, 0xFE10, 2)
    emu.write_u(0x14368, 0x5678, 2)
    reply_p1 = send_hid(bytes([0x4B, HID_OP_READ, 0x26, 0x01, 0x01]))
    assert reply_p1 is not None and reply_p1[:6] == bytes([0x4B, 0x80, 0x26, 24, 0x21, 0x01])
    assert struct.unpack_from("<HHHBB", reply_p1, 6) == (0x1234, 0xFE10, 0x5678, 10, 0x02)
    assert reply_p1[14] == 3  # harness stub stock_bt_conn_state -> 3
    assert reply_p1[15] == 0 and reply_p1[16] == 0 and reply_p1[17] == 0, "v2-mini 不得声明 18 段 PEQ 能力位"
    assert len(reply_p1) == 64 and reply_p1[3] == 24, f"page1 应为 64 B HID 报告且头部 LEN=24，实际 {len(reply_p1)}"

    # 左声道削波位
    emu.write_u(0x14366, 0xFE00, 2)
    emu.write_u(0x1436A, 0x0001, 2)
    reply_clip = send_hid(bytes([0x4B, HID_OP_READ, 0x26, 0x01, 0x01]))
    assert reply_clip is not None and reply_clip[13] == 0x01, "左声道 0xFE00 必须置 clip bit0"

    # page>=2 与 SET 均零副作用拒绝
    for packet in (
        bytes([0x4B, HID_OP_READ, 0x26, 0x01, 0x02]),
        bytes([0x4B, HID_OP_READ, 0x26, 0x01, 0xFF]),
        bytes([0x4B, HID_OP_WRITE, 0x26, 0x02, 0x00, 0x01]),
    ):
        emu.calls.clear()
        reply_bad = send_hid(packet)
        assert reply_bad is None, f"非法 0x26 帧不应回包：{packet.hex()}"

    return {
        "page0": expected_p0.hex(),
        "page1_clip_mask": "0x02",
        "max_peq_bands": 0,
        "ext_cap_bits": 0,
        "rejected_page2_and_set": True,
    }


def case_led_filter(patched_xcod: bytes) -> dict:
    committed: list[tuple[int, int, int]] = []
    emu = RV32Emulator(patched_xcod)

    def on_led_rgb_commit(e, _a: int) -> bool:
        committed.append((e.read_u(0x1434C), e.read_u(0x14348), e.read_u(0x14344)))
        e.record("led_rgb_commit")
        e.ret(0)
        return True

    emu.custom_hooks[FLASH + 0x284C0] = on_led_rgb_commit
    emu.u.reg_write(S0, 0x4E4EC)
    original = (0x56, 0x34, 0x12)  # R, G, B
    cases = 0
    for flags in (0x00, 0x04):
        for bri in (0, 1, 128, 255):
            _write_cfg(emu, flags=flags, led_brightness=bri, custom_rgb=(0x80, 0x40, 0x20))
            emu.write_u(0x14344, original[2], 1)
            emu.write_u(0x14348, original[1], 1)
            emu.write_u(0x1434C, original[0], 1)
            emu.run(FLASH + 0x285B8, stop=FLASH + 0x285BC, check_callee_saved=True)
            factor = 0 if bri == 0 else bri + 1
            expected = tuple((c * factor) >> 8 for c in original)
            assert committed[-1] == expected, (
                f"亮度过滤 flags={flags:#x} bri={bri}: {committed[-1]} != {expected}"
            )
            restored = (emu.read_u(0x1434C), emu.read_u(0x14348), emu.read_u(0x14344))
            assert restored == original, f"过滤返回后未恢复原始颜色：{restored}"
            cases += 1
    return {"cases": cases, "stock_only_even_with_legacy_rgb_flag": True}


def case_cold_boot(patched_xcod: bytes) -> dict:
    emu = RV32Emulator(patched_xcod)
    nvram_blobs: dict[int, bytes] = {0xC0: b"\xFF" * 16}

    def on_cm_read(e, _a: int) -> bool:
        ptr, key, sz = e.u.reg_read(A0), e.u.reg_read(A1), e.u.reg_read(A2)
        blob = nvram_blobs.get(key, b"\xFF" * sz)
        e.u.mem_write(ptr, blob[:sz])
        e.ret(0)
        return True

    emu.custom_hooks[FLASH + 0x24B30] = lambda e, _a: (e.ret(0), True)[1]
    emu.custom_hooks[FLASH + 0x30868] = on_cm_read
    emu.custom_hooks[FLASH + 0x308CA] = lambda e, _a: (e.record("cm_write"), e.ret(0), True)[2]
    emu.custom_hooks[FLASH + 0x307B8] = lambda e, _a: (e.record("cm_sync"), e.ret(0), True)[2]

    def boot() -> None:
        emu.u.reg_write(S1, 0x4E4EC)
        emu.run(FLASH + 0x24E34, stop=FLASH + 0x24E38, check_callee_saved=True)

    # 空 Flash -> 默认配置，零写 Flash
    boot()
    assert "cm_write" not in emu.calls and "cm_sync" not in emu.calls
    assert emu.read_u(0x2BBE0, 2) == 0x3256 and emu.read_u(0x2BBE6) == 0xFF
    assert emu.read_u(0x2BBF3) == 4, "boot 应在 RAM 写入 v2-mini profile id=4"
    assert emu.read_u(0x2BBE3) == 0

    # 合法旧 NVRAM（带 full 遗留 flags/RGB）：只保留 LR_REVERSE，其余 RAM 中清除，不回写
    nvram_blobs[0xC0] = fot_tool.encode_v2_cfg(
        fot_tool.V2Cfg(
            flags=0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20,
            sleep_timeout_sec=60,
            led_brightness=77,
            custom_rgb=(9, 8, 7),
            boot_default_source=2,
        )
    )
    emu.calls.clear()
    emu.write_u(0x4E551, 0, 1)
    emu.write_u(0x4E54C, 0, 1)
    boot()
    assert "cm_write" not in emu.calls and "cm_sync" not in emu.calls, "冷启加载不得写 Flash"
    assert emu.read_u(0x2BBE3) == 0x01, f"v2-mini 应仅保留 LR_REVERSE 标志：{emu.read_u(0x2BBE3):#x}"
    assert emu.read_u(0x2BBE6) == 77, "应恢复持久化亮度 77"
    assert emu.read_u(0x2BBE4, 2) == 60
    assert emu.read_u(0x4E551) == 1, "LR_REVERSE 标志应应用到原厂 RAM 状态"
    assert emu.read_u(0x4E54C) == 0, "v2-mini 不应用提示音静音标志"

    # 损坏 CRC -> 默认配置且零写回
    bad = bytearray(nvram_blobs[0xC0])
    bad[-1] ^= 0xFF
    nvram_blobs[0xC0] = bytes(bad)
    emu.calls.clear()
    boot()
    assert "cm_write" not in emu.calls and "cm_sync" not in emu.calls
    assert emu.read_u(0x2BBE6) == 0xFF and emu.read_u(0x2BBE3) == 0
    return {
        "empty_flash_default_brightness": 255,
        "legacy_flags_sanitized_to": "0x01",
        "restored_brightness": 77,
        "zero_flash_writes_on_boot": True,
        "corrupt_crc_falls_back": True,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--fot", type=Path, default=REPO_ROOT / "artifacts" / "v2-mini" / "v2-mini.fot")
    parser.add_argument(
        "--baseline",
        type=Path,
        default=REPO_ROOT / "firmware-cache" / "MM3A-1.2.5.fot",
        help="官方 1.2.5 基线，仅用于不可变区对照（缺失时跳过对照并注明）",
    )
    parser.add_argument("--json", action="store_true")
    args = parser.parse_args(argv)

    if not args.fot.is_file():
        print(f"[ERROR] 未找到 v2-mini 镜像：{args.fot}", file=sys.stderr)
        return 2
    try:
        _raw, patched = _load_fot(args.fot)
        baseline = _load_fot(args.baseline)[1] if args.baseline.is_file() else None
        xcod = patched.xcod

        results: dict[str, object] = {}
        if baseline is not None:
            for name in ("boot_loader", "boot_header", "info_block", "xres"):
                assert getattr(patched, name) == getattr(baseline, name), f"{name} 被修改"

        results["m07_static_boundaries"] = case_static_boundaries(xcod, baseline)
        results["m01_uac1_fu2"] = case_uac1(xcod)
        results["m02_static_no_idle"] = case_static_no_idle(xcod)
        results["m03_hid_0x25_brightness"] = case_hid_brightness(xcod)
        results["m04_hid_0x26_snapshot_telemetry"] = case_hid_snapshot_telemetry(xcod)
        results["m05_led_filter"] = case_led_filter(xcod)
        results["m06_cold_boot_cfg"] = case_cold_boot(xcod)
    except AssertionError as exc:
        if args.json:
            print(json.dumps({"ok": False, "error": str(exc)}, ensure_ascii=False))
        else:
            print(f"[FAIL] {exc}", file=sys.stderr)
        return 1
    except Exception as exc:  # noqa: BLE001
        import traceback

        traceback.print_exc()
        print(f"[FAIL] 仿真异常：{exc}", file=sys.stderr)
        return 1

    summary = {
        "ok": True,
        "schema_version": 1,
        "image": str(args.fot),
        "image_sha256": hashlib.sha256(args.fot.read_bytes()).hexdigest(),
        "baseline_compared": baseline is not None,
        "cases": results,
    }
    if args.json:
        print(json.dumps(summary, ensure_ascii=False))
    else:
        for name, detail in results.items():
            print(f"[PASS] {name}: {json.dumps(detail, ensure_ascii=False)}")
        print("v2-mini 专用 Unicorn 验证全部通过。")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
