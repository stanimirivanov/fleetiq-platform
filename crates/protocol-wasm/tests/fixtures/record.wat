(module
  (memory (export "cm32p2_memory") 1)
  (func (export "cm32p2_initialize"))
  (func (export "cm32p2_realloc") (param i32 i32 i32 i32) (result i32) i32.const 2048)
  ;; PING, one item at address 64. Its body starts at packet offset 14.
  (data (i32.const 16) "\03\00\00\00\40\00\00\00\01\00\00\00")
  (data (i32.const 64) "\0e\00\04\00\00")
  (func (export "cm32p2|fleetiq:records/reader@1|inspect") (param i32 i32) (result i32)
    i32.const 16)
  (func (export "cm32p2|fleetiq:records/reader@1|inspect_post") (param i32)))
