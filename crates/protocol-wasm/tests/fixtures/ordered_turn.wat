(module
  (memory (export "cm32p2_memory") 1)
  (global $heap (mut i32) (i32.const 1024))

  (data (i32.const 448) "main")
  (data (i32.const 452) "frame")
  (data (i32.const 457) "state")
  (data (i32.const 462) "next")
  (data (i32.const 466) "commit")
  (data (i32.const 472) "ready")
  (data (i32.const 477) "enabled")
  (data (i32.const 484) "voltage")
  (data (i32.const 491) "67.250")
  (data (i32.const 497) "volt")
  (data (i32.const 501) "speed")
  (data (i32.const 506) "revolutions-per-minute")
  (data (i32.const 528) " main")
  (data (i32.const 533) " state")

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
    (local $mode i32)

    ;; The result points to five 72-byte decoded-output records at 48 and
    ;; two 12-byte proposed-reply records at 408, and proposes state "next".
    (i32.store (i32.const 4) (i32.const 48))
    (i32.store (i32.const 8) (i32.const 5))
    (i32.store8 (i32.const 12) (i32.const 1))
    (i32.store (i32.const 16) (i32.const 462))
    (i32.store (i32.const 20) (i32.const 4))
    (i32.store (i32.const 24) (i32.const 408))
    (i32.store (i32.const 28) (i32.const 2))

    ;; main/frame and main/state borrow the exact input text.
    (call $output_header (i32.const 48) (i32.const 452) (i32.const 5) (i32.const 3))
    (i32.store (i32.const 72) (local.get $frame))
    (i32.store (i32.const 76) (local.get $frame_length))
    (call $output_header (i32.const 120) (i32.const 457) (i32.const 5) (i32.const 3))
    (i32.store (i32.const 144) (local.get $state))
    (i32.store (i32.const 148) (local.get $state_length))

    ;; main/enabled is Boolean true.
    (call $output_header (i32.const 192) (i32.const 477) (i32.const 7) (i32.const 0))
    (i32.store8 (i32.const 216) (i32.const 1))

    ;; main/voltage is decimal 67.250 volts, with a timestamp and uncertain quality.
    (call $output_header (i32.const 264) (i32.const 484) (i32.const 7) (i32.const 2))
    (i32.store (i32.const 288) (i32.const 491))
    (i32.store (i32.const 292) (i32.const 6))
    (call $output_unit (i32.const 264) (i32.const 497) (i32.const 4))
    (i32.store8 (i32.const 312) (i32.const 1)) ;; Some timestamp
    (i64.store (i32.const 320) (i64.const 1725000000000))
    (i32.store8 (i32.const 328) (i32.const 1)) ;; Uncertain

    ;; main/speed is integer 1720 revolutions per minute.
    (call $output_header (i32.const 336) (i32.const 501) (i32.const 5) (i32.const 1))
    (i64.store (i32.const 360) (i64.const 1720))
    (call $output_unit (i32.const 336) (i32.const 506) (i32.const 22))

    ;; "commit" waits for durable acceptance, followed by "ready" after processing.
    (i32.store (i32.const 408) (i32.const 466))
    (i32.store (i32.const 412) (i32.const 6))
    (i32.store8 (i32.const 416) (i32.const 1))
    (i32.store (i32.const 420) (i32.const 472))
    (i32.store (i32.const 424) (i32.const 5))

    ;; A marker at the start of the frame spoils a later effect in the batch.
    (local.set $mode (i32.load8_u (local.get $frame)))
    (if (i32.eq (local.get $mode) (i32.const 33)) ;; !: invalid decimal
      (then (i32.store8 (i32.const 136) (i32.const 2))))
    (if (i32.eq (local.get $mode) (i32.const 69)) ;; E: invalid endpoint
      (then
        (i32.store (i32.const 120) (i32.const 528))
        (i32.store (i32.const 124) (i32.const 5))))
    (if (i32.eq (local.get $mode) (i32.const 83)) ;; S: invalid signal
      (then
        (i32.store (i32.const 128) (i32.const 533))
        (i32.store (i32.const 132) (i32.const 6))))
    (if (i32.eq (local.get $mode) (i32.const 85)) ;; U: unit on text
      (then (call $output_unit (i32.const 120) (i32.const 497) (i32.const 4))))
    (if (i32.eq (local.get $mode) (i32.const 82)) ;; R: empty second reply
      (then (i32.store (i32.const 424) (i32.const 0))))
    (i32.const 0))
  (func (export "cm32p2|fleetiq:protocol-package/runtime@0.1|process-frame_post") (param i32))

  (func $output_header (param $output i32) (param $name i32) (param $length i32) (param $kind i32)
    (i32.store (local.get $output) (i32.const 448))
    (i32.store offset=4 (local.get $output) (i32.const 4))
    (i32.store offset=8 (local.get $output) (local.get $name))
    (i32.store offset=12 (local.get $output) (local.get $length))
    (i32.store8 offset=16 (local.get $output) (local.get $kind)))

  (func $output_unit (param $output i32) (param $unit i32) (param $length i32)
    (i32.store8 offset=32 (local.get $output) (i32.const 1))
    (i32.store offset=36 (local.get $output) (local.get $unit))
    (i32.store offset=40 (local.get $output) (local.get $length)))

  (func (export "cm32p2_realloc") (param i32 i32 i32) (param $size i32) (result i32)
    (local $previous i32)
    (local.set $previous (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $size)))
    (local.get $previous))
  (func (export "cm32p2_initialize")))
