; Lumen LLVM backend output
target triple = "x86_64-w64-windows-gnu"

declare i64 @lumen_arena_mark()
declare void @lumen_arena_reset(i64)
@lumen_current_line = external global i32
declare i64 @lumen_struct_new_arena(ptr, i64, ptr)
declare void @lumen_struct_set(i64, ptr, i64)
declare i64 @lumen_from_double(double) memory(none) willreturn nounwind
declare void @lumen_print(i64)
declare i64 @lumen_nil() memory(none) willreturn nounwind
declare i64 @lumen_from_int(i64) memory(none) willreturn nounwind
declare i64 @lumen_eq(i64, i64)
declare i32 @lumen_truthy(i64)
declare i64 @lumen_struct_get(i64, ptr)
declare void @lumen_set_args(i32, ptr)
declare void @lumen_gc_init(ptr)
declare ptr @llvm.frameaddress.p0(i32)

@.fstr0 = private unnamed_addr constant [2 x i8] c"x\00"
@.fstr1 = private unnamed_addr constant [2 x i8] c"y\00"
@.fields.n506F696E74 = private unnamed_addr constant [2 x ptr] [ptr @.fstr0, ptr @.fstr1]
@.str2 = private unnamed_addr constant [6 x i8] c"Point\00"
@.str3 = private unnamed_addr constant [2 x i8] c"x\00"
@.str4 = private unnamed_addr constant [2 x i8] c"y\00"
@.str5 = private unnamed_addr constant [2 x i8] c"x\00"
@.str6 = private unnamed_addr constant [2 x i8] c"y\00"

define i64 @lm_main() {
entry:
  %arena.tok = alloca i64
  %arena.m = call i64 @lumen_arena_mark()
  store i64 %arena.m, ptr %arena.tok
  %v3 = alloca i64
  %l.n70 = alloca i64
  store i32 11, ptr @lumen_current_line
  %v1 = getelementptr inbounds [6 x i8], ptr @.str2, i64 0, i64 0
  %v2 = call i64 @lumen_struct_new_arena(ptr %v1, i64 2, ptr @.fields.n506F696E74)
  store i64 %v2, ptr %v3
  %v4 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v5 = getelementptr inbounds [2 x i8], ptr @.str3, i64 0, i64 0
  %v6 = load i64, ptr %v3
  call void @lumen_struct_set(i64 %v6, ptr %v5, i64 %v4)
  %v7 = call i64 @lumen_from_double(double 0x4000000000000000)
  %v8 = getelementptr inbounds [2 x i8], ptr @.str4, i64 0, i64 0
  %v9 = load i64, ptr %v3
  call void @lumen_struct_set(i64 %v9, ptr %v8, i64 %v7)
  %v10 = load i64, ptr %v3
  store i64 %v10, ptr %l.n70
  store i32 12, ptr @lumen_current_line
  %v11 = load i64, ptr %l.n70
  %v12 = call i64 @lumen_from_int(i64 0)
  %v13 = call i64 @lm_Point__get(i64 %v11, i64 %v12)
  call void @lumen_print(i64 %v13)
  %v14 = call i64 @lumen_nil()
  store i32 13, ptr @lumen_current_line
  %v15 = load i64, ptr %l.n70
  %v16 = call i64 @lumen_from_int(i64 1)
  %v17 = call i64 @lm_Point__get(i64 %v15, i64 %v16)
  call void @lumen_print(i64 %v17)
  %v18 = call i64 @lumen_nil()
  %v19 = call i64 @lumen_nil()
  %arena.r0 = load i64, ptr %arena.tok
  call void @lumen_arena_reset(i64 %arena.r0)
  ret i64 %v19
}

define i64 @lm_Point__get(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %v1 = load i64, ptr %p1.slot
  %v2 = call i64 @lumen_from_int(i64 0)
  %v3 = call i64 @lumen_eq(i64 %v1, i64 %v2)
  %v4 = call i32 @lumen_truthy(i64 %v3)
  %v5 = icmp ne i32 %v4, 0
  br i1 %v5, label %then2, label %next3
then2:
  store i32 7, ptr @lumen_current_line
  %v6 = load i64, ptr %p0.slot
  %v7 = getelementptr inbounds [2 x i8], ptr @.str5, i64 0, i64 0
  %v8 = call i64 @lumen_struct_get(i64 %v6, ptr %v7)
  ret i64 %v8
next3:
  br label %ifend1
ifend1:
  store i32 8, ptr @lumen_current_line
  %v9 = load i64, ptr %p0.slot
  %v10 = getelementptr inbounds [2 x i8], ptr @.str6, i64 0, i64 0
  %v11 = call i64 @lumen_struct_get(i64 %v9, ptr %v10)
  ret i64 %v11
}

define i64 @lumen_user_main() {
entry:
  %v1 = call i64 @lm_main()
  %v2 = call i64 @lumen_nil()
  ret i64 %v2
}

define i32 @main(i32 %argc, ptr %argv) {
entry:
  call void @lumen_set_args(i32 %argc, ptr %argv)
  %fb = call ptr @llvm.frameaddress.p0(i32 0)
  call void @lumen_gc_init(ptr %fb)
  %_r = call i64 @lumen_user_main()
  ret i32 0
}
