pub(super) const BRANCH: &str = "core v1
type t0 = own \"V\" | A { } | B { x: u64 }
sig g0 = (u64, bool) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: bool):
  branch v1, b1, b2
b1:
  return v0
b2:
  return v0
}
";

pub(super) const JUMP: &str = "core v1
sig g0 = (u64, bool) -> (u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
b0(v0: u64, v1: bool):
  jump b1(v0)
b1(v2: u64):
  return v2
}
";

pub(super) const COUNTED_WORD: &str = "core v1
type t0 = own \"D\" { v: u64 }
sig g0 = (borrow mut p0) -> ()
pointee p0 = node rc t0
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 field 0 : u64
b0(v0: ptr p0):
  address a0
  v1: u64 = const 1
  store a0, v1
  return
}
";

pub(super) const VIEW_WRITE: &str = "core v1
sig g0 = (&view u64) -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 : u64
b0(v0: ptr(place u64)):
  address a0
  v1: u64 = const 1
  store a0, v1
  return
}
";

pub(super) const COLUMNS: &str = "core v1
type t0 = own \"Row\" { a: u64, b: bool }
type t1 = own \"Cols\" { c: columns t0 }
type t2 = own \"Seq\" { s: seq u64 }
type t3 = compact u16 \"C\" { x: u8 }
sig g0 = () -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t2
  slot s1 = t1
  slot s2 = t3
  slot s3 = t0
  addr a0 = s0 : t2
  addr a1 = s1 : t1
  addr a2 = s2 : t3
  addr a3 = s3 : t0
b0:
  live s0
  live s1
  live s2
  live s3
  address a0
  address a1
  address a2
  address a3
  carrier a0 column a1 field 1
  return
}
";

pub(super) const SEQ_OPS: &str = "core v1
type t0 = own \"p@0/m/List\" { items: seq u64 }
type t1 = own \"p@0/m/Word\" { item: u64 }
sig g0 = (&mut t0) -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = u64
  slot s1 = u64
  addr a0 = v0 : t0
  addr a1 = s0 : u64
  addr a2 = s1 : u64
b0(v0: ptr(place t0)):
  live s0
  live s1
  address a0
  address a1
  address a2
  v1: u64 = const 7
  store a1, v1
  seq_push a0, a1
  seq_pop a0, a2
  v2: u64 = const 0
  seq_truncate a0, v2 t1
  store a1, v1
  exchange a1, a2
  dead s1
  dead s0
  return
}
";

pub(super) const SEQ_NESTED_TRUNCATE: &str = "core v1
type t0 = own \"p@0/m/Lists\" { items: seq seq u64 }
sig g0 = (&mut t0) -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  addr a0 = v0 : t0
b0(v0: ptr(place t0)):
  address a0
  v1: u64 = const 0
  seq_truncate a0, v1 t0
  return
}
";

pub(super) const CORE_ANCHOR: &str = "core v1
item i0 = core@1/m/f
sig g0 = (i32, i32) -> (i32)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
b0(v0: i32, v1: i32):
  v2: i32 = add v0, v1 at i0 0..1
  return v2
}
";

pub(super) const PACKET: &str = "core v1
type t0 = own \"Bytes\" { words: array 32 u8 }
sig g0 = (u8, borrow mut(place u8)) -> (u8)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 field 0 index v1 : u8
  addr a1 = s0 byte v9 : u8
  addr a2 = s0 field 0 index v10 : u8
  addr a3 = s0 byte v11 : u8
b0(v0: u8, v7: ptr(place u8)):
  v1: u64 = const 0
  v2: u64 = const 16
  v9: u64 = const 0
  v10: u64 = const 0
  v11: u64 = const 0
  v3: v16xu8 = simd splat v0
  live s0
  address a0
  put_lanes a0, v3, v2
  address a1
  put_lanes a1, v3, v2
  address a2
  v5: ptr(place u8) = pointer a2
  v6: v16xu8 = simd lanes v5
  address a3
  v12: ptr(place u8) = pointer a3
  v8: v16xu8 = simd lanes v12
  v4: u8 = read a0
  dead s0
  return v4
}
";

pub(super) const BYTES: &str = "core v1
type t0 = own \"Bytes\" { words: array 32 u8, tag: u64 }
sig g0 = () -> (u8)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 field 0 byte v0 : u8
  addr a1 = s0 byte v1 : u8
  addr a2 = s0 field 0 index v2 : u8
  addr a3 = s1 field 0 index v7 : u8
b0:
  v0: u64 = const 0
  v1: u64 = const 0
  v2: u64 = const 0
  v3: u64 = const 16
  v4: u8 = const 7
  v7: u64 = const 0
  v6: v16xu8 = simd splat v4
  live s0
  live s1
  address a2
  put_lanes a2, v6, v3
  address a0
  store a0, v4
  address a1
  store a1, v4
  address a3
  copy a3, a2, elements v3
  v5: u8 = read a1
  dead s1
  dead s0
  return v5
}
";

pub(super) const STATIC_STRING: &str = "core v1
type t0 = own \"String\" { bytes: seq u8 }
static d0 = align 1 hex 68656c6c6f
sig g0 = () -> (u8)
sig g1 = (borrow view(static d0), u64) -> (own(storage seq u8), u64)
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  addr a0 = s0 : t0
  addr a1 = v1 byte v5 : u8
b0:
  live s0
  v0: u64 = const 5
  v1: ptr(static d0) = static d0
  v2: ptr(storage seq u8), v3: u64 = call rt.static_string g1 (v1, v0)
  v4: u64 = const 6
  v5: u64 = const 4
  address a0
  carrier a0 block v2, v0, v3
  drop a0 t0
  dead s0
  address a1
  v6: u8 = read a1
  return v6
}
";

pub(super) const SLICE: &str = "core v1
type t0 = scoped \"Buf\" { items: seq u8 }
type t1 = own \"Pair\" { w: array 2 u8 }
type t2 = own \"Str\" { items: seq u8 }
static d0 = align 1 hex 6869
sig g0 = () -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  slot s2 = t1
  addr a0 = s0 : t0
  addr a1 = s1 : t0
  addr a2 = s1 field 0 deref byte v0 : u8
  addr a3 = s2 : t1
  addr a4 = s2 field 0 index v0 : u8
b0:
  live s0
  live s1
  live s2
  address a0
  carrier a0 static d0 len 2
  v0: u64 = const 0
  v1: u64 = const 3
  v2: u64 = const 2
  address a3
  address a4
  v4: u8 = const 7
  store a4, v4
  address a1
  carrier a1 slice a0, v0, v2
  address a2
  v3: u8 = read a2
  dead s2
  dead s1
  dead s0
  return
}
";

pub(super) const FRAME: &str = "core v1
sig g0 = () -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = u64
  slot s1 = u64
  addr a0 = s0 : u64
  addr a1 = s1 : u64
b0:
  live s0
  live s1
  address a0
  address a1
  v0: u64 = const 8
  v1: u64 = const 16
  v2: bool, v3: u64 = frame_admit a0 charge v0
  branch v2, b1, b3
b1:
  v4: bool, v5: u64 = frame_admit a0 charge v1 replace
  branch v4, b2, b2
b2:
  frame_refund a0
  return
b3:
  return
}
";

pub(super) const FRAME_CARRIER: &str = "core v1
type t0 = own \"FrameBytes\" { w: array 19 u64 }
type t1 = scoped \"Buf\" { items: seq u64 }
type t2 = own \"Str\" { b: seq u8 }
type t3 = scoped \"Strs\" { items: seq t2 }
sig g0 = () -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t1
  slot s2 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t1
  addr a2 = s2 : t0
b0:
  live s0
  live s1
  live s2
  address a0
  address a2
  v0: u64 = const 128
  v1: bool, v2: u64 = frame_admit a0 charge v0
  branch v1, b1, b2
b1:
  v3: u64 = const 0
  v4: u64 = const 16
  address a1
  carrier a1 frame a0, v3, v4
  frame_refund a0
  dead s2
  dead s1
  dead s0
  return
b2:
  dead s2
  dead s1
  dead s0
  return
}
";

pub(super) const LENT: &str = "core v1
type t0 = own \"FrameBytes\" { w: array 19 u64 }
type t1 = scoped \"Buf\" { items: seq u64 }
sig g0 = () -> ()
pointee p0 = storage seq u64
inst n0 = p@0/m/lent [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = u64
  slot s2 = t1
  addr a0 = s0 : t0
  addr a1 = s0 field 0 index v0 : u64
b0:
  live s0
  live s1
  live s2
  address a0
  v0: u64 = const 16
  v1: u64 = const 128
  v2: ptr p0, v3: u64 = alloc for seq u64 capacity v0 align 8 charge v1 lent_frame a0
  dead s2
  dead s1
  dead s0
  return
}
";

pub(super) const STORAGE_COPY: &str = "core v1
type t0 = scoped \"Buf\" { items: seq u64 }
type t1 = own \"Words\" { w: array 4 u64 }
sig g0 = () -> ()
pointee p0 = storage seq u64
inst n0 = p@0/m/f [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t1
  addr a0 = s0 : t0
  addr a1 = a0 field 0 deref index v1 : u64
  addr a2 = s1 field 0 index v1 : u64
b0:
  live s0
  live s1
  v0: u64 = const 4
  v1: u64 = const 0
  v2: u64 = const 32
  v3: ptr p0 = const 0x0
  v4: ptr p0, v5: u64 = alloc for seq u64 capacity v0 align 8 charge v2
  v6: bool = ne v4, v3
  branch v6, b1, b2
b1:
  address a2
  v7: u64 = const 7
  store a2, v7
  address a0
  carrier a0 block v4, v0, v0
  address a1
  copy a1, a2, elements v0
  free v4 charge v2
  dead s1
  dead s0
  return
b2:
  dead s1
  dead s0
  return
}
";

pub(super) const DESCRIPTOR: &str = "core v1
sig g0 = () -> ()
sig g1 = (borrow mut(descriptor g0), borrow mut(pack g0)) -> ()
inst n0 = p@0/m/f [] []
fn f0 = n0 g1 {
  addr a0 = v0 : ptr(fn g0)
  addr a1 = v1 : ptr(pack_entry g0)
b0(v0: ptr(descriptor g0), v1: ptr(pack g0)):
  address a0
  v2: ptr(fn g0) = descriptor_code a0
  address a1
  v3: ptr(pack_entry g0) = pack_entry a1
  return
}
";

pub(super) const CALLBACK: &str = "core v1
type t0 = own \"Callback\" { f: ownfn g1 }
type t1 = own \"Captures\" { x: u64 }
sig g0 = () -> ()
sig g1 = (borrow view(token env), &mut t0) -> ()
sig g2 = (borrow view(env t1), &mut t0) -> ()
inst n0 = p@0/m/run [] []
inst n1 = p@0/m/apply [] []
fn f0 = n0 g0 {
  slot s0 = t0
  slot s1 = t0
  addr a0 = s0 : t0
  addr a1 = s1 : t0
b0:
  live s0
  live s1
  v0: ptr(fn g2) = fnref f1
  v1: ptr(env t1) = const 0x0
  address a0
  closure a0, v0, v1
  address a1
  closure a1, v0, v1
  call closure.a0 g1 (&a1)
  drop a1 t0
  drop a0 t0
  dead s1
  dead s0
  return
}
fn f1 = n1 g2 extern
";
