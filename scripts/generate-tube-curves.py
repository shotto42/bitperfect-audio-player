"""Regenerate the embedded transfer curves in plugins/tube-stage.wat."""

import math
import struct
from pathlib import Path


def softplus(x):
    return max(0, x) + math.log1p(math.exp(-abs(x)))


def triode(mu, exponent, kg, kp, knee):
    def current(plate, grid):
        effective = plate / kp * softplus(kp * (1 / mu + grid / math.hypot(plate, math.sqrt(knee))))
        return 2 * effective**exponent / kg

    return current


def pentode(mu, exponent, kg, kp, knee, screen, plate_slope=0):
    def current(plate, grid):
        effective = screen / kp * softplus(kp * (1 / mu + grid / screen))
        return 2 * effective**exponent / kg * math.atan(plate / knee) * (1 + plate_slope * plate)

    return current


def bisect(load_error, lo, hi):
    for _ in range(48):
        mid = (lo + hi) / 2
        if load_error(mid) < 0:
            lo = mid
        else:
            hi = mid
    return (lo + hi) / 2


def grid_voltage(bias, swing):
    voltage = bias + swing
    # Approximate grid-current loading beyond 0 V with a smooth knee.
    return voltage if voltage <= 0 else voltage / (1 + voltage / (-bias / 4))


def single_ended(current, plate, bias, load):
    idle = current(plate, bias)
    # The AC load line crosses the quiescent point and reaches supply at cutoff.
    supply = plate + load * idle

    def transfer(x):
        grid = grid_voltage(bias, -bias * x)
        voltage = bisect(lambda v: v + load * current(v, grid) - supply, 0, supply)
        # Restore polarity after the common-cathode stage.
        return plate - voltage

    return normalize(transfer)


def push_pull(current, plate, bias, primary):
    def transfer(x):
        grid_a = grid_voltage(bias, -bias * x)
        grid_b = grid_voltage(bias, bias * x)
        # Ideal center-tapped transformer. Each half sees Raa / 4,
        # and the secondary is driven by the difference in plate currents.
        return bisect(
            lambda v: v - primary / 4 * (current(plate - v, grid_a) - current(plate + v, grid_b)),
            -plate,
            plate,
        )

    return normalize(transfer)


def normalize(transfer):
    idle = transfer(0)
    step = 0.0001
    slope = (transfer(step) - transfer(-step)) / (2 * step)
    return lambda x: (transfer(x) - idle) / slope


def western_electric_300b(x):
    # Fit the published H2 and H3 at the 74 V peak reference swing.
    # For sin(t), the cubic's fundamental is 1 + 3*cubic/4.
    h2, h3 = 10 ** (-26 / 20), 10 ** (-38 / 20)
    fundamental = 1 / (1 + 3 * h3)
    quadratic, cubic = 2 * h2 * fundamental, -4 * h3 * fundamental
    edge = min(1, max(-1, x))
    value = edge + edge**2 * quadratic + edge**3 * cubic
    # Beyond the measured span, roll off smoothly into cutoff and saturation.
    # Match the slope at the edge and approach the available voltage headroom.
    slope = 1 + 2 * quadratic * edge + 3 * cubic * edge**2
    limit = 1.55 if x >= 0 else -1.05
    delta = (x - edge) * slope
    return value + delta / (1 + delta / (limit - value))


def profiles():
    # Numerical plate-curve fits and operating points are documented in docs/PLUGIN.md.
    ax7 = triode(100, 1.4, 1060, 600, 300)
    au7 = triode(21.5, 1.3, 1180, 84, 300)
    sn7 = triode(21.07, 1.341, 1446.2, 157.81, 179.4)
    sv300b = triode(3.91, 1.301, 943.5, 229.85, 300)
    pentodes = [
        ("EL84", (21.29, 1.240, 401.7, 111.04, 17.9), (-7.3, 5_200), (300, -11, 300, 8_000)),
        ("EL34", (12.02, 1.169, 353.9, 61.11, 29.9), (-13.5, 2_000), (400, -35, 375, 3_400)),
        ("6L6GC", (8.7, 1.35, 1460, 48, 12), (-14, 2_500), (450, -38, 400, 5_600)),
        ("KT88", (12.38, 1.246, 340.4, 26.48, 36.5), (-16, 3_000), (500, -48, 400, 4_300)),
    ]
    single_ended_profiles = [
        ("12AX7", single_ended(ax7, 165, -1.5, 100_000)),
        ("12AU7", single_ended(au7, 145, -6, 22_000)),
        ("6SN7", single_ended(sn7, 175, -7, 33_000)),
        ("300B", western_electric_300b),
    ]
    push_pull_profiles = [
        ("12AX7", push_pull(ax7, 165, -1.9, 200_000)),
        ("12AU7", push_pull(au7, 145, -8, 44_000)),
        ("6SN7", push_pull(sn7, 175, -10, 66_000)),
        ("300B", push_pull(sv300b, 350, -86, 5_000)),
    ]
    for name, fit, class_a, class_ab in pentodes:
        bias, load = class_a
        single_ended_profiles.append((name, single_ended(pentode(*fit, 250), 250, bias, load)))
        plate, bias, screen, load = class_ab
        push_pull_profiles.append((name, push_pull(pentode(*fit, screen), plate, bias, load)))

    # Fit the 225 V screen curves in the Tung-Sol KT170 datasheet, including
    # the rise in plate current with plate voltage above the knee.
    kt170 = pentode(7.351, 1.5763, 2600.2, 45.05, 8.23, 225, plate_slope=0.0013)
    single_ended_profiles.append(("KT170", single_ended(kt170, 400, -14, 3_000)))
    push_pull_profiles.append(("KT170", push_pull(kt170, 400, -25, 5_000)))

    # Match the ABI's mode-major ordering and the Tube selector's order.
    return [
        (f"{name} · {stage}", transfer)
        for stage, tubes in [
            ("Single-ended Class A", single_ended_profiles),
            ("Push-pull Class AB", push_pull_profiles),
        ]
        for name, transfer in tubes
    ]


def main():
    wat_path = Path(__file__).resolve().parents[1] / "plugins" / "tube-stage.wat"
    begin = "  ;; BEGIN GENERATED TUBE CURVES\n"
    end = "  ;; END GENERATED TUBE CURVES\n"
    before, remainder = wat_path.read_text(encoding="utf-8").split(begin, 1)
    _, after = remainder.split(end, 1)
    segments = []
    for index, (name, transfer) in enumerate(profiles()):
        # Store only the nonlinear residual. The DSP adds the dry linear component
        # after decimation, avoiding interpolation filter coloration at low levels.
        # A signed quadratic grid resolves the residual at low Drive while
        # keeping the same span and storage size.
        inputs = [12 * i * abs(i) / 768**2 for i in range(-768, 769)]
        points = [transfer(x) - x for x in inputs]
        data = struct.pack(f"<{len(points)}f", *points)
        segments.append(f"  ;; {name}\n  (data (i32.const {69632 + index * len(data)})")
        for offset in range(0, len(data), 32):
            escapes = "".join(f"\\{byte:02x}" for byte in data[offset : offset + 32])
            segments.append(f'    "{escapes}"')
        segments[-1] += ")"
    wat_path.write_text(before + begin + "\n".join(segments) + "\n" + end + after, encoding="utf-8")


if __name__ == "__main__":
    main()
