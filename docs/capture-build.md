# Capture build

A capture build is a third build of a program, beside the ordinary build and the recording
build. It runs the same code revision, and each of its bodies keeps what a debugger needs to
read a suspended task: where the body is, and the values it still needs. The tape debugger
replays a recorded tape against a capture build to reach a point in the run.

Version note (2026-12-01, tape-debugger-ff-a-6301): first text. Key tag `hirsel.capture.v1`.
This text defines the build and the code its bodies hold. The capture runtime, the anchors it
writes and the command that makes a capture build are not defined yet.

## It never reaches serving

- **No command makes one.** `hirsel build`, `hirsel run`, `hirsel test`, `hirsel dev` and
  every serving build leave the capture switch off. Only a debugger command sets it.
- **An ordinary build is unchanged.** With the switch off, the capture pass does not run and
  no capture symbol is referenced. An ordinary image and a recording image are the same bytes
  as those of a compiler without the capture pass.
- **It does not link as an ordinary image.** A capture build's objects call
  `hirsel_capture_enter`, `hirsel_capture_leave` and `hirsel_capture_anchors`. Only the
  capture runtime defines them. The runtime archive of an ordinary or recording build does
  not, so a capture object cannot be linked into either.
- **Keys.** A capture build appends `hirsel.capture.v1` to its object keys, to its request
  record, to its program facts key and to the key of its std, as a coverage build appends its
  tag. A build with the switch off encodes nothing for it, so no ordinary key changes and no
  store entry is shared between a capture build and another build.
- **Its std is its own.** The std a capture build links is lowered with the capture pass, under
  the tagged key. A prebuilt std never serves a capture build.
- **Code revision.** The capture pass runs after the code revision is taken
  ([PROG-9](spec/programs.md)). The ordinary, recording and capture builds of a program have
  one revision.
- **Pass order.** The capture pass is the last pass over the program and the last over its
  std. It reads the bodies as every other pass left them, with no returnable variants.
- **Shape.** A capture build is an optimized LLVM build. The switch is refused on any other.

## Sites

A site is an instruction where a task can be suspended or where another body runs: every
call and every `step`. The catch that opens a handler block is not a site. A site is named by
its instruction index in the body the capture pass is given: the body after every other
pass, before the capture pass adds to it.

## The capture frame

Each body that has a site holds one capture frame in its own activation. The frame is aligned
to 8 bytes, and its size is a multiple of 8.

| Offset | Holds |
| --- | --- |
| 0 | The site word: the index of the site the activation last reached. |
| 8 | The parent link, which `hirsel_capture_enter` writes. |
| 16 and up | Homes, then slots. |

- **Homes.** Every value and every address that is live across a site has a home. A name is
  live across a site when some instruction after the site can read it, on the normal path or
  on the site's failure path. The site's own results have no home at that site. Homes are
  laid out in the order values then addresses, each in index order. A scalar or a pointer
  takes 8 bytes, a vector its size rounded up to 8, and an address the 8 bytes of its
  pointer.
- **Slots.** Each slot of the body whose layout is fixed and whose alignment is at most 8 is
  laid out in the frame after the homes, in index order, so its bytes are at a fixed offset
  for the whole activation. Any other slot stays outside the frame.

The layout is a function of the module the capture pass is given, and of nothing else:
`hirsel_core_ir::capture::layout`. The capture
pass and every reader of a frame call that one function. Liveness has one definition,
`hirsel_core_ir::liveness`, which the returnable pass shares.

## What the pass adds

The pass only adds stores and the calls below. It adds no block, no edge and no `step`, and
no instruction reads a home back.

- **Entry.** The body calls `hirsel_capture_enter(frame)`, which links the
  frame to the running task's chain: the frame's parent link becomes the chain's head, and
  the frame becomes the head.
- **Before each site.** The body stores the site's index in the site word, then stores each
  name that is live across the site in its home.
- **Exit.** Before a return, a propagated failure or a raise with no cleanup in the body, the
  body calls `hirsel_capture_leave(frame)`, which sets the chain's head to the frame's parent
  link.
- **A caught failure.** A failure that leaves a callee without running its exit leaves that
  callee's frame on the chain. The block a failure is caught in calls
  `hirsel_capture_leave(frame)` then `hirsel_capture_enter(frame)`, which makes the catching
  body's frame the head again.

A home holds the value of the last store. It is meaningful at a site only for the names the
layout lists for that site.

## The runtime's entries

Each is called by name, in the form of a declared function: a status byte result, the context,
then the arguments.

| Name | Arguments | Does |
| --- | --- | --- |
| `hirsel_capture_enter` | the frame | Links the frame to the running task's chain. |
| `hirsel_capture_leave` | the frame | Unlinks the frame and every frame above it. |
| `hirsel_capture_anchors` | those of the replay entry | Called by the start code where a recording build calls the replay entry. |
