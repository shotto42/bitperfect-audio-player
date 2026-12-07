(module
  (@custom "bitstream.ui" "{\"name\":\"True Peak Meter\",\"truePeak\":true,\"meters\":[{\"label\":\"Left\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Right\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Mid\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Side\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Left maximum\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Right maximum\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Mid maximum\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3},{\"label\":\"Side maximum\",\"unit\":\"dBTP\",\"min\":-36,\"max\":3}]}")
  (memory (export "memory") 2)
  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 0))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func (export "peak_histogram_quarter_db_ptr") (result i32) (global.get $histogram))

  (global $histogram i32 (i32.const 65536))  ;; 254 bins of interleaved L/R/M/S u32 counts
  (global $history i32 (i32.const 69600))    ;; 12 f32 stereo frames, duplicated for contiguous reads
  (global $window_peak i32 (i32.const 69792)) ;; Four f64 amplitudes per peak buffer
  (global $block_peak i32 (i32.const 69824))
  (global $meters i32 (i32.const 69856))      ;; Four records: current block dB, maximum dB
  (global $coefficients i32 (i32.const 69888))

  ;; ITU-R BS.1770-5 Annex 2, 48 taps at 4x interpolation gain.
  ;; For each tap, the first group packs phases 0 and 2, and the second
  ;; packs phases 1 and 3. Each coefficient is replicated for stereo.
  (data (i32.const 69888)
    "\00\00\e0\3a\00\00\e0\3a\00\00\9b\bc\00\00\9b\bc"
    "\00\00\34\3c\00\00\34\3c\00\80\07\3d\00\80\07\3d"
    "\00\00\a1\bc\00\00\a1\bc\00\80\6e\bd\00\80\6e\bd"
    "\00\00\08\3d\00\00\08\3d\00\00\d0\3d\00\00\d0\3d"
    "\00\80\73\bd\00\80\73\bd\00\20\4d\be\00\20\4d\be"
    "\00\a0\0c\3e\00\a0\0c\3e\00\a0\47\3f\00\a0\47\3f"
    "\00\e0\78\3f\00\e0\78\3f\00\20\ee\3e\00\20\ee\3e"
    "\00\80\d1\bd\00\80\d1\bd\00\80\2a\be\00\80\2a\be"
    "\00\00\43\3d\00\00\43\3d\00\80\b6\3d\00\80\b6\3d"
    "\00\00\da\bc\00\00\da\bc\00\00\54\bd\00\00\54\bd"
    "\00\00\74\3c\00\00\74\3c\00\00\f0\3c\00\00\f0\3c"
    "\00\00\08\bc\00\00\08\bc\00\00\ef\bc\00\00\ef\bc"
    "\00\00\ef\bc\00\00\ef\bc\00\00\08\bc\00\00\08\bc"
    "\00\00\f0\3c\00\00\f0\3c\00\00\74\3c\00\00\74\3c"
    "\00\00\54\bd\00\00\54\bd\00\00\da\bc\00\00\da\bc"
    "\00\80\b6\3d\00\80\b6\3d\00\00\43\3d\00\00\43\3d"
    "\00\80\2a\be\00\80\2a\be\00\80\d1\bd\00\80\d1\bd"
    "\00\20\ee\3e\00\20\ee\3e\00\e0\78\3f\00\e0\78\3f"
    "\00\a0\47\3f\00\a0\47\3f\00\a0\0c\3e\00\a0\0c\3e"
    "\00\20\4d\be\00\20\4d\be\00\80\73\bd\00\80\73\bd"
    "\00\00\d0\3d\00\00\d0\3d\00\00\08\3d\00\00\08\3d"
    "\00\80\6e\bd\00\80\6e\bd\00\00\a1\bc\00\00\a1\bc"
    "\00\80\07\3d\00\80\07\3d\00\00\34\3c\00\00\34\3c"
    "\00\00\9b\bc\00\00\9b\bc\00\00\e0\3a\00\00\e0\3a")

  (global $rate (mut i32) (i32.const 0))
  (global $channels (mut i32) (i32.const 0))
  (global $depth (mut i32) (i32.const 0))
  (global $kind (mut i32) (i32.const 0))
  (global $phase_pairs (mut i32) (i32.const 0))
  (global $position (mut i32) (i32.const 0))
  (global $warmup (mut i32) (i32.const 6))
  (global $window_phase (mut i32) (i32.const 0))
  (global $window_frames (mut i32) (i32.const 0))
  (global $block_frames (mut i32) (i32.const 0))
  (global $block_ready (mut i32) (i32.const 0))
  (global $ready (mut i32) (i32.const 0))

  (func $reset (export "reset")
    (memory.fill (global.get $histogram) (i32.const 0)
      (i32.sub (global.get $coefficients) (global.get $histogram)))
    (global.set $rate (i32.const 0))
    (global.set $position (i32.const 0))
    (global.set $warmup (i32.const 6))
    (global.set $window_phase (i32.const 0))
    (global.set $window_frames (i32.const 0))
    (global.set $block_frames (i32.const 0))
    (global.set $block_ready (i32.const 0))
    (global.set $ready (i32.const 0)))

  (func $sample (param $ptr i32) (result f64)
    (local $float f32)
    (if (global.get $kind)
      (then
        (local.set $float (f32.load (local.get $ptr)))
        (if (f32.le (f32.abs (local.get $float)) (f32.const 0x1.fffffep127))
          (then (return (f64.promote_f32 (local.get $float)))))
        (return (f64.const 0))))
    (f64.mul (f64.convert_i32_s (i32.load (local.get $ptr))) (f64.const 0x1p-31)))

  ;; 20 log10 using the binary exponent and ln(m) = 2 atanh((m - 1) / (m + 1)).
  ;; The mantissa m is in [1, 2), giving a rapidly convergent series.
  (func $decibels (param $peak f64) (result f64)
    (local $bits i64) (local $exponent i32) (local $mantissa f64)
    (local $x f64) (local $square f64) (local $poly f64)
    (if (f64.le (local.get $peak) (f64.const 1e-10)) (then (return (f64.const -200))))
    (local.set $bits (i64.reinterpret_f64 (local.get $peak)))
    (local.set $exponent (i32.sub
      (i32.wrap_i64 (i64.shr_u (local.get $bits) (i64.const 52))) (i32.const 1023)))
    (local.set $mantissa (f64.reinterpret_i64
      (i64.or (i64.and (local.get $bits) (i64.const 0x000fffffffffffff)) (i64.const 0x3ff0000000000000))))
    (local.set $x (f64.div (f64.sub (local.get $mantissa) (f64.const 1))
      (f64.add (local.get $mantissa) (f64.const 1))))
    (local.set $square (f64.mul (local.get $x) (local.get $x)))
    (local.set $poly (f64.const 0.07692307692307692))
    (local.set $poly (f64.add (f64.const 0.09090909090909091) (f64.mul (local.get $square) (local.get $poly))))
    (local.set $poly (f64.add (f64.const 0.11111111111111111) (f64.mul (local.get $square) (local.get $poly))))
    (local.set $poly (f64.add (f64.const 0.14285714285714285) (f64.mul (local.get $square) (local.get $poly))))
    (local.set $poly (f64.add (f64.const 0.2) (f64.mul (local.get $square) (local.get $poly))))
    (local.set $poly (f64.add (f64.const 0.33333333333333333) (f64.mul (local.get $square) (local.get $poly))))
    (local.set $poly (f64.add (f64.const 1) (f64.mul (local.get $square) (local.get $poly))))
    (f64.add (f64.mul (f64.convert_i32_s (local.get $exponent)) (f64.const 6.020599913279624))
      (f64.mul (f64.mul (local.get $x) (local.get $poly)) (f64.const 17.371779276130073))))

  (func $commit_window
    (local $channel i32) (local $bin i32) (local $address i32) (local $count i32) (local $peak_ptr i32)
    (loop $next
      (local.set $peak_ptr (i32.add (global.get $window_peak)
        (i32.shl (local.get $channel) (i32.const 3))))
      ;; Quarter-dB bins, plus underflow below -60 and overflow at +3 and above.
      (local.set $bin (i32.trunc_f64_s (f64.min (f64.const 253) (f64.max (f64.const 0)
        (f64.add (f64.floor (f64.mul (call $decibels (f64.load (local.get $peak_ptr)))
          (f64.const 4))) (f64.const 241))))))
      (local.set $address (i32.add (global.get $histogram)
        (i32.shl (i32.add (i32.shl (local.get $bin) (i32.const 2)) (local.get $channel)) (i32.const 2))))
      (local.set $count (i32.load (local.get $address)))
      (if (i32.ne (local.get $count) (i32.const -1))
        (then (i32.store (local.get $address) (i32.add (local.get $count) (i32.const 1)))))
      (f64.store (local.get $peak_ptr) (f64.const 0))
      (local.set $channel (i32.add (local.get $channel) (i32.const 1)))
      (br_if $next (i32.lt_u (local.get $channel) (i32.const 4))))
    (global.set $window_frames (i32.const 0)))

  (func $update_meters
    (local $channel i32) (local $address i32) (local $peak f32) (local $peak_ptr i32)
    (if (i32.eqz (global.get $block_frames)) (then (return)))
    (loop $next
      (local.set $address (i32.add (global.get $meters) (i32.shl (local.get $channel) (i32.const 3))))
      (local.set $peak_ptr (i32.add (global.get $block_peak) (i32.shl (local.get $channel) (i32.const 3))))
      (local.set $peak (f32.demote_f64 (call $decibels (f64.load (local.get $peak_ptr)))))
      (f32.store (local.get $address) (local.get $peak))
      (f32.store offset=4 (local.get $address)
        (if (result f32) (global.get $ready)
          (then (f32.max (f32.load offset=4 (local.get $address)) (local.get $peak)))
          (else (local.get $peak))))
      (f64.store (local.get $peak_ptr) (f64.const 0))
      (local.set $channel (i32.add (local.get $channel) (i32.const 1)))
      (br_if $next (i32.lt_u (local.get $channel) (i32.const 4))))
    (global.set $ready (i32.const 1))
    (global.set $block_ready (i32.const 1))
    (global.set $block_frames (i32.const 0)))

  (func (export "meter") (param $index i32) (result f32)
    (if (i32.eqz (select (global.get $block_ready) (global.get $ready)
        (i32.lt_u (local.get $index) (i32.const 4)))) (then (return (f32.const nan))))
    (f32.load (i32.add (global.get $meters)
      (i32.add (i32.shl (i32.and (local.get $index) (i32.const 3)) (i32.const 3))
        (i32.and (local.get $index) (i32.const 4))))))

  (func $accumulate (param $offset i32) (param $peak f64)
    (local $block i32) (local $window i32)
    (local.set $block (i32.add (global.get $block_peak) (local.get $offset)))
    (local.set $window (i32.add (global.get $window_peak) (local.get $offset)))
    (f64.store (local.get $block) (f64.max (f64.load (local.get $block)) (local.get $peak)))
    (f64.store (local.get $window) (f64.max (f64.load (local.get $window)) (local.get $peak))))

  (func $fir (param $frame i32) (param $coefficient i32) (result v128)
    (local $sum v128)
    ;; Each vector carries L/R for two phases, with taps laid out newest first.
    ;; Fixed offsets avoid a branch at each tap.
    (local.set $frame (i32.sub (local.get $frame) (i32.const 88)))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=0 (local.get $coefficient)) (v128.load64_splat offset=88 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=16 (local.get $coefficient)) (v128.load64_splat offset=80 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=32 (local.get $coefficient)) (v128.load64_splat offset=72 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=48 (local.get $coefficient)) (v128.load64_splat offset=64 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=64 (local.get $coefficient)) (v128.load64_splat offset=56 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=80 (local.get $coefficient)) (v128.load64_splat offset=48 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=96 (local.get $coefficient)) (v128.load64_splat offset=40 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=112 (local.get $coefficient)) (v128.load64_splat offset=32 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=128 (local.get $coefficient)) (v128.load64_splat offset=24 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=144 (local.get $coefficient)) (v128.load64_splat offset=16 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=160 (local.get $coefficient)) (v128.load64_splat offset=8 (local.get $frame)))))
    (local.set $sum (f32x4.add (local.get $sum) (f32x4.mul
      (v128.load offset=176 (local.get $coefficient)) (v128.load64_splat offset=0 (local.get $frame)))))
    (local.get $sum))

  (func $magnitudes (param $pair v128) (result v128)
    (local $swapped v128) (local $mid_side v128)
    (local.set $swapped (i8x16.shuffle 4 5 6 7 0 1 2 3 12 13 14 15 8 9 10 11
      (local.get $pair) (local.get $pair)))
    ;; L+R and R-L of each phase. Apply the 1/2 gain after rectifying.
    (local.set $mid_side (f32x4.add (local.get $pair)
      (f32x4.mul (local.get $swapped) (v128.const f32x4 1 -1 1 -1))))
    (f32x4.max
      (f32x4.abs (i8x16.shuffle 0 1 2 3 4 5 6 7 16 17 18 19 20 21 22 23
        (local.get $pair) (local.get $mid_side)))
      (f32x4.abs (i8x16.shuffle 8 9 10 11 12 13 14 15 24 25 26 27 28 29 30 31
        (local.get $pair) (local.get $mid_side)))))

  (func $measure (param $left f64) (param $right f64)
    (local $pos i32) (local $newest i32) (local $frame v128) (local $peaks v128)
    ;; Three bits of calculation headroom keep interpolation and sums finite
    ;; even when the float samples are at the limits of their representation.
    (local.set $frame (f32x4.replace_lane 1
      (f32x4.splat (f32.demote_f64 (f64.mul (local.get $left) (f64.const 0.125))))
      (f32.demote_f64 (f64.mul (local.get $right) (f64.const 0.125)))))
    (local.set $frame (i8x16.shuffle 0 1 2 3 4 5 6 7 0 1 2 3 4 5 6 7
      (local.get $frame) (local.get $frame)))
    (if (global.get $phase_pairs)
      (then
        (local.set $pos (i32.add (global.get $history) (i32.shl (global.get $position) (i32.const 3))))
        (local.set $newest (i32.add (local.get $pos) (i32.const 96)))
        (v128.store64_lane 0 (local.get $pos) (local.get $frame))
        (v128.store64_lane 0 (local.get $newest) (local.get $frame))
        (global.set $position (i32.rem_u (i32.add (global.get $position) (i32.const 1)) (i32.const 12)))
        (if (global.get $warmup)
          (then
            (global.set $warmup (i32.sub (global.get $warmup) (i32.const 1)))
            (return)))
        ;; Include the original sample at the delayed interval's start.
        (local.set $frame (v128.load64_splat (i32.sub (local.get $newest) (i32.const 48))))
        (local.set $peaks (call $magnitudes (call $fir (local.get $newest) (global.get $coefficients))))
        (if (i32.eq (global.get $phase_pairs) (i32.const 2))
          (then
            (local.set $peaks (f32x4.max (local.get $peaks)
              (call $magnitudes (call $fir (local.get $newest)
                (i32.add (global.get $coefficients) (i32.const 192))))))))))
    (local.set $peaks (f32x4.max (local.get $peaks) (call $magnitudes (local.get $frame))))
    (call $accumulate (i32.const 0) (f64.mul (f64.promote_f32 (f32x4.extract_lane 0 (local.get $peaks))) (f64.const 8)))
    (call $accumulate (i32.const 8) (f64.mul (f64.promote_f32 (f32x4.extract_lane 1 (local.get $peaks))) (f64.const 8)))
    (call $accumulate (i32.const 16) (f64.mul (f64.promote_f32 (f32x4.extract_lane 2 (local.get $peaks))) (f64.const 4)))
    (call $accumulate (i32.const 24) (f64.mul (f64.promote_f32 (f32x4.extract_lane 3 (local.get $peaks))) (f64.const 4)))
    (global.set $block_frames (i32.add (global.get $block_frames) (i32.const 1)))
    (global.set $window_frames (i32.add (global.get $window_frames) (i32.const 1)))
    ;; 40 windows per second. Carry the remainder at rates with fractional window sizes.
    (global.set $window_phase (i32.add (global.get $window_phase) (i32.const 40)))
    (if (i32.ge_u (global.get $window_phase) (global.get $rate))
      (then
        (global.set $window_phase (i32.sub (global.get $window_phase) (global.get $rate)))
        (call $commit_window))))

  (func (export "process")
    (param $ptr i32) (param $frames i32) (param $channels_in i32)
    (param $rate_in i32) (param $depth_in i32) (param $kind_in i32) (result i32)
    (local $stride i32) (local $end i32) (local $left f64) (local $right f64)
    (global.set $block_ready (i32.const 0))
    (if (i32.or (i32.eqz (local.get $rate_in)) (i32.eqz (local.get $frames)))
      (then (return (i32.const 0))))
    (if (i32.or (i32.or (i32.ne (local.get $rate_in) (global.get $rate))
                       (i32.ne (local.get $channels_in) (global.get $channels)))
                (i32.or (i32.ne (local.get $depth_in) (global.get $depth))
                       (i32.ne (local.get $kind_in) (global.get $kind))))
      (then
        (call $reset)
        (global.set $rate (local.get $rate_in))
        (global.set $channels (local.get $channels_in))
        (global.set $depth (local.get $depth_in))
        (global.set $kind (local.get $kind_in))
        (global.set $phase_pairs (select (i32.const 2)
          (select (i32.const 1) (i32.const 0) (i32.le_u (local.get $rate_in) (i32.const 96000)))
          (i32.le_u (local.get $rate_in) (i32.const 48000))))))
    (local.set $stride (i32.shl (local.get $channels_in) (i32.const 2)))
    (local.set $end (i32.add (local.get $ptr) (i32.mul (local.get $frames) (local.get $stride))))
    (loop $frame
      (local.set $left (call $sample (local.get $ptr)))
      (local.set $right (local.get $left))
      (if (i32.gt_u (local.get $channels_in) (i32.const 1))
        (then (local.set $right (call $sample (i32.add (local.get $ptr) (i32.const 4))))))
      (call $measure (local.get $left) (local.get $right))
      (local.set $ptr (i32.add (local.get $ptr) (local.get $stride)))
      (br_if $frame (i32.lt_u (local.get $ptr) (local.get $end))))
    (call $update_meters)
    (i32.const 0))

  (func (export "finish")
    (local $remaining i32)
    (global.set $block_ready (i32.const 0))
    (if (i32.eqz (global.get $rate)) (then (return)))
    (if (global.get $phase_pairs)
      (then
        ;; Zero-extend the filter without counting frames beyond the track.
        (local.set $remaining (i32.const 6))
        (loop $tail
          (call $measure (f64.const 0) (f64.const 0))
          (local.set $remaining (i32.sub (local.get $remaining) (i32.const 1)))
          (br_if $tail (local.get $remaining)))))
    (call $update_meters)
    (if (global.get $window_frames) (then (call $commit_window)))
    (global.set $rate (i32.const 0))))
