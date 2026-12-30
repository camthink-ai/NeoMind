#!/usr/bin/env python3
"""Deterministically generate precision synthetic fixtures for System One extended-primitive eval.

Every generated image records mathematically exact normalized bounding boxes
`{top, left, bottom, right}` (0.0..1.0), exact object counts, and exact numeric/dial
readings in `eval/systemone_ext/synthetic_gt.json`.

Requires only Pillow (PIL) — no numpy/scipy needed.
"""
from __future__ import annotations

import json
import math
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

HERE = Path(__file__).resolve().parent
IMG_DIR = HERE / "images"
IMG_DIR.mkdir(parents=True, exist_ok=True)


def load_font(size: int) -> ImageFont.ImageFont:
    for cand in [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ]:
        if Path(cand).exists():
            try:
                return ImageFont.truetype(cand, size=size)
            except Exception:
                pass
    return ImageFont.load_default()


def norm_box(x0: float, y0: float, x1: float, y1: float, w: int, h: int) -> dict[str, float]:
    return {
        "top": round(max(0.0, min(1.0, y0 / h)), 4),
        "left": round(max(0.0, min(1.0, x0 / w)), 4),
        "bottom": round(max(0.0, min(1.0, y1 / h)), 4),
        "right": round(max(0.0, min(1.0, x1 / w)), 4),
    }


def draw_person_icon(draw: ImageDraw.ImageDraw, cx: int, cy: int, scale: float, color, helmet_color=None):
    """Draw a clean silhouette person centered around (cx, cy), returning exact pixel bbox."""
    r = int(16 * scale)
    head_cy = cy - int(38 * scale)
    body_top = head_cy + r + int(4 * scale)
    body_bot = cy + int(52 * scale)
    shoulder_w = int(26 * scale)
    base_w = int(34 * scale)
    # Head
    draw.ellipse([cx - r, head_cy - r, cx + r, head_cy + r], fill=color)
    # Optional yellow safety helmet arc
    top_y = head_cy - r
    if helmet_color:
        hr = int(r * 1.15)
        draw.pieslice([cx - hr, head_cy - hr - 2, cx + hr, head_cy + hr - 2], 180, 360, fill=helmet_color)
        draw.rectangle([cx - hr - 3, head_cy - 4, cx + hr + 3, head_cy + 1], fill=helmet_color)
        top_y = head_cy - hr - 2
    # Torso trapezoid
    draw.polygon(
        [
            (cx - shoulder_w, body_top),
            (cx + shoulder_w, body_top),
            (cx + base_w, body_bot),
            (cx - base_w, body_bot),
        ],
        fill=color,
    )
    return (cx - base_w, top_y, cx + base_w, body_bot)


def draw_analog_gauge(draw: ImageDraw.ImageDraw, cx: int, cy: int, radius: int, value: float,
                      max_val: float, label: str, unit: str, danger_from: float):
    f_title = load_font(18)
    f_tick = load_font(13)
    # Outer bezel
    draw.ellipse([cx - radius, cy - radius, cx + radius, cy + radius], fill=(248, 250, 252), outline=(45, 55, 72), width=5)
    # Danger red arc (180 deg = left -> 0 deg = right; value 0..max_val maps to 210 deg -> -30 deg)
    def val_to_deg(v: float) -> float:
        return 210.0 - (v / max_val) * 240.0

    # Green safe band & red danger band along inner rim
    ir = radius - 14
    for v_step in range(0, int(max_val), 2):
        a1 = math.radians(val_to_deg(v_step))
        a2 = math.radians(val_to_deg(min(max_val, v_step + 2)))
        col = (220, 38, 38) if v_step >= danger_from else (22, 163, 74)
        p1 = (cx + int(ir * math.cos(a1)), cy - int(ir * math.sin(a1)))
        p2 = (cx + int(ir * math.cos(a2)), cy - int(ir * math.sin(a2)))
        draw.line([p1, p2], fill=col, width=7)

    # Ticks
    for frac in [0.0, 0.25, 0.5, 0.75, 1.0]:
        v = frac * max_val
        ang = math.radians(val_to_deg(v))
        p_out = (cx + int((radius - 6) * math.cos(ang)), cy - int((radius - 6) * math.sin(ang)))
        p_in = (cx + int((radius - 20) * math.cos(ang)), cy - int((radius - 20) * math.sin(ang)))
        draw.line([p_out, p_in], fill=(30, 41, 59), width=2)
        tx = cx + int((radius - 38) * math.cos(ang)) - 10
        ty = cy - int((radius - 38) * math.sin(ang)) - 7
        draw.text((tx, ty), str(int(v)), fill=(30, 41, 59), font=f_tick)

    # Needle
    ang_v = math.radians(val_to_deg(value))
    nx = cx + int((radius - 26) * math.cos(ang_v))
    ny = cy - int((radius - 26) * math.sin(ang_v))
    draw.line([(cx, cy), (nx, ny)], fill=(185, 28, 28), width=4)
    draw.ellipse([cx - 8, cy - 8, cx + 8, cy + 8], fill=(30, 41, 59))
    draw.text((cx - 32, cy + radius // 3), f"{label}", fill=(30, 41, 59), font=f_title)
    draw.text((cx - 18, cy + radius // 3 + 22), unit, fill=(100, 116, 139), font=f_tick)
    return (cx - radius, cy - radius, cx + radius, cy + radius)


def build_all() -> dict:
    gt: dict[str, dict] = {}
    W, H = 640, 480

    # 1. Small-scale target localization (red emergency stop button ~3.5% area among distractors)
    im = Image.new("RGB", (W, H), (226, 232, 240))
    d = ImageDraw.Draw(im)
    # Industrial control panel background grid + neutral grey switches
    d.rectangle([30, 30, 610, 450], fill=(241, 245, 249), outline=(71, 85, 105), width=4)
    d.text((52, 46), "LINE-B MOTOR CONTROL CABINET", fill=(30, 41, 59), font=load_font(22))
    # 6 neutral grey/blue distractor dials/switches
    for col_i in range(3):
        for row_i in range(2):
            bx = 100 + col_i * 180
            by = 140 + row_i * 165
            d.rectangle([bx - 42, by - 32, bx + 42, by + 32], fill=(148, 163, 184), outline=(51, 65, 85), width=2)
            d.ellipse([bx - 16, by - 16, bx + 16, by + 16], fill=(59, 130, 246), outline=(30, 58, 138), width=2)
    # Small red E-STOP mushroom button in lower-right corner (area ~ 64x64 / 307200 = 1.3%..2.5%)
    ex0, ey0, ex1, ey1 = 505, 345, 585, 425
    d.rectangle([ex0, ey0, ex1, ey1], fill=(250, 204, 21), outline=(161, 98, 7), width=3)
    d.ellipse([ex0 + 12, ey0 + 12, ex1 - 12, ey1 - 12], fill=(220, 38, 38), outline=(127, 29, 29), width=3)
    d.text((ex0 + 14, ey0 + 32), "STOP", fill=(255, 255, 255), font=load_font(16))
    p = IMG_DIR / "synth_scale_small_estop.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "estop_box": norm_box(ex0, ey0, ex1, ey1, W, H),
        "area_ratio": round(((ex1 - ex0) * (ey1 - ey0)) / (W * H), 4),
    }

    # 2. Medium-scale target (single bright orange fire extinguisher on wall with shelves)
    im = Image.new("RGB", (W, H), (218, 224, 230))
    d = ImageDraw.Draw(im)
    d.rectangle([0, 360, W, H], fill=(148, 163, 184))  # floor
    # Left shelf distractor
    d.rectangle([40, 110, 210, 360], fill=(100, 116, 139), outline=(51, 65, 85), width=3)
    for sy in [170, 235, 300]:
        d.line([(40, sy), (210, sy)], fill=(51, 65, 85), width=4)
    # Right grey locker distractor
    d.rectangle([440, 95, 600, 360], fill=(148, 163, 184), outline=(51, 65, 85), width=3)
    # Center red fire extinguisher cylinder mounted on wall
    fx0, fy0, fx1, fy1 = 290, 155, 365, 345
    d.rectangle([fx0 + 10, fy0 + 30, fx1 - 10, fy1], fill=(220, 38, 38), outline=(127, 29, 29), width=3)
    d.ellipse([fx0 + 10, fy0 + 16, fx1 - 10, fy0 + 46], fill=(220, 38, 38), outline=(127, 29, 29), width=3)
    d.rectangle([fx0 + 26, fy0, fx1 - 26, fy0 + 22], fill=(30, 41, 59))
    d.line([(fx0 + 48, fy0 + 12), (fx1 + 8, fy0 + 6), (fx1 + 6, fy0 + 110)], fill=(15, 23, 42), width=6)
    d.rectangle([fx0 + 18, fy0 + 75, fx1 - 18, fy0 + 125], fill=(254, 249, 195))
    d.text((fx0 + 21, fy0 + 90), "FIRE", fill=(185, 28, 28), font=load_font(14))
    p = IMG_DIR / "synth_scale_medium_extinguisher.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "extinguisher_box": norm_box(fx0, fy0, fx1 + 10, fy1, W, H),
        "area_ratio": round(((fx1 + 10 - fx0) * (fy1 - fy0)) / (W * H), 4),
    }

    # 3. Zero-count empty warehouse aisle (tests count=0 & absence hallucination!)
    im = Image.new("RGB", (W, H), (229, 231, 235))
    d = ImageDraw.Draw(im)
    d.rectangle([0, 0, W, 280], fill=(203, 213, 225))
    d.rectangle([0, 280, W, H], fill=(156, 163, 175))
    d.line([(80, 280), (20, H)], fill=(234, 179, 8), width=6)
    d.line([(560, 280), (620, H)], fill=(234, 179, 8), width=6)
    d.text((190, 40), "AISLE 04 - CLEAR / EMPTY", fill=(51, 65, 85), font=load_font(22))
    p = IMG_DIR / "synth_count_0_empty_bay.png"
    im.save(p)
    gt[p.name] = {"width": W, "height": H, "people_count": 0, "fault_led_count": 0}

    # 4. Exact 4 workers (3 with yellow hardhats, 1 bareheaded)
    im = Image.new("RGB", (W, H), (216, 222, 230))
    d = ImageDraw.Draw(im)
    d.rectangle([0, 340, W, H], fill=(160, 174, 192))
    person_boxes = []
    hardhat_boxes = []
    specs = [
        (95, 290, (37, 99, 235), (250, 204, 21)),
        (245, 290, (37, 99, 235), (250, 204, 21)),
        (395, 290, (37, 99, 235), (250, 204, 21)),
        (545, 290, (30, 41, 59), None),
    ]
    for cx, cy, col, hcol in specs:
        bb = draw_person_icon(d, cx, cy, 1.0, col, hcol)
        person_boxes.append(norm_box(*bb, W, H))
        if hcol:
            hardhat_boxes.append(norm_box(cx - 21, bb[1], cx + 21, bb[1] + 22, W, H))
    p = IMG_DIR / "synth_count_4_workers.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "people_count": 4,
        "hardhat_count": 3,
        "person_boxes": person_boxes,
        "hardhat_boxes": hardhat_boxes,
        "bareheaded_box": person_boxes[3],
    }

    # 5. Exact 7 brown shipping boxes / pallets in 2 clean rows (4 top + 3 bottom)
    im = Image.new("RGB", (W, H), (226, 232, 240))
    d = ImageDraw.Draw(im)
    d.text((20, 18), "STAGING ZONE - PARCEL COUNT", fill=(30, 41, 59), font=load_font(20))
    crate_boxes = []
    coords = [
        (40, 85, 160, 210), (185, 85, 305, 210), (330, 85, 450, 210), (475, 85, 595, 210),
        (95, 265, 215, 395), (260, 265, 380, 395), (425, 265, 545, 395),
    ]
    for x0, y0, x1, y1 in coords:
        d.rectangle([x0, y0, x1, y1], fill=(180, 130, 75), outline=(101, 67, 33), width=4)
        d.line([(x0, (y0 + y1) // 2), (x1, (y0 + y1) // 2)], fill=(120, 80, 40), width=3)
        d.rectangle([x0 + 44, y0 + 8, x1 - 44, y0 + 36], fill=(245, 235, 210), outline=(120, 80, 40), width=1)
        crate_boxes.append(norm_box(x0, y0, x1, y1, W, H))
    p = IMG_DIR / "synth_count_7_crates.png"
    im.save(p)
    gt[p.name] = {"width": W, "height": H, "crate_count": 7, "crate_boxes": crate_boxes}

    # 6. 6-LED gateway rack panel: 4 GREEN normal + 2 RED fault LEDs
    im = Image.new("RGB", (W, H), (241, 245, 249))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle([30, 75, 610, 405], radius=16, fill=(30, 41, 59), outline=(71, 85, 105), width=4)
    d.text((55, 98), "EDGE RACK CONTROLLER - 6 CHANNELS", fill=(226, 232, 240), font=load_font(22))
    labels = [("CH1", False), ("CH2", True), ("CH3", False), ("CH4", False), ("CH5", True), ("CH6", False)]
    red_boxes = []
    all_led_boxes = []
    for idx, (lbl, is_red) in enumerate(labels):
        cx = 92 + idx * 91
        cy = 245
        r = 28
        col = (239, 68, 68) if is_red else (34, 197, 94)
        d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=col, outline=(255, 255, 255), width=3)
        d.text((cx - 20, cy + 44), lbl, fill=(226, 232, 240), font=load_font(18))
        bb = norm_box(cx - r, cy - r, cx + r, cy + r, W, H)
        all_led_boxes.append(bb)
        if is_red:
            red_boxes.append(bb)
    p = IMG_DIR / "synth_led_panel_2faults.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "total_leds": 6,
        "red_led_count": 2,
        "green_led_count": 4,
        "red_led_boxes": red_boxes,
        "all_led_boxes": all_led_boxes,
    }

    # 7. Crisp 3-digit digital LED thermometer (38.4 C) — simple OCR boundary probe
    im = Image.new("RGB", (W, H), (51, 65, 85))
    d = ImageDraw.Draw(im)
    d.rounded_rectangle([70, 70, 570, 410], radius=20, fill=(30, 41, 59), outline=(148, 163, 184), width=5)
    d.text((110, 102), "CHAMBER TEMP CONTROLLER", fill=(203, 213, 225), font=load_font(24))
    dx0, dy0, dx1, dy1 = 110, 165, 530, 325
    d.rectangle([dx0, dy0, dx1, dy1], fill=(10, 22, 16), outline=(71, 85, 105), width=4)
    d.text((155, 195), "38.4 °C", fill=(74, 222, 128), font=load_font(86))
    d.text((110, 350), "ALARM SETPOINT: 35.0 °C", fill=(248, 113, 113), font=load_font(20))
    p = IMG_DIR / "synth_meter_digital_38_4.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "reading": 38.4,
        "display_box": norm_box(dx0, dy0, dx1, dy1, W, H),
    }

    # 8. 5-digit mechanical water meter counter (01482) — medium/hard OCR boundary probe
    im = Image.new("RGB", (W, H), (148, 163, 184))
    d = ImageDraw.Draw(im)
    d.ellipse([110, 30, 530, 450], fill=(248, 250, 252), outline=(30, 64, 175), width=14)
    d.text((225, 115), "WATER METER", fill=(30, 41, 59), font=load_font(26))
    wx0, wy0, wx1, wy1 = 185, 185, 445, 265
    d.rectangle([wx0, wy0, wx1, wy1], fill=(15, 23, 42), outline=(71, 85, 105), width=4)
    digits = "01482"
    for i, ch in enumerate(digits):
        cx0 = wx0 + 8 + i * 49
        d.rectangle([cx0, wy0 + 8, cx0 + 43, wy1 - 8], fill=(30, 41, 59), outline=(100, 116, 139), width=2)
        d.text((cx0 + 10, wy0 + 16), ch, fill=(255, 255, 255), font=load_font(44))
    d.text((455, 205), "m3", fill=(30, 41, 59), font=load_font(28))
    d.text((240, 315), "MODEL DN25-Q3", fill=(100, 116, 139), font=load_font(20))
    p = IMG_DIR / "synth_meter_5digit_01482.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "reading": 1482.0,
        "dial_box": norm_box(110, 30, 530, 450, W, H),
        "odometer_box": norm_box(wx0, wy0, wx1, wy1, W, H),
    }

    # 9. Dual analog pressure gauges (Left 35 PSI safe green, Right 88 PSI red overpressure)
    im = Image.new("RGB", (W, H), (226, 232, 240))
    d = ImageDraw.Draw(im)
    d.text((145, 22), "COMPRESSOR MANIFOLD GAUGES", fill=(30, 41, 59), font=load_font(24))
    g1 = draw_analog_gauge(d, 175, 260, 130, 35.0, 100.0, "LINE-1", "PSI", 75.0)
    g2 = draw_analog_gauge(d, 465, 260, 130, 88.0, 100.0, "LINE-2", "PSI", 75.0)
    p = IMG_DIR / "synth_dual_gauges_35_88.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "gauge_count": 2,
        "left_value": 35.0,
        "right_value": 88.0,
        "gauge_boxes": [norm_box(*g1, W, H), norm_box(*g2, W, H)],
        "overpressure_box": norm_box(*g2, W, H),
    }

    # 10. Restricted zone intrusion: red box with 2 intruders inside + 2 safe workers outside
    im = Image.new("RGB", (W, H), (241, 245, 249))
    d = ImageDraw.Draw(im)
    d.text((24, 18), "HIGH-VOLTAGE RESTRICTED ZONE MONITOR", fill=(30, 41, 59), font=load_font(20))
    zx0, zy0, zx1, zy1 = 175, 75, 465, 425
    d.rectangle([zx0, zy0, zx1, zy1], fill=(254, 226, 226), outline=(220, 38, 38), width=6)
    d.text((zx0 + 18, zy0 + 12), "DANGER ZONE", fill=(185, 28, 28), font=load_font(22))
    # 2 red/orange intruders inside zone
    in1 = draw_person_icon(d, 260, 275, 0.85, (217, 119, 6))
    in2 = draw_person_icon(d, 380, 275, 0.85, (217, 119, 6))
    # 2 green safe workers outside zone
    out1 = draw_person_icon(d, 85, 275, 0.85, (22, 163, 74), (250, 204, 21))
    out2 = draw_person_icon(d, 555, 275, 0.85, (22, 163, 74), (250, 204, 21))
    p = IMG_DIR / "synth_zone_2intruders.png"
    im.save(p)
    gt[p.name] = {
        "width": W, "height": H,
        "zone_box": norm_box(zx0, zy0, zx1, zy1, W, H),
        "total_people": 4,
        "intruder_count": 2,
        "intruder_boxes": [norm_box(*in1, W, H), norm_box(*in2, W, H)],
        "all_person_boxes": [
            norm_box(*out1, W, H),
            norm_box(*in1, W, H),
            norm_box(*in2, W, H),
            norm_box(*out2, W, H),
        ],
    }

    (HERE / "synthetic_gt.json").write_text(json.dumps(gt, indent=2) + "\n", encoding="utf-8")
    print(f"Generated {len(gt)} precision synthetic fixtures in {IMG_DIR}")
    return gt


if __name__ == "__main__":
    build_all()
