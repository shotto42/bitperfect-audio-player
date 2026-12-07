(module
  (@custom "bitstream.ui" "{\"name\":\"FFT\",\"spectrum\":true,\"controls\":[{\"label\":\"FFT mode\",\"choices\":[\"Live\",\"Measurement\"],\"min\":0,\"max\":1,\"step\":1,\"value\":0}]}")

  ;; Reserve 64 KiB for PCM, then room for 4096 f32 bins per spectrum.
  ;; The ring and FFT workspace each hold 8192 pairs of f64 values.
  (memory (export "memory") 8)
  (global $bins i32 (i32.const 65536))
  (global $channels i32 (i32.const 81920))
  (global $ring i32 (i32.const 114688))
  (global $work i32 (i32.const 245760))
  (global $roots i32 (i32.const 376832))
  (global $weights i32 (i32.const 442368))
  (global $next (mut i32) (i32.const 0))
  (global $count (mut i32) (i32.const 0))
  (global $initialized (mut i32) (i32.const 0))
  (global $size (mut i32) (i32.const 2048))
  (global $window_size (mut i32) (i32.const 0))
  (global $window_sum (mut f64) (f64.const 0))

  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 0))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func (export "spectrum_ptr") (result i32) (global.get $bins))
  (func (export "spectrum_channels_ptr") (result i32) (global.get $channels))
  (func (export "spectrum_max_bins") (result i32) (i32.const 4096))

  (func (export "set_param") (param $index i32) (param $value f32)
    (if (i32.eqz (local.get $index))
      (then (global.set $size
        (select (i32.const 8192) (i32.const 2048) (f32.eq (local.get $value) (f32.const 1)))))))

  (func (export "reset")
    (global.set $next (i32.const 0))
    (global.set $count (i32.const 0)))

  (func $sample (param $ptr i32) (param $kind i32) (result f64)
    (local $float f32)
    (if (result f64) (local.get $kind)
      (then
        (local.set $float (f32.load (local.get $ptr)))
        (if (result f64) (f32.le (f32.abs (local.get $float)) (f32.const 0x1.fffffep127))
          (then (f64.promote_f32 (local.get $float)))
          (else (f64.const 0))))
      (else
        (f64.mul (f64.convert_i32_s (i32.load (local.get $ptr))) (f64.const 0x1p-31)))))

  (func $pair (param $base i32) (param $index i32) (result i32)
    (i32.add (local.get $base) (i32.shl (local.get $index) (i32.const 4))))

  (func (export "process")
    (param $ptr i32) (param $frames i32) (param $channels i32)
    (param $rate i32) (param $depth i32) (param $kind i32) (result i32)
    (local $stride i32) (local $target i32) (local $right_offset i32)
    (local $next_index i32)
    (if (i32.eqz (local.get $frames)) (then (return (i32.const 0))))
    (local.set $stride (i32.shl (local.get $channels) (i32.const 2)))
    (local.set $right_offset (select (i32.const 4) (i32.const 0) (i32.gt_u (local.get $channels) (i32.const 1))))
    (global.set $count (i32.add (global.get $count) (local.get $frames)))
    (if (i32.gt_u (global.get $count) (i32.const 8192))
      (then (global.set $count (i32.const 8192))))
    (local.set $next_index (global.get $next))
    (loop $read
      (local.set $target (call $pair (global.get $ring) (local.get $next_index)))
      (f64.store (local.get $target) (call $sample (local.get $ptr) (local.get $kind)))
      (f64.store offset=8 (local.get $target)
        (call $sample (i32.add (local.get $ptr) (local.get $right_offset)) (local.get $kind)))
      (local.set $next_index (i32.and (i32.add (local.get $next_index) (i32.const 1)) (i32.const 8191)))
      (local.set $ptr (i32.add (local.get $ptr) (local.get $stride)))
      (local.set $frames (i32.sub (local.get $frames) (i32.const 1)))
      (br_if $read (local.get $frames)))
    (global.set $next (local.get $next_index))
    (i32.const 0))

  (func $initialize_roots
    (local $index i32) (local $ptr i32)
    (local $real f64) (local $imag f64) (local $next_real f64)
    (local $step_real f64) (local $step_imag f64)
    ;; Rotate by -2π/8192 for each forward FFT twiddle.
    (local.set $step_real (f64.const 0.9999997058628822))
    (local.set $step_imag (f64.const -0.0007669903187427045))
    (local.set $real (f64.const 1))
    (loop $root
      (local.set $ptr (call $pair (global.get $roots) (local.get $index)))
      (f64.store (local.get $ptr) (local.get $real))
      (f64.store offset=8 (local.get $ptr) (local.get $imag))
      (local.set $next_real
        (f64.sub (f64.mul (local.get $real) (local.get $step_real))
                 (f64.mul (local.get $imag) (local.get $step_imag))))
      (local.set $imag
        (f64.add (f64.mul (local.get $real) (local.get $step_imag))
                 (f64.mul (local.get $imag) (local.get $step_real))))
      (local.set $real (local.get $next_real))
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (br_if $root (i32.lt_u (local.get $index) (i32.const 4096))))
    (global.set $initialized (i32.const 1)))

  (func $cosine (param $index i32) (result f64)
    (local $cos f64)
    (local.set $cos (f64.load (call $pair (global.get $roots)
      (i32.and (local.get $index) (i32.const 4095)))))
    (select (f64.neg (local.get $cos)) (local.get $cos)
      (i32.and (local.get $index) (i32.const 4096))))

  (func $weight_ptr (param $index i32) (result i32)
    (i32.add (global.get $weights) (i32.shl (local.get $index) (i32.const 3))))

  (func $initialize_window (param $size i32)
    (local $index i32) (local $weight f64) (local $sum f64)
    (loop $coefficient
      (local.set $weight
        (if (result f64) (i32.eq (local.get $size) (i32.const 8192))
          (then
            ;; Periodic four-term Blackman–Harris window.
            (f64.sub
              (f64.add
                (f64.sub (f64.const 0.35875)
                  (f64.mul (f64.const 0.48829) (call $cosine (local.get $index))))
                (f64.mul (f64.const 0.14128)
                  (call $cosine (i32.mul (local.get $index) (i32.const 2)))))
              (f64.mul (f64.const 0.01168)
                (call $cosine (i32.mul (local.get $index) (i32.const 3))))))
          (else
            ;; Periodic Hann window, using every fourth cosine.
            (f64.mul (f64.const 0.5)
              (f64.sub (f64.const 1)
                (call $cosine (i32.shl (local.get $index) (i32.const 2))))))))
      (f64.store (call $weight_ptr (local.get $index)) (local.get $weight))
      (local.set $sum (f64.add (local.get $sum) (local.get $weight)))
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (br_if $coefficient (i32.lt_u (local.get $index) (local.get $size))))
    (global.set $window_sum (local.get $sum))
    (global.set $window_size (local.get $size)))

  (func $reverse_index (param $n i32) (param $shift i32) (result i32)
    ;; Reverse sixteen bits and extract the 11 or 13 FFT index bits.
    (local.set $n (i32.or
      (i32.shl (i32.and (local.get $n) (i32.const 0x5555)) (i32.const 1))
      (i32.and (i32.shr_u (local.get $n) (i32.const 1)) (i32.const 0x5555))))
    (local.set $n (i32.or
      (i32.shl (i32.and (local.get $n) (i32.const 0x3333)) (i32.const 2))
      (i32.and (i32.shr_u (local.get $n) (i32.const 2)) (i32.const 0x3333))))
    (local.set $n (i32.or
      (i32.shl (i32.and (local.get $n) (i32.const 0x0f0f)) (i32.const 4))
      (i32.and (i32.shr_u (local.get $n) (i32.const 4)) (i32.const 0x0f0f))))
    (i32.shr_u
      (i32.or (i32.shl (i32.and (local.get $n) (i32.const 255)) (i32.const 8))
              (i32.shr_u (local.get $n) (i32.const 8)))
      (local.get $shift)))

  (func $prepare_input (param $size i32)
    (local $index i32) (local $input i32) (local $target i32) (local $start i32)
    (local $shift i32) (local $reference_left f64) (local $reference_right f64)
    (local $mean_left f64) (local $mean_right f64) (local $weight f64)
    (local.set $start (i32.sub (global.get $next) (local.get $size)))
    (local.set $shift (select (i32.const 3) (i32.const 5) (i32.eq (local.get $size) (i32.const 8192))))
    (local.set $input (call $pair (global.get $ring) (i32.and (local.get $start) (i32.const 8191))))
    (local.set $reference_left (f64.load (local.get $input)))
    (local.set $reference_right (f64.load offset=8 (local.get $input)))

    ;; Subtract the window-weighted mean to avoid a spurious near-DC peak
    ;; from removing the plain mean of a fractional-cycle signal.
    ;; Center the calculation at the first sample for exact silence on constant input.
    (loop $sum
      (local.set $input (call $pair (global.get $ring)
        (i32.and (i32.add (local.get $start) (local.get $index)) (i32.const 8191))))
      (local.set $weight (f64.load (call $weight_ptr (local.get $index))))
      (local.set $mean_left (f64.add (local.get $mean_left) (f64.mul (local.get $weight)
        (f64.sub (f64.load (local.get $input)) (local.get $reference_left)))))
      (local.set $mean_right (f64.add (local.get $mean_right) (f64.mul (local.get $weight)
        (f64.sub (f64.load offset=8 (local.get $input)) (local.get $reference_right)))))
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (br_if $sum (i32.lt_u (local.get $index) (local.get $size))))
    (local.set $mean_left (f64.div (local.get $mean_left) (global.get $window_sum)))
    (local.set $mean_right (f64.div (local.get $mean_right) (global.get $window_sum)))

    (local.set $index (i32.const 0))
    (loop $window_samples
      (local.set $input (call $pair (global.get $ring)
        (i32.and (i32.add (local.get $start) (local.get $index)) (i32.const 8191))))
      (local.set $target (call $pair (global.get $work)
        (call $reverse_index (local.get $index) (local.get $shift))))
      (local.set $weight (f64.load (call $weight_ptr (local.get $index))))
      ;; Pack the left and right real signals into one complex transform.
      (f64.store (local.get $target) (f64.mul (local.get $weight)
        (f64.sub (f64.sub (f64.load (local.get $input)) (local.get $reference_left)) (local.get $mean_left))))
      (f64.store offset=8 (local.get $target) (f64.mul (local.get $weight)
        (f64.sub (f64.sub (f64.load offset=8 (local.get $input)) (local.get $reference_right)) (local.get $mean_right))))
      (local.set $index (i32.add (local.get $index) (i32.const 1)))
      (br_if $window_samples (i32.lt_u (local.get $index) (local.get $size)))))

  (func $transform (param $size i32)
    (local $half i32) (local $span i32) (local $step i32)
    (local $group i32) (local $offset i32) (local $twiddle i32)
    (local $a i32) (local $b i32) (local $root i32)
    (local $ar f64) (local $ai f64) (local $br f64) (local $bi f64)
    (local $wr f64) (local $wi f64) (local $tr f64) (local $ti f64)
    (local.set $half (i32.const 1))
    (local.set $step (i32.const 4096))
    (loop $stage
      (local.set $span (i32.shl (local.get $half) (i32.const 1)))
      (local.set $group (i32.const 0))
      (loop $group_loop
        (local.set $offset (i32.const 0))
        (local.set $twiddle (i32.const 0))
        (loop $butterfly
          (local.set $a (call $pair (global.get $work) (i32.add (local.get $group) (local.get $offset))))
          (local.set $b (call $pair (local.get $a) (local.get $half)))
          (local.set $root (call $pair (global.get $roots) (local.get $twiddle)))
          (local.set $ar (f64.load (local.get $a)))
          (local.set $ai (f64.load offset=8 (local.get $a)))
          (local.set $br (f64.load (local.get $b)))
          (local.set $bi (f64.load offset=8 (local.get $b)))
          (local.set $wr (f64.load (local.get $root)))
          (local.set $wi (f64.load offset=8 (local.get $root)))
          (local.set $tr (f64.sub (f64.mul (local.get $br) (local.get $wr)) (f64.mul (local.get $bi) (local.get $wi))))
          (local.set $ti (f64.add (f64.mul (local.get $br) (local.get $wi)) (f64.mul (local.get $bi) (local.get $wr))))
          (f64.store (local.get $a) (f64.add (local.get $ar) (local.get $tr)))
          (f64.store offset=8 (local.get $a) (f64.add (local.get $ai) (local.get $ti)))
          (f64.store (local.get $b) (f64.sub (local.get $ar) (local.get $tr)))
          (f64.store offset=8 (local.get $b) (f64.sub (local.get $ai) (local.get $ti)))
          (local.set $twiddle (i32.add (local.get $twiddle) (local.get $step)))
          (local.set $offset (i32.add (local.get $offset) (i32.const 1)))
          (br_if $butterfly (i32.lt_u (local.get $offset) (local.get $half))))
        (local.set $group (i32.add (local.get $group) (local.get $span)))
        (br_if $group_loop (i32.lt_u (local.get $group) (local.get $size))))
      (local.set $half (local.get $span))
      (local.set $step (i32.shr_u (local.get $step) (i32.const 1)))
      (br_if $stage (i32.lt_u (local.get $half) (local.get $size)))))

  (func $power (param $real f64) (param $imag f64) (result f64)
    (f64.add (f64.mul (local.get $real) (local.get $real))
             (f64.mul (local.get $imag) (local.get $imag))))

  (func $amplitude (param $power f64) (param $scale f64) (result f32)
    (f32.demote_f64 (f64.min
      (f64.mul (f64.sqrt (local.get $power)) (local.get $scale))
      (f64.const 0x1.fffffep127))))

  (func $write_bin (param $bin i32) (param $size i32) (param $scale f64)
    (local $positive i32) (local $negative i32) (local $offset i32)
    (local $ar f64) (local $ai f64) (local $br f64) (local $bi f64)
    (local $left f64) (local $right f64) (local $channel_output i32)
    (local.set $positive (call $pair (global.get $work) (local.get $bin)))
    (local.set $negative (call $pair (global.get $work) (i32.sub (local.get $size) (local.get $bin))))
    (local.set $ar (f64.load (local.get $positive)))
    (local.set $ai (f64.load offset=8 (local.get $positive)))
    (local.set $br (f64.load (local.get $negative)))
    (local.set $bi (f64.load offset=8 (local.get $negative)))
    ;; Recover twice each channel's complex FFT coefficient from the packed
    ;; transform. The scale accounts for this factor and the window sum.
    (local.set $left (call $power (f64.add (local.get $ar) (local.get $br))
                                 (f64.sub (local.get $ai) (local.get $bi))))
    (local.set $right (call $power (f64.add (local.get $ai) (local.get $bi))
                                  (f64.sub (local.get $br) (local.get $ar))))
    (local.set $offset (i32.shl (i32.sub (local.get $bin) (i32.const 1)) (i32.const 2)))
    (local.set $channel_output (i32.add (global.get $channels) (local.get $offset)))
    (f32.store (local.get $channel_output) (call $amplitude (local.get $left) (local.get $scale)))
    (f32.store (i32.add (local.get $channel_output) (i32.shl (local.get $size) (i32.const 1)))
      (call $amplitude (local.get $right) (local.get $scale)))
    (f32.store (i32.add (global.get $bins) (local.get $offset))
      (call $amplitude
        (f64.mul (f64.add (local.get $left) (local.get $right)) (f64.const 0.5))
        (local.get $scale))))

  (func (export "spectrum") (result i32)
    (local $bin i32) (local $size i32) (local $nyquist i32) (local $scale f64)
    (local.set $size (global.get $size))
    (if (i32.lt_u (global.get $count) (local.get $size)) (then (return (i32.const 0))))
    (if (i32.eqz (global.get $initialized)) (then (call $initialize_roots)))
    (if (i32.ne (global.get $window_size) (local.get $size))
      (then (call $initialize_window (local.get $size))))
    (call $prepare_input (local.get $size))
    (call $transform (local.get $size))

    (local.set $nyquist (i32.shr_u (local.get $size) (i32.const 1)))
    (local.set $scale (f64.div (f64.const 1) (global.get $window_sum)))
    (local.set $bin (i32.const 1))
    (loop $amplitudes
      (call $write_bin (local.get $bin) (local.get $size) (local.get $scale))
      (local.set $bin (i32.add (local.get $bin) (i32.const 1)))
      (br_if $amplitudes (i32.lt_u (local.get $bin) (local.get $nyquist))))

    ;; Nyquist is its own conjugate and has no one-sided doubling.
    (call $write_bin (local.get $nyquist) (local.get $size) (f64.mul (local.get $scale) (f64.const 0.5)))
    (select (i32.const 1) (local.get $nyquist) (i32.eq (local.get $nyquist) (i32.const 1024)))))
