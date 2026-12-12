(module
  (memory (export "cm32p2_memory") 1)
  (global $heap (mut i32) (i32.const 1024))

  (data (i32.const 256) "main")
  (data (i32.const 260) "frame")
  (data (i32.const 265) "state")
  (data (i32.const 270) "next")
  (data (i32.const 274) "commit")
  (data (i32.const 280) "ready")

  ;; The prior session state length sets the frame size for this fixture.
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame")
      (param i32) (param $unread_length i32) (param i32) (param $state_length i32)
      (result i32)
    (if (i32.ge_u (local.get $unread_length) (local.get $state_length))
      (then
        (i32.store8 (i32.const 4) (i32.const 1))
        (i32.store (i32.const 8) (local.get $state_length))))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|locate-frame_post") (param i32))

  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame")
      (param $frame i32) (param $frame_length i32)
      (param $state i32) (param $state_length i32) (result i32)
    ;; The success record points to two decoded outputs and two replies.
    ;; It also proposes replacing the session state with "next".
    (i32.store (i32.const 4) (i32.const 48))
    (i32.store (i32.const 8) (i32.const 2))
    (i32.store8 (i32.const 12) (i32.const 1))
    (i32.store (i32.const 16) (i32.const 270))
    (i32.store (i32.const 20) (i32.const 4))
    (i32.store (i32.const 24) (i32.const 192))
    (i32.store (i32.const 28) (i32.const 2))

    ;; main/frame reports the exact frame bytes as text.
    (i32.store (i32.const 48) (i32.const 256))
    (i32.store (i32.const 52) (i32.const 4))
    (i32.store (i32.const 56) (i32.const 260))
    (i32.store (i32.const 60) (i32.const 5))
    (i32.store8 (i32.const 64) (i32.const 3))
    (i32.store (i32.const 72) (local.get $frame))
    (i32.store (i32.const 76) (local.get $frame_length))

    ;; main/state reports the previous state. A frame beginning with '!' makes the
    ;; guest claim the same bytes are a decimal to exercise atomic rejection.
    (i32.store (i32.const 120) (i32.const 256))
    (i32.store (i32.const 124) (i32.const 4))
    (i32.store (i32.const 128) (i32.const 265))
    (i32.store (i32.const 132) (i32.const 5))
    (i32.store8 (i32.const 136)
      (select (i32.const 2) (i32.const 3)
        (i32.eq (i32.load8_u (local.get $frame)) (i32.const 33))))
    (i32.store (i32.const 144) (local.get $state))
    (i32.store (i32.const 148) (local.get $state_length))

    ;; "commit" waits for durable acceptance, followed by "ready" after processing.
    (i32.store (i32.const 192) (i32.const 274))
    (i32.store (i32.const 196) (i32.const 6))
    (i32.store8 (i32.const 200) (i32.const 1))
    (i32.store (i32.const 204) (i32.const 280))
    (i32.store (i32.const 208) (i32.const 5))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame_post") (param i32))

  (func (export "cm32p2_realloc") (param i32 i32 i32) (param $size i32) (result i32)
    (local $previous i32)
    (local.set $previous (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $size)))
    (local.get $previous))
  (func (export "cm32p2_initialize")))
