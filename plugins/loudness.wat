(module
  (@custom "bitstream.ui" "{\"name\":\"Variable Loudness\",\"controls\":[{\"label\":\"Strength\",\"unit\":\"dB\",\"min\":0,\"max\":8,\"step\":0.5,\"value\":0},{\"label\":\"Filter\",\"min\":0,\"max\":1,\"step\":1,\"value\":0,\"choices\":[\"Bass only\",\"Bass + treble\"]},{\"label\":\"Makeup gain\",\"unit\":\"dB\",\"min\":0,\"max\":8,\"step\":0.5,\"value\":0},{\"label\":\"Bypass\",\"checkbox\":true,\"min\":0,\"max\":1,\"step\":1,\"value\":0}]}")

  ;; Page 0 is the host PCM buffer. Page 1 holds four f64 filter states per channel.
  (memory (export "memory") 2)
  (global $rate (mut i32) (i32.const 0))
  (global $channels (mut i32) (i32.const 0))
  (global $strength (mut f64) (f64.const 0))
  (global $with_treble (mut i32) (i32.const 0))
  (global $makeup_db (mut f64) (f64.const 0))
  (global $bypass (mut i32) (i32.const 0))
  (global $update_pending (mut i32) (i32.const 0))
  (global $bass_k (mut f64) (f64.const 0))
  (global $treble_k (mut f64) (f64.const 0))
  (global $bass_target (mut f64) (f64.const 0))
  (global $treble_target (mut f64) (f64.const 0))
  (global $makeup_target (mut f64) (f64.const 1))
  (global $bass (mut f64) (f64.const 0))
  (global $treble (mut f64) (f64.const 0))
  (global $makeup (mut f64) (f64.const 1))
  (global $bass_step (mut f64) (f64.const 0))
  (global $treble_step (mut f64) (f64.const 0))
  (global $makeup_step (mut f64) (f64.const 0))
  (global $ramp_left (mut i32) (i32.const 0))

  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 1))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func (export "reset")
    ;; Reinitialize the coefficients and history on the next block.
    (global.set $rate (i32.const 0)))

  (func (export "set_param") (param $index i32) (param $value f32)
    (block $set
      (block $bypass_control
        (block $makeup_control
          (block $filter_control
            (block $strength_control
              (br_table $strength_control $filter_control $makeup_control $bypass_control $set
                (local.get $index)))
            (global.set $strength (f64.promote_f32 (local.get $value)))
            (br $set))
          (global.set $with_treble (f32.eq (local.get $value) (f32.const 1)))
          (br $set))
        (global.set $makeup_db (f64.promote_f32 (local.get $value)))
        (br $set))
      (global.set $bypass (f32.eq (local.get $value) (f32.const 1))))
    (global.set $update_pending (i32.const 1)))

  (func $lowpass_coefficient (param $frequency f64) (param $rate f64) (result f64)
    (local $angle f64) (local $squared f64) (local $sin f64) (local $cos f64)
    ;; Bilinear prewarp. Limit the corner to Fs/4 so the pole stays real and nonnegative.
    (local.set $angle (f64.mul (f64.const 3.141592653589793)
      (f64.min (f64.div (local.get $frequency) (local.get $rate)) (f64.const 0.25))))
    (local.set $squared (f64.mul (local.get $angle) (local.get $angle)))
    ;; Taylor series on [0, pi/4]. k = tan(angle) / (1 + tan(angle)).
    (local.set $sin (f64.add (f64.const 0.008333333333333333)
      (f64.mul (local.get $squared) (f64.const -0.0001984126984126984))))
    (local.set $sin (f64.add (f64.const -0.1666666666666667)
      (f64.mul (local.get $squared) (local.get $sin))))
    (local.set $sin (f64.mul (local.get $angle)
      (f64.add (f64.const 1) (f64.mul (local.get $squared) (local.get $sin)))))
    (local.set $cos (f64.add (f64.const 0.04166666666666667)
      (f64.mul (local.get $squared) (f64.const -0.001388888888888889))))
    (local.set $cos (f64.add (f64.const -0.5) (f64.mul (local.get $squared) (local.get $cos))))
    (local.set $cos (f64.add (f64.const 1) (f64.mul (local.get $squared) (local.get $cos))))
    (f64.min (f64.const 0.5) (f64.div (local.get $sin) (f64.add (local.get $sin) (local.get $cos)))))

  (func $gain_delta (param $db f64) (result f64)
    (local $x f64) (local $series f64)
    ;; Each of the two sections supplies half the shelf gain in dB.
    ;; exp(x) - 1, with x = dB * ln(10) / 40 and |x| <= 0.461.
    (local.set $x (f64.mul (local.get $db) (f64.const 0.05756462732485114)))
    (local.set $series (f64.add (f64.const 0.001388888888888889)
      (f64.mul (local.get $x) (f64.const 0.0001984126984126984))))
    (local.set $series (f64.add (f64.const 0.008333333333333333)
      (f64.mul (local.get $x) (local.get $series))))
    (local.set $series (f64.add (f64.const 0.04166666666666667)
      (f64.mul (local.get $x) (local.get $series))))
    (local.set $series (f64.add (f64.const 0.1666666666666667)
      (f64.mul (local.get $x) (local.get $series))))
    (local.set $series (f64.add (f64.const 0.5) (f64.mul (local.get $x) (local.get $series))))
    (f64.mul (local.get $x) (f64.add (f64.const 1) (f64.mul (local.get $x) (local.get $series)))))

  (func $update_gains (param $new_stream i32)
    (local $bass f64) (local $treble f64) (local $makeup f64) (local $frames f64)
    ;; Ramp to neutral gains in bypass while keeping the user's settings.
    (local.set $makeup (f64.const 1))
    (if (i32.eqz (global.get $bypass))
      (then
        ;; Lower the midrange by Strength to give the relative bass lift digital headroom.
        (local.set $bass (call $gain_delta (f64.neg (global.get $strength))))
        (if (global.get $with_treble)
          (then (local.set $treble (call $gain_delta
            (f64.mul (global.get $strength) (f64.const 0.25))))))
        ;; Square the half-gain multiplier to apply the full makeup gain in dB.
        (local.set $makeup (f64.add (f64.const 1) (call $gain_delta (global.get $makeup_db))))
        (local.set $makeup (f64.mul (local.get $makeup) (local.get $makeup)))))
    (global.set $update_pending (i32.const 0))
    (if (local.get $new_stream)
      (then
        (global.set $bass (local.get $bass))
        (global.set $treble (local.get $treble))
        (global.set $makeup (local.get $makeup))
        (global.set $bass_target (local.get $bass))
        (global.set $treble_target (local.get $treble))
        (global.set $makeup_target (local.get $makeup))
        (global.set $ramp_left (i32.const 0))
        (return)))
    (if (i32.and (f64.eq (local.get $makeup) (global.get $makeup_target))
        (i32.and (f64.eq (local.get $bass) (global.get $bass_target))
                 (f64.eq (local.get $treble) (global.get $treble_target))))
      (then (return)))
    (if (i32.and (f64.eq (global.get $bass) (f64.const 0))
                 (f64.eq (global.get $treble) (f64.const 0)))
      (then (memory.fill (i32.const 65536) (i32.const 0) (i32.const 1024))))
    (global.set $bass_target (local.get $bass))
    (global.set $treble_target (local.get $treble))
    (global.set $makeup_target (local.get $makeup))
    ;; Ramp for 20 ms at the current PCM rate, regardless of block size.
    (local.set $frames (f64.max (f64.const 1) (f64.nearest
      (f64.mul (f64.convert_i32_u (global.get $rate)) (f64.const 0.02)))))
    (global.set $ramp_left (i32.trunc_f64_u (local.get $frames)))
    (global.set $bass_step
      (f64.div (f64.sub (local.get $bass) (global.get $bass)) (local.get $frames)))
    (global.set $treble_step
      (f64.div (f64.sub (local.get $treble) (global.get $treble)) (local.get $frames)))
    (global.set $makeup_step
      (f64.div (f64.sub (local.get $makeup) (global.get $makeup)) (local.get $frames))))

  (func $advance_ramp
    (global.set $ramp_left (i32.sub (global.get $ramp_left) (i32.const 1)))
    (if (global.get $ramp_left)
      (then
        (global.set $bass (f64.add (global.get $bass) (global.get $bass_step)))
        (global.set $treble (f64.add (global.get $treble) (global.get $treble_step)))
        (global.set $makeup (f64.add (global.get $makeup) (global.get $makeup_step))))
      (else
        (global.set $bass (global.get $bass_target))
        (global.set $treble (global.get $treble_target))
        (global.set $makeup (global.get $makeup_target)))))

  (func $shelf_section (param $input f64) (param $state_ptr i32)
      (param $k f64) (param $high_gain_delta f64) (result f64)
    (local $state f64) (local $v f64) (local $low f64)
    ;; A trapezoidal one-pole low-pass and its complementary high-pass.
    ;; Two cascaded sections form each second-order shelf with fixed real poles.
    (local.set $state (f64.load (local.get $state_ptr)))
    (local.set $v (f64.mul (f64.sub (local.get $input) (local.get $state)) (local.get $k)))
    (local.set $low (f64.add (local.get $state) (local.get $v)))
    (f64.store (local.get $state_ptr) (f64.add (local.get $low) (local.get $v)))
    (f64.add (local.get $input)
      (f64.mul (f64.sub (local.get $input) (local.get $low)) (local.get $high_gain_delta))))

  (func (export "process")
      (param $ptr i32) (param $frames i32) (param $channel_count i32)
      (param $sample_rate i32) (param $depth i32) (param $kind i32) (result i32)
    (local $state i32) (local $state_end i32) (local $shift i32) (local $mask i32)
    (local $int_step f64) (local $int_scale f64) (local $sample f64)
    (if (i32.eqz (local.get $sample_rate)) (then (return (i32.const 0))))
    (if (i32.or (i32.ne (local.get $sample_rate) (global.get $rate))
                (i32.ne (local.get $channel_count) (global.get $channels)))
      (then
        (global.set $rate (local.get $sample_rate))
        (global.set $channels (local.get $channel_count))
        (global.set $bass_k
          (call $lowpass_coefficient (f64.const 120) (f64.convert_i32_u (local.get $sample_rate))))
        (global.set $treble_k
          (call $lowpass_coefficient (f64.const 6000) (f64.convert_i32_u (local.get $sample_rate))))
        (memory.fill (i32.const 65536) (i32.const 0) (i32.const 1024))
        (call $update_gains (i32.const 1)))
      (else
        (if (global.get $update_pending) (then (call $update_gains (i32.const 0))))))

    (local.set $state_end (i32.add (i32.const 65536)
      (i32.mul (local.get $channel_count) (i32.const 32))))
    (local.set $shift (i32.sub (i32.const 32) (local.get $depth)))
    (local.set $int_step (f64.convert_i32_u (i32.shl (i32.const 1) (local.get $shift))))
    (local.set $int_scale (f64.div (f64.const 2147483648) (local.get $int_step)))
    (local.set $mask (i32.shl (i32.const -1) (local.get $shift)))

    (block $done
      (loop $frame
        (br_if $done (i32.eqz (local.get $frames)))
        (if (global.get $ramp_left) (then (call $advance_ramp)))
        ;; Once the gains settle at unity, leave every remaining PCM word untouched.
        (br_if $done (i32.and (i32.eqz (global.get $ramp_left))
          (i32.and (f64.eq (global.get $makeup) (f64.const 1))
            (i32.and (f64.eq (global.get $bass) (f64.const 0))
                     (f64.eq (global.get $treble) (f64.const 0))))))
        (local.set $state (i32.const 65536))
        (loop $channel
          (if (local.get $kind)
            (then
              (local.set $sample (f64.promote_f32 (f32.load (local.get $ptr))))
              ;; A nonfinite source sample must not poison the feedback state.
              (if (i32.eqz (f64.lt (f64.abs (local.get $sample)) (f64.const inf)))
                (then (local.set $sample (f64.const 0)))))
            (else
              (local.set $sample (f64.mul (f64.convert_i32_s (i32.load (local.get $ptr)))
                (f64.const 0x1p-31)))))
          (local.set $sample (call $shelf_section (local.get $sample)
            (local.get $state) (global.get $bass_k) (global.get $bass)))
          (local.set $sample (call $shelf_section (local.get $sample)
            (i32.add (local.get $state) (i32.const 8)) (global.get $bass_k) (global.get $bass)))
          ;; Track high-shelf history even in Bass only so a mode switch can ramp in.
          (local.set $sample (call $shelf_section (local.get $sample)
            (i32.add (local.get $state) (i32.const 16)) (global.get $treble_k) (global.get $treble)))
          (local.set $sample (call $shelf_section (local.get $sample)
            (i32.add (local.get $state) (i32.const 24)) (global.get $treble_k) (global.get $treble)))
          (local.set $sample (f64.mul (local.get $sample) (global.get $makeup)))
          (if (local.get $kind)
            (then (f32.store (local.get $ptr) (f32.demote_f64 (local.get $sample))))
            (else
              (i32.store (local.get $ptr) (i32.and (local.get $mask)
                (i32.trunc_sat_f64_s (f64.mul (local.get $int_step)
                  (f64.nearest (f64.mul (local.get $sample) (local.get $int_scale)))))))))
          (local.set $ptr (i32.add (local.get $ptr) (i32.const 4)))
          (local.set $state (i32.add (local.get $state) (i32.const 32)))
          (br_if $channel (i32.lt_u (local.get $state) (local.get $state_end))))
        (local.set $frames (i32.sub (local.get $frames) (i32.const 1)))
        (br $frame)))
    (i32.const 0)))
