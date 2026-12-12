(module
  (memory (export "cm32p2_memory") 1)
  (global $heap (mut i32) (i32.const 52000))

  (data (i32.const 256) "main")
  (data (i32.const 260) "state")
  (data (i32.const 265) "next!")
  (data (i32.const 270) "held")
  (data (i32.const 274) "now")
  (data (i32.const 277) "serial")
  (data (i32.const 283) "unit-1")
  (data (i32.const 289) "sample")

  ;; The initial frame is four bytes. A continuation uses the checkpoint's length.
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame")
      (param i32) (param $unread_length i32) (param i32) (param $state_length i32)
      (result i32)
    (local $frame_length i32)
    (local.set $frame_length
      (select (i32.const 4) (local.get $state_length) (i32.eqz (local.get $state_length))))
    (if (i32.ge_u (local.get $unread_length) (local.get $frame_length))
      (then
        (i32.store8 (i32.const 4) (i32.const 1))
        (i32.store (i32.const 8) (local.get $frame_length))))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame_post") (param i32))

  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame")
      (param $frame i32) (param i32) (param $state i32) (param $state_length i32)
      (result i32)
    (local $output i32)
    (i32.store (i32.const 4) (i32.const 1024))
    (i32.store8 (i32.const 12) (i32.const 1))
    (i32.store (i32.const 16) (i32.const 265))
    (i32.store (i32.const 20) (i32.const 5))

    ;; A held reply followed by a ready reply.
    (i32.store (i32.const 24) (i32.const 64))
    (i32.store (i32.const 28) (i32.const 2))
    (i32.store (i32.const 64) (i32.const 270))
    (i32.store (i32.const 68) (i32.const 4))
    (i32.store8 (i32.const 72) (i32.const 1))
    (i32.store (i32.const 76) (i32.const 274))
    (i32.store (i32.const 80) (i32.const 3))

    (if (i32.eq (i32.load8_u (local.get $frame)) (i32.const 98)) ;; bulk
      (then
        ;; 520 individually valid readings exceed the 2 MiB JSON response cap.
        (memory.fill (i32.const 45000) (i32.const 120) (i32.const 4096))
        (i32.store (i32.const 8) (i32.const 520))
        (local.set $output (i32.const 1024))
        (loop $readings
          (call $text (local.get $output) (i32.const 289) (i32.const 6)
            (i32.const 45000) (i32.const 4096))
          (local.set $output (i32.add (local.get $output) (i32.const 72)))
          (br_if $readings (i32.lt_u (local.get $output) (i32.const 38464)))))
      (else
        (i32.store (i32.const 8) (i32.const 1))
        (call $text (i32.const 1024) (i32.const 260) (i32.const 5)
          (local.get $state) (local.get $state_length))))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame_post") (param i32))

  (func $text (param $output i32) (param $signal i32) (param $signal_length i32)
      (param $value i32) (param $value_length i32)
    (i32.store (local.get $output) (i32.const 256))
    (i32.store offset=4 (local.get $output) (i32.const 4))
    (i32.store offset=8 (local.get $output) (local.get $signal))
    (i32.store offset=12 (local.get $output) (local.get $signal_length))
    (i32.store8 offset=16 (local.get $output) (i32.const 3))
    (i32.store offset=24 (local.get $output) (local.get $value))
    (i32.store offset=28 (local.get $output) (local.get $value_length)))

  ;; Identification accepts only the "open" prefix with its original empty pre-state.
  (func (export "cm32p2|fleetiq:protocol-package/identification@0.1|identify")
      (param $frame i32) (param $frame_length i32) (param i32) (param $state_length i32)
      (result i32)
    (if (i32.or (local.get $state_length)
          (i32.or (i32.ne (local.get $frame_length) (i32.const 4))
            (i32.ne (i32.load (local.get $frame)) (i32.const 0x6e65706f))))
      (then unreachable))
    (i32.store (i32.const 4) (i32.const 277))
    (i32.store (i32.const 8) (i32.const 6))
    (i32.store (i32.const 12) (i32.const 283))
    (i32.store (i32.const 16) (i32.const 6))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/identification@0.1|identify_post") (param i32))

  (func (export "cm32p2_realloc") (param i32 i32 i32 i32) (result i32)
    (local $previous i32)
    (local.set $previous (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get 3)))
    (local.get $previous))
  (func (export "cm32p2_initialize")))
