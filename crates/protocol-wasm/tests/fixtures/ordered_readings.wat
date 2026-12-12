(module
  (memory (export "cm32p2_memory") 1)
  (global $heap (mut i32) (i32.const 1024))

  (data (i32.const 256) "main")
  (data (i32.const 260) "count")
  (data (i32.const 265) "sample")
  (data (i32.const 271) "next")
  (data (i32.const 275) "ok")

  ;; The test supplies one complete frame: 'T' or 'D' and the reading text.
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame")
      (param i32 i32 i32 i32) (result i32)
    (i32.store (i32.const 4) (i32.const 1))
    (i32.store (i32.const 8) (local.get 1))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame_post") (param i32))

  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame")
      (param $frame i32) (param $length i32) (param i32 i32) (result i32)
    ;; Two decoded outputs begin at 48. A successor state and held reply
    ;; accompany the entire batch so a rejected reading must hide all effects.
    (i32.store (i32.const 4) (i32.const 48))
    (i32.store (i32.const 8) (i32.const 2))
    (i32.store8 (i32.const 12) (i32.const 1))
    (i32.store (i32.const 16) (i32.const 271))
    (i32.store (i32.const 20) (i32.const 4))
    (i32.store (i32.const 24) (i32.const 192))
    (i32.store (i32.const 28) (i32.const 1))
    (i32.store (i32.const 192) (i32.const 275))
    (i32.store (i32.const 196) (i32.const 2))
    (i32.store8 (i32.const 200) (i32.const 1))

    ;; main/count, integer 42.
    (i32.store (i32.const 48) (i32.const 256))
    (i32.store (i32.const 52) (i32.const 4))
    (i32.store (i32.const 56) (i32.const 260))
    (i32.store (i32.const 60) (i32.const 5))
    (i32.store8 (i32.const 64) (i32.const 1))
    (i64.store (i32.const 72) (i64.const 42))

    ;; main/sample, text or decimal selected by the frame's first byte.
    (i32.store (i32.const 120) (i32.const 256))
    (i32.store (i32.const 124) (i32.const 4))
    (i32.store (i32.const 128) (i32.const 265))
    (i32.store (i32.const 132) (i32.const 6))
    (i32.store8 (i32.const 136)
      (select (i32.const 3) (i32.const 2)
        (i32.eq (i32.load8_u (local.get $frame)) (i32.const 84))))
    (i32.store (i32.const 144) (i32.add (local.get $frame) (i32.const 1)))
    (i32.store (i32.const 148) (i32.sub (local.get $length) (i32.const 1)))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame_post") (param i32))

  ;; Shared artifact uses identity-v1. The tests execute an established session.
  (func (export "cm32p2|fleetiq:protocol-package/identification@0.1|identify")
      (param i32 i32 i32 i32) (result i32)
    unreachable)
  (func (export "cm32p2|fleetiq:protocol-package/identification@0.1|identify_post") (param i32))
  (func (export "cm32p2_realloc") (param i32 i32 i32 i32) (result i32)
    (local $previous i32)
    (local.set $previous (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get 3)))
    (local.get $previous))
  (func (export "cm32p2_initialize")))
