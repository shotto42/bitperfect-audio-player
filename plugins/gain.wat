(module
  (@custom "bitstream.ui" "{\"name\":\"Gain\",\"controls\":[{\"label\":\"Gain\",\"min\":0,\"max\":2,\"step\":0.01,\"value\":0.5,\"unit\":\"×\"}]}")
  (memory (export "memory") 1)
  (global $gain (mut f32) (f32.const 0.5))
  (func (export "abi_version") (result i32) (i32.const 1))
  (func (export "plugin_kind") (result i32) (i32.const 1))
  (func (export "buffer_ptr") (result i32) (i32.const 0))
  (func (export "set_param") (param i32) (param $value f32)
    (global.set $gain (local.get $value)))
  (func (export "process")
    (param $ptr i32) (param $frames i32) (param $channels i32)
    (param $rate i32) (param $depth i32) (param $kind i32) (result i32)
    (local $end i32) (local $word i32)
    (local.set $end (i32.add (local.get $ptr)
      (i32.mul (i32.mul (local.get $frames) (local.get $channels)) (i32.const 4))))
    (block $done
      (loop $scale
        (br_if $done (i32.ge_u (local.get $ptr) (local.get $end)))
        (local.set $word (i32.load (local.get $ptr)))
        (i32.store (local.get $ptr)
          (if (result i32) (local.get $kind)
            (then (i32.reinterpret_f32
              (f32.mul (global.get $gain) (f32.reinterpret_i32 (local.get $word)))))
            (else (i32.trunc_sat_f64_s
              (f64.mul (f64.promote_f32 (global.get $gain)) (f64.convert_i32_s (local.get $word)))))))
        (local.set $ptr (i32.add (local.get $ptr) (i32.const 4)))
        (br $scale)))
    (i32.const 0)))
