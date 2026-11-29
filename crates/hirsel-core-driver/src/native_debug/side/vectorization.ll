define i32 @main() {
  ret i32 0
}

define void @vector(ptr noalias %dst, ptr noalias %src, i64 %n) !dbg !5 {
entry:
  %empty = icmp eq i64 %n, 0
  br i1 %empty, label %exit, label %loop

loop:
  %i = phi i64 [ 0, %entry ], [ %next, %loop ]
  %from = getelementptr i32, ptr %src, i64 %i, !dbg !6
  %value = load i32, ptr %from, align 4, !dbg !6
  %plus = add i32 %value, 1, !dbg !6
  %to = getelementptr i32, ptr %dst, i64 %i, !dbg !6
  store i32 %plus, ptr %to, align 4, !dbg !6
  %next = add nuw i64 %i, 1, !dbg !6
  %done = icmp eq i64 %next, %n, !dbg !6
  br i1 %done, label %exit, label %loop, !dbg !6, !llvm.loop !9

exit:
  ret void
}

define void @dependent(ptr %data, i64 %n) !dbg !7 {
entry:
  %empty = icmp ule i64 %n, 2
  br i1 %empty, label %exit, label %loop

loop:
  %i = phi i64 [ 2, %entry ], [ %next, %loop ]
  %prev = sub i64 %i, 1, !dbg !8
  %prev2 = sub i64 %i, 2, !dbg !8
  %p = getelementptr i32, ptr %data, i64 %prev, !dbg !8
  %q = getelementptr i32, ptr %data, i64 %prev2, !dbg !8
  %a = load i32, ptr %p, align 4, !dbg !8
  %b = load i32, ptr %q, align 4, !dbg !8
  %v = mul i32 %a, %b, !dbg !8
  %to = getelementptr i32, ptr %data, i64 %i, !dbg !8
  store i32 %v, ptr %to, align 4, !dbg !8
  %next = add nuw i64 %i, 1, !dbg !8
  %done = icmp eq i64 %next, %n, !dbg !8
  br i1 %done, label %exit, label %loop, !dbg !8, !llvm.loop !10

exit:
  ret void
}

define void @pairwise(ptr noalias %dst, ptr noalias %src) !dbg !13 {
  %a0 = load i32, ptr %src, align 4, !dbg !14
  %s1 = getelementptr i32, ptr %src, i64 1, !dbg !14
  %a1 = load i32, ptr %s1, align 4, !dbg !14
  %s2 = getelementptr i32, ptr %src, i64 2, !dbg !14
  %a2 = load i32, ptr %s2, align 4, !dbg !14
  %s3 = getelementptr i32, ptr %src, i64 3, !dbg !14
  %a3 = load i32, ptr %s3, align 4, !dbg !14
  %r0 = add i32 %a0, 1, !dbg !14
  %r1 = add i32 %a1, 2, !dbg !14
  %r2 = add i32 %a2, 3, !dbg !14
  %r3 = add i32 %a3, 4, !dbg !14
  store i32 %r0, ptr %dst, align 4, !dbg !14
  %d1 = getelementptr i32, ptr %dst, i64 1, !dbg !14
  store i32 %r1, ptr %d1, align 4, !dbg !14
  %d2 = getelementptr i32, ptr %dst, i64 2, !dbg !14
  store i32 %r2, ptr %d2, align 4, !dbg !14
  %d3 = getelementptr i32, ptr %dst, i64 3, !dbg !14
  store i32 %r3, ptr %d3, align 4, !dbg !14
  ret void
}

!llvm.dbg.cu = !{!0}
!llvm.module.flags = !{!3}
!0 = distinct !DICompileUnit(language: DW_LANG_Rust, file: !1, isOptimized: true, emissionKind: LineTablesOnly)
!1 = !DIFile(filename: "app@1/$debug/main/vector", directory: "")
!2 = !DIFile(filename: "app@1/$debug/main/dependent", directory: "")
!3 = !{i32 2, !"Debug Info Version", i32 3}
!4 = !DISubroutineType(types: !{})
!5 = distinct !DISubprogram(name: "app@1/main/vector", linkageName: "vector", scope: !1, file: !1, type: !4, spFlags: DISPFlagDefinition, unit: !0)
!6 = !DILocation(line: 1, column: 1, scope: !5)
!7 = distinct !DISubprogram(name: "app@1/main/dependent", linkageName: "dependent", scope: !2, file: !2, type: !4, spFlags: DISPFlagDefinition, unit: !0)
!8 = !DILocation(line: 1, column: 1, scope: !7)
!9 = distinct !{!9, !6}
!10 = distinct !{!10, !8}
!12 = !DIFile(filename: "app@1/$debug/main/pairwise", directory: "")
!13 = distinct !DISubprogram(name: "app@1/main/pairwise", linkageName: "pairwise", scope: !12, file: !12, type: !4, spFlags: DISPFlagDefinition, unit: !0)
!14 = !DILocation(line: 1, column: 1, scope: !13)
