/* mm3aExtra v2-mini 最小扩展（自有新增，非上游 v2-full 模块）
 *
 * 仅提供本项目明确需要的三件事：
 *   1. HID 0x25 指示灯亮度（Stock 模式；SET 固定 6 字节 [0, bri, 0, 0, 0, persist]）
 *   2. HID 0x26 page=0 只读原子状态快照（24 B）与 page=1 只读 VU/采样率遥测（24 B）
 *   3. WS2812B 亮度缩放过滤（仅乘亮度，不改变原色；不启用自定义 RGB / VU 律动）
 *
 * 不实现：自定义 RGB、VU 律动、18 段 PEQ、BLE F31、动态休眠、HID 0x3B/0x3C/0x3D/0x3E、
 * HID 0x24 私有主音量、HID 0x29/0x2A。由 module_b_core.S 的配置加载、module_b_hid.S 的
 * 低层分发与 v2-lite 的 UAC1 / 静态 no-idle 基线共同工作。
 *
 * 来源说明：HID 帧与寄存器约定复用 reference/mm3a-studio（HEAD 746bfde）的
 * module_b_hid.S / module_b_core.S / module_c_gaia_f31.S / module_v21_ext.S；
 * 本文件为裁剪重写，代码洞采用 v2-lite 未占用的 C6（HID 与亮度过滤）与 C13（快照/VU 填充）。
 */
#include "v2_common.inc"

/* HID 低层命令跳转表项（原厂占位 0x00C0C8 / 0x00C0CC，由 v2-lite 保留未用） */
.section .hook_00c0c8, "a"
    .word v2_mini_hid_25_led_ctrl

.section .hook_00c0cc, "a"
    .word v2_mini_hid_26_status_snap

/* LED RGB 提交前的亮度过滤钩子（原厂 0x100285B8：jal ra, ...） */
.section .hook_0285b8, "ax"
    jal  ra, v2_mini_led_filter_commit

.section .cave_c6, "ax"

/* 公共传输长度守卫：s2 < 4 或 s2 < 4 + in[3] 直接经原厂返回路径退出（不回包） */
v2_mini_chk_s2:
    c.li a4, 4
    bltu s2, a4, .Lmini_ret
    lbu  a4, 3(s0)
    c.addi a4, 4
    bltu s2, a4, .Lmini_ret
    ret

.Lmini_ret:
    j    stock_hid_return

/* 公共 GET/SET 解码助手（对齐上游 v2_hid_op）：
 *   GET 0x80：写回复头 {4B 80 cmd len} 到 sp，返回 a0=sp+4、a5=1
 *   SET 0x01：返回 a0=in+4、a1=in[3]、a5=0
 *   其他/长度不足：直接走 stock_hid_return（不返回本函数）
 */
v2_mini_hid_op:
    c.mv a3, ra
    c.jal v2_mini_chk_s2
    lbu  a5, 1(s0)
    li   a4, 0x80
    beq  a5, a4, 1f
    c.addi a5, -1
    c.bnez a5, .Lmini_ret
    addi a0, s0, 4
    lbu  a1, 3(s0)
    c.li a5, 0
    jr   a3
1:
    c.jal v2_mini_write_hdr
    addi a0, sp, 4
    c.li a5, 1
    jr   a3

v2_mini_write_hdr:
    li   a4, 0x0000804B
    c.swsp a4, 0(sp)
    lbu  a0, 2(s0)
    sb   a0, 2(sp)
    sb   a1, 3(sp)
    ret

/* HID 0x25（LED_CTRL）v2-mini 亮度子集
 *   GET ：回复 LEN=5：[mode=0(Stock), bri, r, g, b]（r/g/b 为 NVRAM 中保留的原值，仅供读取）
 *   SET ：仅接受 LEN=6 的 [mode=0, bri, 0, 0, 0, persist]；
 *         bri 任意 u8；persist ∈ {0,1}；任何非零 RGB / 非 Stock 模式 / 其它长度均零副作用拒绝。
 *         persist=0 只写 RAM 并立即应用；persist=1 追加 v2_cfg_save_sync 写 Flash。
 */
.globl v2_mini_hid_25_led_ctrl
v2_mini_hid_25_led_ctrl:
    c.li a1, 5
    c.jal v2_mini_hid_op
    c.beqz a5, .Lmini_led_set
    /* GET */
    lui  a5, V2_RAM_HI
    sb   zero, 4(sp)                   /* mode = Stock(0)，v2-mini 不支持其它模式 */
    lbu  a4, V2_CFG_LED_BRI_OFF(a5)
    sb   a4, 5(sp)
    lbu  a4, V2_CFG_RGB_R_OFF(a5)
    sb   a4, 6(sp)
    lbu  a4, V2_CFG_RGB_G_OFF(a5)
    sb   a4, 7(sp)
    lbu  a4, V2_CFG_RGB_B_OFF(a5)
    sb   a4, 8(sp)
    j    stock_hid_send
.Lmini_led_set:
    c.li a4, 6
    bne  a1, a4, .Lmini_ret
    lbu  a4, 0(a0)                     /* mode 必须为 Stock */
    bnez a4, .Lmini_ret
    lbu  a3, 2(a0)                     /* RGB 固定为 0，不启用自定义颜色 */
    bnez a3, .Lmini_ret
    lbu  a3, 3(a0)
    bnez a3, .Lmini_ret
    lbu  a3, 4(a0)
    bnez a3, .Lmini_ret
    lbu  a3, 5(a0)                     /* persist 必须为 0/1 */
    c.li a4, 2
    bgeu a3, a4, .Lmini_ret
    lbu  a4, 1(a0)                     /* brightness */
    lui  a5, V2_RAM_HI
    sb   a4, V2_CFG_LED_BRI_OFF(a5)
    jal  ra, stock_led_update          /* 立即刷新灯光 */
    lbu  a4, 9(s0)                     /* 重新从输入帧读取 persist（s0+4+5） */
    c.beqz a4, .Lmini_ret
    jal  ra, v2_cfg_save_sync          /* 仅 --persist 时写 NVRAM（module_b_core C2） */
    j    stock_hid_return

/* HID 0x26（STATUS_SNAPSHOT）只读：
 *   LEN=0 或 payload[0]=0 -> page0 24 B 核心快照
 *   payload[0]=1          -> page1 24 B VU/BT/采样率遥测（max_peq_bands=0、ext_cap_bits=0）
 *   payload[0]>=2 / 任何 SET -> 零副作用拒绝（走 stock_hid_return，不回包）
 */
.globl v2_mini_hid_26_status_snap
v2_mini_hid_26_status_snap:
    c.li a1, 24
    c.jal v2_mini_hid_op
    c.beqz a5, .Lmini_ret              /* SET 不支持 */
    lbu  a4, 3(s0)                     /* LEN */
    c.beqz a4, .Lmini_snap_page0
    lbu  a4, 4(s0)                     /* page */
    c.beqz a4, .Lmini_snap_page0
    c.addi a4, -1
    c.bnez a4, .Lmini_ret              /* page >= 2 拒绝 */
    /* page=1 */
    li   a4, (1 << 8) | V2_SNAPSHOT_MAGIC_P1
    sh   a4, 0(a0)                     /* [0x21, 0x01] */
    c.addi a0, 2
    jal  ra, v2_mini_fill_vu_core
    jal  ra, stock_bt_conn_state
    sb   a0, 14(sp)                    /* p[10] bt_state */
    sb   zero, 15(sp)                  /* p[11] max_peq_bands = 0（无 18 段 PEQ） */
    sb   zero, 16(sp)                  /* p[12..14] ext_cap_bits = 0 */
    sb   zero, 17(sp)
    j    stock_hid_send
.Lmini_snap_page0:
    c.li a1, 0
    jal  ra, v2_mini_fill_status_snapshot
    j    stock_hid_send

/* WS2812B 亮度过滤：仅保留上游 Stock 颜色路径的亮度乘算。
 * 每次进入前保存原始 B/G/R 三字节，乘算后调用原厂提交，再恢复原值，
 * 避免常亮灯态重装期间反复缩放导致指数衰减。
 */
.globl v2_mini_led_filter_commit
v2_mini_led_filter_commit:
    c.addi sp, -16
    c.swsp ra, 12(sp)
    c.lui a5, 0x14
    addi a5, a5, 0x344                 /* a5 = &B(0x14344), +4=G, +8=R */
    lbu  a3, 0(a5)
    c.swsp a3, 0(sp)
    lbu  a3, 4(a5)
    c.swsp a3, 4(sp)
    lbu  a3, 8(a5)
    c.swsp a3, 8(sp)
    c.mv a0, a5
    c.li a1, 4
    lui  t0, V2_RAM_HI
    lbu  a4, V2_CFG_LED_BRI_OFF(t0)
    c.beqz a4, .Lmini_led_do
    c.addi a4, 1                       /* bri=1..255 -> 2..256；(x*256)>>8 == x */
.Lmini_led_do:
    c.li a2, 3
1:
    lbu  a3, 0(a0)
    mul  a3, a3, a4
    c.srli a3, 8
    sb   a3, 0(a5)
    c.add a0, a1
    c.addi a5, 4
    c.addi a2, -1
    c.bnez a2, 1b
    jal  ra, stock_led_rgb_commit
    c.lui a5, 0x14
    addi a5, a5, 0x344
    c.lwsp a3, 0(sp)
    sb   a3, 0(a5)
    c.lwsp a3, 4(sp)
    sb   a3, 4(a5)
    c.lwsp a3, 8(sp)
    sb   a3, 8(a5)
    c.lwsp ra, 12(sp)
    c.addi16sp sp, 16
    ret

.section .cave_c13, "ax"

/* 填充 8 B VU 核心 [L:u16, R:u16, avg:u16, sr:u8, clip:u8] 至 a0（与上游 v2_fill_vu_core 字节一致） */
v2_mini_fill_vu_core:
    c.lui a5, 0x14
    lhu  a1, 0x366(a5)
    lhu  a2, 0x36a(a5)
    lhu  a3, 0x368(a5)
    sh   a1, 0(a0)
    sh   a2, 2(a0)
    sh   a3, 4(a0)
    lui  a5, SYS_HI
    lbu  a4, SAMPLE_RATE_LO(a5)
    sb   a4, 6(a0)
    li   a5, 0xFDFF
    sltu a1, a5, a1
    sltu a2, a5, a2
    c.slli a2, 1
    c.or a1, a2
    sb   a1, 7(a0)
    ret

/* 24 B page0 原子快照（布局与上游 v2_fill_status_snapshot(compact=0) 一致）：
 *   [0]=0x20, [1]=profile_id(4), [2]=source, [3]=mode, [4]=master_vol, [5]=muted,
 *   [6]=eq_active, [7..9]=pre_gain_60th(BE, 从 0x24FF2..0x24FF3 原样复制),
 *   [9]=lr_reverse, [10]=v2_flags, [11..13]=sleep_tmo LE, [13]=led_bri,
 *   [14..17]=RGB, [17]=sample_rate_cls, [18]=ldac, [19]=prompt_mute,
 *   [20]=boot_default_src, [21]=led_state, [22]=awake, [23]=active_boot_slot
 */
v2_mini_fill_status_snapshot:
    li   a4, (V2_PROFILE_ID << 8) | V2_SNAPSHOT_MAGIC_P0
    sh   a4, 0(a0)
    lui  a3, SYS_HI
    lbu  a4, SOURCE_LO(a3)
    sb   a4, 2(a0)
    lbu  a4, MODE_LO(a3)
    sb   a4, 3(a0)
    lbu  a4, MASTER_VOL_LO(a3)
    sb   a4, 4(a0)
    lbu  a4, SYS_FLAGS_LO(a3)
    c.srli a4, 1                      /* SYS+0x89 bit1 = sys_cb.mute（SYS_MUTE_BIT=0x02） */
    c.andi a4, 1
    sb   a4, 5(a0)
    lbu  a4, EQ_ACTIVE_LO(a3)
    sb   a4, 6(a0)
    lui  a4, 0x25
    lbu  a5, -0x00E(a4)                /* 0x24FF2：pre_gain_60th 高字节 */
    sb   a5, 7(a0)
    lbu  a5, -0x00D(a4)                /* 0x24FF3：pre_gain_60th 低字节 */
    sb   a5, 8(a0)
    lbu  a4, LR_REV_LO(a3)
    sb   a4, 9(a0)
    lui  a5, V2_RAM_HI
    lbu  a4, V2_CFG_FLAGS_OFF(a5)
    sb   a4, 10(a0)
    lbu  a4, V2_CFG_SLEEP_TMO_OFF(a5)
    sb   a4, 11(a0)
    lbu  a4, V2_CFG_SLEEP_TMO_OFF+1(a5)
    sb   a4, 12(a0)
    lbu  a4, V2_CFG_LED_BRI_OFF(a5)
    sb   a4, 13(a0)
    lbu  a4, V2_CFG_RGB_R_OFF(a5)
    sb   a4, 14(a0)
    lbu  a4, V2_CFG_RGB_G_OFF(a5)
    sb   a4, 15(a0)
    lbu  a4, V2_CFG_RGB_B_OFF(a5)
    sb   a4, 16(a0)
    lbu  a4, SAMPLE_RATE_LO(a3)
    sb   a4, 17(a0)
    lbu  a4, LDAC_EN_LO(a3)
    sb   a4, 18(a0)
    lbu  a4, PROMPT_MUTE_LO(a3)
    sb   a4, 19(a0)
    lbu  a4, V2_CFG_BOOT_SRC_OFF(a5)
    sb   a4, 20(a0)
    lbu  a4, LED_STATE_LO(a3)
    sb   a4, 21(a0)
    lbu  a4, AWAKE_LO(a3)
    sb   a4, 22(a0)
    c.lui a4, 0x14
    lbu  a4, 0x490(a4)                 /* 0x14490：active_boot_slot */
    sb   a4, 23(a0)
    ret
