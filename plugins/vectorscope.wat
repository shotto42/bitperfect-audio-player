(module
  (@custom "bitstream.ui"
    "{\"name\":\"Vectorscope\",\"scope\":true,\"meters\":["
    "{\"label\":\"Correlation\",\"min\":-1,\"max\":1},"
    "{\"label\":\"Balance\",\"min\":-1,\"max\":1}]}")

  ;; PCM occupies the first page. The trace starts on the second page.
  (memory (export "memory") 2)
  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 0))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func $scope_ptr (export "scope_ptr") (result i32) (i32.const 65536))

  (global $left_power (mut f64) (f64.const 0))
  (global $right_power (mut f64) (f64.const 0))
  (global $cross_power (mut f64) (f64.const 0))

  (func (export "reset")
    (global.set $left_power (f64.const 0))
    (global.set $right_power (f64.const 0))
    (global.set $cross_power (f64.const 0)))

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

  (func $smooth (param $previous f64) (param $sum f64) (param $frames f64)
    (param $amount f64) (result f64)
    (f64.add (local.get $previous)
      (f64.mul (local.get $amount)
        (f64.sub (f64.div (local.get $sum) (local.get $frames)) (local.get $previous)))))

  (func (export "process")
    (param $ptr i32) (param $frames i32) (param $channels i32)
    (param $rate i32) (param $depth i32) (param $kind i32) (result i32)
    (local $stride i32) (local $left_to_read i32) (local $trace i32)
    (local $left f64) (local $right f64)
    (local $ll f64) (local $rr f64) (local $lr f64)
    (local $count f64) (local $amount f64)
    (if (i32.eqz (local.get $frames)) (then (return (i32.const 0))))
    (local.set $stride (i32.shl (local.get $channels) (i32.const 2)))
    (local.set $left_to_read (local.get $frames))
    (local.set $trace (call $scope_ptr))

    (loop $read
      (local.set $left (call $sample (local.get $ptr) (local.get $kind)))
      (local.set $right
        (if (result f64) (i32.eq (local.get $channels) (i32.const 1))
          (then (local.get $left))
          (else (call $sample (i32.add (local.get $ptr) (i32.const 4)) (local.get $kind)))))
      (local.set $ll (f64.add (local.get $ll) (f64.mul (local.get $left) (local.get $left))))
      (local.set $rr (f64.add (local.get $rr) (f64.mul (local.get $right) (local.get $right))))
      (local.set $lr (f64.add (local.get $lr) (f64.mul (local.get $left) (local.get $right))))

      ;; The horizontal axis is Side and the vertical axis is Mid.
      (f32.store (local.get $trace)
        (f32.demote_f64 (f64.mul (f64.sub (local.get $right) (local.get $left)) (f64.const 0.5))))
      (f32.store offset=4 (local.get $trace)
        (f32.demote_f64 (f64.mul (f64.add (local.get $right) (local.get $left)) (f64.const 0.5))))
      (local.set $ptr (i32.add (local.get $ptr) (local.get $stride)))
      (local.set $trace (i32.add (local.get $trace) (i32.const 8)))
      (local.set $left_to_read (i32.sub (local.get $left_to_read) (i32.const 1)))
      (br_if $read (local.get $left_to_read)))

    ;; Approximate a 300 ms time constant with one update per PCM block.
    (local.set $count (f64.convert_i32_u (local.get $frames)))
    (local.set $amount
      (f64.div (local.get $count)
        (f64.add (local.get $count) (f64.mul (f64.const 0.3) (f64.convert_i32_u (local.get $rate))))))
    (global.set $left_power (call $smooth (global.get $left_power) (local.get $ll) (local.get $count) (local.get $amount)))
    (global.set $right_power (call $smooth (global.get $right_power) (local.get $rr) (local.get $count) (local.get $amount)))
    (global.set $cross_power (call $smooth (global.get $cross_power) (local.get $lr) (local.get $count) (local.get $amount)))
    (i32.const 0))

  (func (export "meter") (param $index i32) (result f32)
    (local $left f64) (local $right f64)
    (local.set $left (global.get $left_power))
    (local.set $right (global.get $right_power))
    (if (i32.eqz (local.get $index))
      (then
        ;; Correlation is undefined when either channel is silent.
        (if (f64.le (f64.min (local.get $left) (local.get $right)) (f64.const 1e-12))
          (then (return (f32.const nan))))
        (return (f32.demote_f64 (f64.max (f64.const -1) (f64.min (f64.const 1)
          (f64.div (global.get $cross_power) (f64.sqrt (f64.mul (local.get $left) (local.get $right))))))))))

    (if (f64.le (f64.add (local.get $left) (local.get $right)) (f64.const 1e-12))
      (then (return (f32.const nan))))
    (local.set $left (f64.sqrt (local.get $left)))
    (local.set $right (f64.sqrt (local.get $right)))
    (f32.demote_f64 (f64.div (f64.sub (local.get $right) (local.get $left))
      (f64.add (local.get $left) (local.get $right))))))
