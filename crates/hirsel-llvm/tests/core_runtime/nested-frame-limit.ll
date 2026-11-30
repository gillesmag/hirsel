; Inlining a nested external entry puts both checks in the outer native frame.
; The C caller supplies different limits and observes which task refused.
declare i64 @llvm.read_register.i64(metadata)
declare void @llvm.write_register.i64(metadata, i64)
declare ptr @llvm.stacksave.p0()
declare i8 @hirsel_core_stack_out(ptr, i64)

define internal i8 @checked_entry(ptr %task, i64 %site) alwaysinline {
  %saved = call i64 @llvm.read_register.i64(metadata !0)
  %bits = ptrtoint ptr %task to i64
  call void @llvm.write_register.i64(metadata !0, i64 %bits)
  %active = call i64 @llvm.read_register.i64(metadata !0)
  %ctx = inttoptr i64 %active to ptr
  %at = getelementptr i8, ptr %ctx, i64 STACK_LIMIT_OFFSET
  %limit = load i64, ptr %at
  %sp = call ptr @llvm.stacksave.p0()
  %word = ptrtoint ptr %sp to i64
  %room = icmp uge i64 %word, %limit
  br i1 %room, label %ready, label %refuse
refuse:
  %failed = call i8 @hirsel_core_stack_out(ptr %ctx, i64 %site)
  br label %done
ready:
  br label %done
done:
  %result = phi i8 [ 0, %ready ], [ %failed, %refuse ]
  call void @llvm.write_register.i64(metadata !0, i64 %saved)
  ret i8 %result
}

define i8 @nested_entry(ptr %outer, ptr %inner) {
  %saved = call i64 @llvm.read_register.i64(metadata !0)
  %bits = ptrtoint ptr %outer to i64
  call void @llvm.write_register.i64(metadata !0, i64 %bits)
  %active = call i64 @llvm.read_register.i64(metadata !0)
  %ctx = inttoptr i64 %active to ptr
  %at = getelementptr i8, ptr %ctx, i64 STACK_LIMIT_OFFSET
  %limit = load i64, ptr %at
  %sp = call ptr @llvm.stacksave.p0()
  %word = ptrtoint ptr %sp to i64
  %room = icmp uge i64 %word, %limit
  br i1 %room, label %ready, label %refuse
refuse:
  %failed = call i8 @hirsel_core_stack_out(ptr %ctx, i64 1)
  br label %done
ready:
  %nested = call i8 @checked_entry(ptr %inner, i64 2)
  br label %done
done:
  %result = phi i8 [ %nested, %ready ], [ %failed, %refuse ]
  call void @llvm.write_register.i64(metadata !0, i64 %saved)
  ret i8 %result
}

!0 = !{!"CONTEXT_REGISTER"}
