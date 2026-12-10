(module
  (@custom "bitstream.ui" "{\"name\":\"Gain Control\",\"controls\":["
    "{\"label\":\"Link left & right\",\"min\":0,\"max\":1,\"step\":1,\"value\":1,\"checkbox\":true,\"links\":[1,2]},"
    "{\"label\":\"Left gain\",\"unit\":\"dB\",\"min\":-60.5,\"max\":0,\"step\":0.5,\"value\":0,\"minLabel\":\"Mute\"},"
    "{\"label\":\"Right gain\",\"unit\":\"dB\",\"min\":-60.5,\"max\":0,\"step\":0.5,\"value\":0,\"minLabel\":\"Mute\"},"
    "{\"label\":\"Mid / Side transfer\",\"unit\":\"%\",\"min\":-100,\"max\":100,\"step\":1,\"value\":0,\"endLabels\":[\"Side\",\"Mid\"]}"
    "]}")

  (memory (export "memory") 1)
  (global $rate (mut i32) (i32.const 0))
  (global $update_pending (mut i32) (i32.const 0))
  (global $ramp_left (mut i32) (i32.const 0))
  (global $left_gain (mut f64) (f64.const 1))
  (global $right_gain (mut f64) (f64.const 1))
  (global $transfer (mut f64) (f64.const 0))
  (global $left_target (mut f64) (f64.const 1))
  (global $right_target (mut f64) (f64.const 1))
  (global $transfer_target (mut f64) (f64.const 0))
  (global $left_step (mut f64) (f64.const 0))
  (global $right_step (mut f64) (f64.const 0))
  (global $transfer_step (mut f64) (f64.const 0))
  (global $left_power (mut f64) (f64.const 0))
  (global $right_power (mut f64) (f64.const 0))
  (global $polarity (mut f64) (f64.const 1))
  (global $polarity_target (mut f64) (f64.const 1))

  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 1))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func (export "reset")
    (global.set $rate (i32.const 0)))

  (func $linear_gain (param $db f32) (result f64)
    (local $x f64) (local $gain f64)
    (if (f32.lt (local.get $db) (f32.const -60))
      (then (return (f64.const 0))))
    ;; Evaluate exp(dB * ln(10) / 320) on [-0.432, 0] and square four times.
    (local.set $x (f64.mul (f64.promote_f32 (local.get $db)) (f64.const 0.007195578415606393)))
    (local.set $gain (f64.const 0.0000248015873015873))
    (local.set $gain (f64.add (f64.const 0.0001984126984126984) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 0.001388888888888889) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 0.008333333333333333) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 0.04166666666666667) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 0.16666666666666667) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 0.5) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 1) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.add (f64.const 1) (f64.mul (local.get $x) (local.get $gain))))
    (local.set $gain (f64.mul (local.get $gain) (local.get $gain)))
    (local.set $gain (f64.mul (local.get $gain) (local.get $gain)))
    (local.set $gain (f64.mul (local.get $gain) (local.get $gain)))
    (f64.mul (local.get $gain) (local.get $gain)))

  (func (export "set_param") (param $index i32) (param $value f32)
    ;; The host handles the link checkbox (index 0) and sends each linked slider value.
    (block $done
      (block $set_transfer
        (block $set_right
          (block $set_left
            (br_table $done $set_left $set_right $set_transfer $done (local.get $index)))
          (global.set $left_target (call $linear_gain (local.get $value)))
          (global.set $update_pending (i32.const 1))
          (br $done))
        (global.set $right_target (call $linear_gain (local.get $value)))
        (global.set $update_pending (i32.const 1))
        (br $done))
      (global.set $transfer_target (f64.div (f64.promote_f32 (local.get $value)) (f64.const 100)))
      (global.set $update_pending (i32.const 1))))

  (func $settle
    (global.set $left_gain (global.get $left_target))
    (global.set $right_gain (global.get $right_target))
    (global.set $transfer (global.get $transfer_target))
    (global.set $ramp_left (i32.const 0)))

  (func $start_ramp
    (local $frames f64)
    (local.set $frames (f64.max (f64.const 1) (f64.nearest
      (f64.mul (f64.convert_i32_u (global.get $rate)) (f64.const 0.02)))))
    (global.set $ramp_left (i32.trunc_f64_u (local.get $frames)))
    (global.set $left_step
      (f64.div (f64.sub (global.get $left_target) (global.get $left_gain)) (local.get $frames)))
    (global.set $right_step
      (f64.div (f64.sub (global.get $right_target) (global.get $right_gain)) (local.get $frames)))
    (global.set $transfer_step
      (f64.div (f64.sub (global.get $transfer_target) (global.get $transfer)) (local.get $frames))))

  (func $advance_ramp
    (global.set $ramp_left (i32.sub (global.get $ramp_left) (i32.const 1)))
    (if (global.get $ramp_left)
      (then
        (global.set $left_gain (f64.add (global.get $left_gain) (global.get $left_step)))
        (global.set $right_gain (f64.add (global.get $right_gain) (global.get $right_step)))
        (global.set $transfer (f64.add (global.get $transfer) (global.get $transfer_step))))
      (else (call $settle))))

  (func $load_sample (param $ptr i32) (param $kind i32) (result f64)
    (local $sample f64)
    (if (i32.eqz (local.get $kind))
      (then (return (f64.mul (f64.convert_i32_s (i32.load (local.get $ptr))) (f64.const 0x1p-31)))))
    (local.set $sample (f64.promote_f32 (f32.load (local.get $ptr))))
    (select (local.get $sample) (f64.const 0)
      (f64.lt (f64.abs (local.get $sample)) (f64.const inf))))

  (func $store_sample (param $ptr i32) (param $sample f64) (param $kind i32)
      (param $shift i32) (param $int_scale f64)
    (if (local.get $kind)
      (then (f32.store (local.get $ptr) (f32.demote_f64 (local.get $sample))))
      (else
        (i32.store (local.get $ptr)
          (i32.shl
            (i32.trunc_sat_f64_s
              (f64.min (f64.sub (local.get $int_scale) (f64.const 1))
                (f64.max (f64.neg (local.get $int_scale))
                  (f64.nearest (f64.mul (local.get $sample) (local.get $int_scale))))))
            (local.get $shift))))))

  (func $power_balance (result f64)
    (local $sum f64)
    (local.set $sum (f64.add (global.get $left_power) (global.get $right_power)))
    (if (f64.eq (local.get $sum) (f64.const 0)) (then (return (f64.const 0))))
    (f64.div (f64.sub (global.get $left_power) (global.get $right_power)) (local.get $sum)))

  (func $measure_power (param $ptr i32) (param $frames i32) (param $stride i32) (param $kind i32)
    (local $count i32) (local $left f64) (local $right f64)
    (local $left_sum f64) (local $right_sum f64) (local $weight f64) (local $size f64)
    (local.set $count (local.get $frames))
    (loop $measure
      (local.set $left (call $load_sample (local.get $ptr) (local.get $kind)))
      (local.set $right (call $load_sample (i32.add (local.get $ptr) (i32.const 4)) (local.get $kind)))
      (local.set $left_sum (f64.add (local.get $left_sum) (f64.mul (local.get $left) (local.get $left))))
      (local.set $right_sum (f64.add (local.get $right_sum) (f64.mul (local.get $right) (local.get $right))))
      (local.set $ptr (i32.add (local.get $ptr) (local.get $stride)))
      (local.set $count (i32.sub (local.get $count) (i32.const 1)))
      (br_if $measure (local.get $count)))
    (local.set $size (f64.convert_i32_u (local.get $frames)))
    (local.set $left (f64.div (local.get $left_sum) (local.get $size)))
    (local.set $right (f64.div (local.get $right_sum) (local.get $size)))
    (if (f64.eq (f64.add (global.get $left_power) (global.get $right_power)) (f64.const 0))
      (then
        (global.set $left_power (local.get $left))
        (global.set $right_power (local.get $right))
        (return)))
    ;; Smooth the measured powers over roughly 120 ms across block sizes and rates.
    (local.set $weight (f64.div (local.get $size)
      (f64.add (f64.mul (f64.convert_i32_u (global.get $rate)) (f64.const 0.12)) (local.get $size))))
    (global.set $left_power (f64.add (global.get $left_power)
      (f64.mul (local.get $weight) (f64.sub (local.get $left) (global.get $left_power)))))
    (global.set $right_power (f64.add (global.get $right_power)
      (f64.mul (local.get $weight) (f64.sub (local.get $right) (global.get $right_power))))))

  (func $mix_components (param $source f64) (param $destination f64)
      (param $amount f64) (param $balance f64)
      (result f64 f64)
    (local $fraction f64) (local $feed f64) (local $keep f64) (local $correction f64)
    ;; Smooth the endpoints of the equal-power crossfeed so control ramps stay smooth.
    (local.set $fraction (f64.mul (f64.mul (local.get $amount) (local.get $amount))
      (f64.sub (f64.const 3) (f64.mul (f64.const 2) (local.get $amount)))))
    (local.set $feed (f64.mul (global.get $polarity) (f64.sqrt (local.get $fraction))))
    (local.set $keep (f64.sqrt (f64.max (f64.const 0)
      (f64.sub (f64.const 1) (f64.mul (local.get $feed) (local.get $feed))))))
    ;; The crossfeed adds 2 * feed * mean(M*S) to the pair's power. Twice the
    ;; M/S cross-power divided by total M/S power equals the L/R power balance.
    (local.set $correction (f64.div (f64.const 1) (f64.sqrt (f64.max (f64.const 0.25)
      (f64.add (f64.const 1) (f64.mul (local.get $feed) (local.get $balance)))))))
    (f64.mul (local.get $correction) (f64.mul (local.get $keep) (local.get $source)))
    (f64.mul (local.get $correction)
      (f64.add (local.get $destination) (f64.mul (local.get $feed) (local.get $source)))))

  (func (export "process")
      (param $ptr i32) (param $frames i32) (param $channels i32)
      (param $rate_hz i32) (param $depth i32) (param $kind i32) (result i32)
    (local $stride i32) (local $right_ptr i32) (local $shift i32)
    (local $int_scale f64) (local $left f64) (local $right f64)
    (local $mid f64) (local $side f64) (local $transfer_amount f64)
    (local $balance f64) (local $balance_target f64) (local $balance_step f64)
    (local $polarity_step f64) (local $first_signal i32)
    (if (i32.or (i32.eqz (local.get $frames))
        (i32.or (i32.eqz (local.get $rate_hz)) (i32.eqz (local.get $channels))))
      (then (return (i32.const 0))))
    (if (i32.ne (local.get $rate_hz) (global.get $rate))
      (then
        (global.set $rate (local.get $rate_hz))
        (global.set $left_power (f64.const 0))
        (global.set $right_power (f64.const 0))
        (global.set $polarity (f64.const 1))
        (global.set $polarity_target (f64.const 1))
        (call $settle))
      (else (if (global.get $update_pending) (then (call $start_ramp)))))
    (global.set $update_pending (i32.const 0))
    (local.set $stride (i32.shl (local.get $channels) (i32.const 2)))
    (local.set $shift (i32.sub (i32.const 32) (local.get $depth)))
    (local.set $int_scale (f64.convert_i32_u
      (i32.shl (i32.const 1) (i32.sub (local.get $depth) (i32.const 1)))))

    (if (i32.gt_u (local.get $channels) (i32.const 1))
      (then
        (local.set $first_signal
          (f64.eq (f64.add (global.get $left_power) (global.get $right_power)) (f64.const 0)))
        (local.set $balance (call $power_balance))
        (call $measure_power (local.get $ptr) (local.get $frames) (local.get $stride) (local.get $kind))
        (local.set $balance_target (call $power_balance))
        ;; Change mix polarity only on strong imbalance to avoid a coherent null.
        ;; A dead band keeps small balance changes from repeatedly flipping it.
        (if (f64.lt (local.get $balance_target) (f64.const -0.5))
          (then (global.set $polarity_target (f64.const -1))))
        (if (f64.gt (local.get $balance_target) (f64.const 0.5))
          (then (global.set $polarity_target (f64.const 1))))
        (if (i32.or (local.get $first_signal) (f64.eq (global.get $transfer) (f64.const 0)))
          (then (global.set $polarity (global.get $polarity_target))))
        (if (local.get $first_signal) (then (local.set $balance (local.get $balance_target))))
        (local.set $balance_step (f64.div
          (f64.sub (local.get $balance_target) (local.get $balance))
          (f64.convert_i32_u (local.get $frames))))
        (local.set $polarity_step (f64.div (f64.const 100) (f64.convert_i32_u (local.get $rate_hz))))))

    (block $done
      (loop $frame
        (br_if $done (i32.eqz (local.get $frames)))
        (if (global.get $ramp_left) (then (call $advance_ramp)))
        (local.set $balance (f64.add (local.get $balance) (local.get $balance_step)))
        (local.set $right_ptr (i32.add (local.get $ptr) (i32.const 4)))
        (local.set $transfer_amount (global.get $transfer))
        (if (i32.and (i32.gt_u (local.get $channels) (i32.const 1))
                     (f64.ne (local.get $transfer_amount) (f64.const 0)))
          (then
            (local.set $left (call $load_sample (local.get $ptr) (local.get $kind)))
            (local.set $right (call $load_sample (local.get $right_ptr) (local.get $kind)))
            (global.set $polarity (f64.max
              (f64.sub (global.get $polarity) (local.get $polarity_step))
              (f64.min (f64.add (global.get $polarity) (local.get $polarity_step))
                       (global.get $polarity_target))))
            (local.set $mid (f64.mul (f64.add (local.get $left) (local.get $right)) (f64.const 0.5)))
            (local.set $side (f64.mul (f64.sub (local.get $left) (local.get $right)) (f64.const 0.5)))
            (if (f64.lt (local.get $transfer_amount) (f64.const 0))
              (then
                (call $mix_components (local.get $mid) (local.get $side)
                  (f64.neg (local.get $transfer_amount)) (local.get $balance))
                (local.set $side)
                (local.set $mid))
              (else
                (call $mix_components (local.get $side) (local.get $mid)
                  (local.get $transfer_amount) (local.get $balance))
                (local.set $mid)
                (local.set $side)))
            (call $store_sample (local.get $ptr)
              (f64.mul (f64.add (local.get $mid) (local.get $side)) (global.get $left_gain))
              (local.get $kind) (local.get $shift) (local.get $int_scale))
            (call $store_sample (local.get $right_ptr)
              (f64.mul (f64.sub (local.get $mid) (local.get $side)) (global.get $right_gain))
              (local.get $kind) (local.get $shift) (local.get $int_scale)))
          (else
            (if (f64.ne (global.get $left_gain) (f64.const 1))
              (then (call $store_sample (local.get $ptr)
                (f64.mul (call $load_sample (local.get $ptr) (local.get $kind)) (global.get $left_gain))
                (local.get $kind) (local.get $shift) (local.get $int_scale))))
            (if (i32.and (i32.gt_u (local.get $channels) (i32.const 1))
                         (f64.ne (global.get $right_gain) (f64.const 1)))
              (then (call $store_sample (local.get $right_ptr)
                (f64.mul (call $load_sample (local.get $right_ptr) (local.get $kind)) (global.get $right_gain))
                (local.get $kind) (local.get $shift) (local.get $int_scale))))))
        (local.set $ptr (i32.add (local.get $ptr) (local.get $stride)))
        (local.set $frames (i32.sub (local.get $frames) (i32.const 1)))
        (br $frame)))
    (i32.const 0))
)
