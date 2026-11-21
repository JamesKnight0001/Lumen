; Lumen LLVM backend output
target triple = "x86_64-w64-windows-gnu"

@lumen_current_line = external global i32
declare i64 @lumen_from_double(double) memory(none) willreturn nounwind
declare i64 @lumen_neg(i64)
declare i64 @lumen_math_exp(i64)
declare i64 @lumen_add(i64, i64)
declare i64 @lumen_div(i64, i64)
declare i64 @lumen_sub(i64, i64)
declare i64 @lumen_mul(i64, i64)
declare i64 @lumen_gt(i64, i64)
declare i32 @lumen_truthy(i64)
declare i64 @lumen_math_tanh(i64)
declare i64 @lumen_str_new(ptr)
declare i64 @lumen_eq(i64, i64)
declare i64 @lumen_to_str(i64)
declare i64 @lumen_raise(i64)
declare i64 @lumen_nil() memory(none) willreturn nounwind
declare i64 @lumen_to_float_val(i64)
declare i64 @lumen_math_sqrt(i64)
declare i64 @lumen_list_new(i64)
declare void @lumen_list_push(i64, i64)
declare i64 @lumen_to_int(i64) memory(none) willreturn nounwind
declare i64 @lumen_from_int(i64) memory(none) willreturn nounwind
declare void @lumen_gc_collect()
@lumen_allocs_since_gc = external global i64
declare i64 @lumen_rand_float()
declare i64 @lumen_struct_new(ptr, i64, ptr)
declare void @lumen_struct_set(i64, ptr, i64)
declare i64 @lumen_len(i64)
declare i64 @lumen_lt(i64, i64)
declare i64 @lumen_ne(i64, i64)
declare i64 @lumen_str_concat(i64, i64)
declare i64 @lumen_index_get(i64, i64)
declare i64 @lumen_to_int_val(i64)
declare i64 @lumen_mod(i64, i64)
declare i64 @lumen_str_repeat(i64, i64)
declare void @lumen_print(i64)
declare i64 @lumen_iter_prep(i64)
declare i64 @lumen_list_get(i64, i64)
declare i64 @lumen_ge(i64, i64)
declare i64 @lumen_map_new()
declare void @lumen_map_set(i64, i64, i64)
declare i64 @lumen_rand_int(i64, i64)
declare void @lumen_index_set(i64, i64, i64)
declare i64 @lumen_map_keys(i64)
declare i64 @lumen_join(i64, i64)
declare i64 @lumen_rand_seed(i64)
declare i64 @lumen_bool(i32) memory(none) willreturn nounwind
declare i64 @lumen_struct_get(i64, ptr)
declare void @lumen_set_args(i32, ptr)
declare void @lumen_gc_init(ptr)
declare ptr @llvm.frameaddress.p0(i32)

@.str0 = private unnamed_addr constant [8 x i8] c"sigmoid\00"
@.str1 = private unnamed_addr constant [5 x i8] c"relu\00"
@.str2 = private unnamed_addr constant [5 x i8] c"tanh\00"
@.str3 = private unnamed_addr constant [21 x i8] c"unknown activation: \00"
@.str4 = private unnamed_addr constant [8 x i8] c"sigmoid\00"
@.str5 = private unnamed_addr constant [5 x i8] c"relu\00"
@.str6 = private unnamed_addr constant [5 x i8] c"tanh\00"
@.str7 = private unnamed_addr constant [21 x i8] c"unknown activation: \00"
@.fstr8 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.fstr9 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.fstr10 = private unnamed_addr constant [4 x i8] c"act\00"
@.fstr11 = private unnamed_addr constant [2 x i8] c"w\00"
@.fstr12 = private unnamed_addr constant [2 x i8] c"b\00"
@.fstr13 = private unnamed_addr constant [8 x i8] c"last_in\00"
@.fstr14 = private unnamed_addr constant [9 x i8] c"last_out\00"
@.fields.Layer = private unnamed_addr constant [7 x ptr] [ptr @.fstr8, ptr @.fstr9, ptr @.fstr10, ptr @.fstr11, ptr @.fstr12, ptr @.fstr13, ptr @.fstr14]
@.str15 = private unnamed_addr constant [6 x i8] c"Layer\00"
@.str16 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str17 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.str18 = private unnamed_addr constant [4 x i8] c"act\00"
@.str19 = private unnamed_addr constant [2 x i8] c"w\00"
@.str20 = private unnamed_addr constant [2 x i8] c"b\00"
@.str21 = private unnamed_addr constant [8 x i8] c"last_in\00"
@.str22 = private unnamed_addr constant [9 x i8] c"last_out\00"
@.str23 = private unnamed_addr constant [49 x i8] c"a net needs at least an input and an output size\00"
@.str24 = private unnamed_addr constant [1 x i8] c"\00"
@.str25 = private unnamed_addr constant [10 x i8] c"expected \00"
@.str26 = private unnamed_addr constant [19 x i8] c" activations, got \00"
@.fstr27 = private unnamed_addr constant [7 x i8] c"layers\00"
@.fstr28 = private unnamed_addr constant [3 x i8] c"lr\00"
@.fields.Net = private unnamed_addr constant [2 x ptr] [ptr @.fstr27, ptr @.fstr28]
@.str29 = private unnamed_addr constant [4 x i8] c"Net\00"
@.str30 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str31 = private unnamed_addr constant [3 x i8] c"lr\00"
@.str32 = private unnamed_addr constant [2 x i8] c"0\00"
@.str33 = private unnamed_addr constant [2 x i8] c".\00"
@.str34 = private unnamed_addr constant [2 x i8] c"-\00"
@.str35 = private unnamed_addr constant [2 x i8] c" \00"
@.str36 = private unnamed_addr constant [2 x i8] c" \00"
@.str37 = private unnamed_addr constant [2 x i8] c"-\00"
@.str38 = private unnamed_addr constant [1 x i8] c"\00"
@.str39 = private unnamed_addr constant [2 x i8] c"=\00"
@.str40 = private unnamed_addr constant [3 x i8] c"  \00"
@.str41 = private unnamed_addr constant [2 x i8] c"=\00"
@.str42 = private unnamed_addr constant [6 x i8] c"epoch\00"
@.str43 = private unnamed_addr constant [5 x i8] c"loss\00"
@.str44 = private unnamed_addr constant [9 x i8] c"   curve\00"
@.str45 = private unnamed_addr constant [4 x i8] c"   \00"
@.str46 = private unnamed_addr constant [2 x i8] c"#\00"
@.str47 = private unnamed_addr constant [25 x i8] c"DEMO 1  --  learning XOR\00"
@.str48 = private unnamed_addr constant [5 x i8] c"tanh\00"
@.str49 = private unnamed_addr constant [8 x i8] c"sigmoid\00"
@.str50 = private unnamed_addr constant [14 x i8] c"  shape      \00"
@.str51 = private unnamed_addr constant [14 x i8] c"  params     \00"
@.str52 = private unnamed_addr constant [1 x i8] c"\00"
@.str53 = private unnamed_addr constant [19 x i8] c"  before training:\00"
@.str54 = private unnamed_addr constant [1 x i8] c"\00"
@.str55 = private unnamed_addr constant [1 x i8] c"\00"
@.str56 = private unnamed_addr constant [18 x i8] c"  after training:\00"
@.str57 = private unnamed_addr constant [1 x i8] c"\00"
@.str58 = private unnamed_addr constant [14 x i8] c"  accuracy   \00"
@.str59 = private unnamed_addr constant [2 x i8] c"%\00"
@.str60 = private unnamed_addr constant [5 x i8] c"    \00"
@.str61 = private unnamed_addr constant [2 x i8] c"a\00"
@.str62 = private unnamed_addr constant [2 x i8] c"b\00"
@.str63 = private unnamed_addr constant [7 x i8] c"target\00"
@.str64 = private unnamed_addr constant [7 x i8] c"output\00"
@.str65 = private unnamed_addr constant [8 x i8] c"verdict\00"
@.str66 = private unnamed_addr constant [5 x i8] c"    \00"
@.str67 = private unnamed_addr constant [3 x i8] c"ok\00"
@.str68 = private unnamed_addr constant [6 x i8] c"WRONG\00"
@.str69 = private unnamed_addr constant [5 x i8] c"    \00"
@.str70 = private unnamed_addr constant [2 x i8] c"0\00"
@.str71 = private unnamed_addr constant [6 x i8] c".###.\00"
@.str72 = private unnamed_addr constant [6 x i8] c"#...#\00"
@.str73 = private unnamed_addr constant [6 x i8] c"#...#\00"
@.str74 = private unnamed_addr constant [6 x i8] c"#...#\00"
@.str75 = private unnamed_addr constant [6 x i8] c".###.\00"
@.str76 = private unnamed_addr constant [2 x i8] c"1\00"
@.str77 = private unnamed_addr constant [6 x i8] c"..#..\00"
@.str78 = private unnamed_addr constant [6 x i8] c".##..\00"
@.str79 = private unnamed_addr constant [6 x i8] c"..#..\00"
@.str80 = private unnamed_addr constant [6 x i8] c"..#..\00"
@.str81 = private unnamed_addr constant [6 x i8] c".###.\00"
@.str82 = private unnamed_addr constant [2 x i8] c"7\00"
@.str83 = private unnamed_addr constant [6 x i8] c"#####\00"
@.str84 = private unnamed_addr constant [6 x i8] c"....#\00"
@.str85 = private unnamed_addr constant [6 x i8] c"...#.\00"
@.str86 = private unnamed_addr constant [6 x i8] c"..#..\00"
@.str87 = private unnamed_addr constant [6 x i8] c"..#..\00"
@.str88 = private unnamed_addr constant [2 x i8] c"#\00"
@.str89 = private unnamed_addr constant [1 x i8] c"\00"
@.str90 = private unnamed_addr constant [2 x i8] c"#\00"
@.str91 = private unnamed_addr constant [2 x i8] c".\00"
@.str92 = private unnamed_addr constant [35 x i8] c"DEMO 2  --  classifying 5x5 digits\00"
@.str93 = private unnamed_addr constant [5 x i8] c"relu\00"
@.str94 = private unnamed_addr constant [8 x i8] c"sigmoid\00"
@.str95 = private unnamed_addr constant [14 x i8] c"  shape      \00"
@.str96 = private unnamed_addr constant [14 x i8] c"  params     \00"
@.str97 = private unnamed_addr constant [14 x i8] c"  classes    \00"
@.str98 = private unnamed_addr constant [3 x i8] c", \00"
@.str99 = private unnamed_addr constant [1 x i8] c"\00"
@.str100 = private unnamed_addr constant [1 x i8] c"\00"
@.str101 = private unnamed_addr constant [18 x i8] c"  clean patterns:\00"
@.str102 = private unnamed_addr constant [39 x i8] c"  same patterns with 2 pixels flipped:\00"
@.str103 = private unnamed_addr constant [20 x i8] c"  noisy accuracy   \00"
@.str104 = private unnamed_addr constant [2 x i8] c"/\00"
@.str105 = private unnamed_addr constant [3 x i8] c"ok\00"
@.str106 = private unnamed_addr constant [6 x i8] c"WRONG\00"
@.str107 = private unnamed_addr constant [1 x i8] c"\00"
@.str108 = private unnamed_addr constant [8 x i8] c"  saw '\00"
@.str109 = private unnamed_addr constant [14 x i8] c"'  ->  said '\00"
@.str110 = private unnamed_addr constant [2 x i8] c"'\00"
@.str111 = private unnamed_addr constant [14 x i8] c"  confidence \00"
@.str112 = private unnamed_addr constant [5 x i8] c"%   \00"
@.str113 = private unnamed_addr constant [5 x i8] c"    \00"
@.str114 = private unnamed_addr constant [1 x i8] c"\00"
@.str115 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str116 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str117 = private unnamed_addr constant [3 x i8] c"lr\00"
@.str118 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.str119 = private unnamed_addr constant [2 x i8] c"w\00"
@.str120 = private unnamed_addr constant [2 x i8] c"b\00"
@.str121 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str122 = private unnamed_addr constant [4 x i8] c"act\00"
@.str123 = private unnamed_addr constant [8 x i8] c"last_in\00"
@.str124 = private unnamed_addr constant [9 x i8] c"last_out\00"
@.str125 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str126 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str127 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.str128 = private unnamed_addr constant [4 x i8] c"act\00"
@.str129 = private unnamed_addr constant [9 x i8] c"last_out\00"
@.str130 = private unnamed_addr constant [2 x i8] c"w\00"
@.str131 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str132 = private unnamed_addr constant [8 x i8] c"last_in\00"
@.str133 = private unnamed_addr constant [2 x i8] c"b\00"
@.str134 = private unnamed_addr constant [2 x i8] c"b\00"
@.str135 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str136 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str137 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str138 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.str139 = private unnamed_addr constant [5 x i8] c" -> \00"
@.str140 = private unnamed_addr constant [7 x i8] c"layers\00"
@.str141 = private unnamed_addr constant [5 x i8] c"n_in\00"
@.str142 = private unnamed_addr constant [6 x i8] c"n_out\00"
@.str143 = private unnamed_addr constant [6 x i8] c"n_out\00"

define i64 @lm_act_sigmoid(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  store i32 6, ptr @lumen_current_line
  %v1 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v2 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v3 = load i64, ptr %p0.slot
  %v4 = call i64 @lumen_neg(i64 %v3)
  %v5 = call i64 @lumen_math_exp(i64 %v4)
  %v6 = call i64 @lumen_add(i64 %v2, i64 %v5)
  %v7 = call i64 @lumen_div(i64 %v1, i64 %v6)
  ret i64 %v7
}

define i64 @lm_dact_sigmoid(i64 %a0) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  %v3 = load i64, ptr %p0.slot
  %v4 = and i64 %v3, 281474976710655
  %v5 = or i64 %v4, 9221401712017801216
  %v6 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v7 = load i64, ptr %p0.slot
  %v8 = and i64 %v7, 281474976710655
  %v9 = or i64 %v8, 9221401712017801216
  %v10 = call i64 @lumen_sub(i64 %v6, i64 %v9)
  %v11 = call i64 @lumen_mul(i64 %v5, i64 %v10)
  ret i64 %v11
}

define i64 @lm_act_relu(i64 %a0) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  %v3 = alloca i64
  %v4 = load i64, ptr %p0.slot
  %v5 = and i64 %v4, 281474976710655
  %v6 = or i64 %v5, 9221401712017801216
  %v7 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v8 = call i64 @lumen_gt(i64 %v6, i64 %v7)
  %v9 = call i32 @lumen_truthy(i64 %v8)
  %v10 = icmp ne i32 %v9, 0
  br i1 %v10, label %tern_t1, label %tern_f2
tern_t1:
  %v11 = load i64, ptr %p0.slot
  %v12 = and i64 %v11, 281474976710655
  %v13 = or i64 %v12, 9221401712017801216
  store i64 %v13, ptr %v3
  br label %tern_e3
tern_f2:
  %v14 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v14, ptr %v3
  br label %tern_e3
tern_e3:
  %v15 = load i64, ptr %v3
  ret i64 %v15
}

define i64 @lm_dact_relu(i64 %a0) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  %v3 = alloca i64
  %v4 = load i64, ptr %p0.slot
  %v5 = and i64 %v4, 281474976710655
  %v6 = or i64 %v5, 9221401712017801216
  %v7 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v8 = call i64 @lumen_gt(i64 %v6, i64 %v7)
  %v9 = call i32 @lumen_truthy(i64 %v8)
  %v10 = icmp ne i32 %v9, 0
  br i1 %v10, label %tern_t1, label %tern_f2
tern_t1:
  %v11 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v11, ptr %v3
  br label %tern_e3
tern_f2:
  %v12 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v12, ptr %v3
  br label %tern_e3
tern_e3:
  %v13 = load i64, ptr %v3
  ret i64 %v13
}

define i64 @lm_act_tanh(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  store i32 18, ptr @lumen_current_line
  %v1 = load i64, ptr %p0.slot
  %v2 = call i64 @lumen_math_tanh(i64 %v1)
  ret i64 %v2
}

define i64 @lm_dact_tanh(i64 %a0) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  %v3 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v4 = load i64, ptr %p0.slot
  %v5 = load i64, ptr %p0.slot
  %v6 = mul i64 %v4, %v5
  %v7 = shl i64 %v6, 16
  %v8 = ashr i64 %v7, 16
  %v9 = and i64 %v8, 281474976710655
  %v10 = or i64 %v9, 9221401712017801216
  %v11 = call i64 @lumen_sub(i64 %v3, i64 %v10)
  ret i64 %v11
}

define i64 @lm_apply_act(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %v15 = alloca i64
  %v1 = load i64, ptr %p0.slot
  %v2 = getelementptr inbounds [8 x i8], ptr @.str0, i64 0, i64 0
  %v3 = call i64 @lumen_str_new(ptr %v2)
  %v4 = call i64 @lumen_eq(i64 %v1, i64 %v3)
  %v5 = call i32 @lumen_truthy(i64 %v4)
  %v6 = icmp ne i32 %v5, 0
  br i1 %v6, label %then2, label %next3
then2:
  store i32 27, ptr @lumen_current_line
  %v7 = load i64, ptr %p1.slot
  %v8 = call i64 @lm_act_sigmoid(i64 %v7)
  ret i64 %v8
next3:
  %v9 = load i64, ptr %p0.slot
  %v10 = getelementptr inbounds [5 x i8], ptr @.str1, i64 0, i64 0
  %v11 = call i64 @lumen_str_new(ptr %v10)
  %v12 = call i64 @lumen_eq(i64 %v9, i64 %v11)
  %v13 = call i32 @lumen_truthy(i64 %v12)
  %v14 = icmp ne i32 %v13, 0
  br i1 %v14, label %then4, label %next5
then4:
  %v16 = load i64, ptr %p1.slot
  %v17 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v18 = call i64 @lumen_gt(i64 %v16, i64 %v17)
  %v19 = call i32 @lumen_truthy(i64 %v18)
  %v20 = icmp ne i32 %v19, 0
  br i1 %v20, label %tern_t6, label %tern_f7
tern_t6:
  %v21 = load i64, ptr %p1.slot
  store i64 %v21, ptr %v15
  br label %tern_e8
tern_f7:
  %v22 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v22, ptr %v15
  br label %tern_e8
tern_e8:
  %v23 = load i64, ptr %v15
  ret i64 %v23
next5:
  %v24 = load i64, ptr %p0.slot
  %v25 = getelementptr inbounds [5 x i8], ptr @.str2, i64 0, i64 0
  %v26 = call i64 @lumen_str_new(ptr %v25)
  %v27 = call i64 @lumen_eq(i64 %v24, i64 %v26)
  %v28 = call i32 @lumen_truthy(i64 %v27)
  %v29 = icmp ne i32 %v28, 0
  br i1 %v29, label %then9, label %next10
then9:
  store i32 31, ptr @lumen_current_line
  %v30 = load i64, ptr %p1.slot
  %v31 = call i64 @lm_act_tanh(i64 %v30)
  ret i64 %v31
next10:
  store i32 33, ptr @lumen_current_line
  %v32 = getelementptr inbounds [21 x i8], ptr @.str3, i64 0, i64 0
  %v33 = call i64 @lumen_str_new(ptr %v32)
  %v34 = load i64, ptr %p0.slot
  %v35 = call i64 @lumen_add(i64 %v33, i64 %v34)
  %v36 = call i64 @lumen_to_str(i64 %v35)
  %v37 = call i64 @lumen_raise(i64 %v36)
  br label %ifend1
ifend1:
  %v38 = call i64 @lumen_nil()
  ret i64 %v38
}

define i64 @lm_apply_dact(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %v18 = alloca i64
  %v1 = load i64, ptr %p0.slot
  %v2 = getelementptr inbounds [8 x i8], ptr @.str4, i64 0, i64 0
  %v3 = call i64 @lumen_str_new(ptr %v2)
  %v4 = call i64 @lumen_eq(i64 %v1, i64 %v3)
  %v5 = call i32 @lumen_truthy(i64 %v4)
  %v6 = icmp ne i32 %v5, 0
  br i1 %v6, label %then2, label %next3
then2:
  %v7 = load i64, ptr %p1.slot
  %v8 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v9 = load i64, ptr %p1.slot
  %v10 = call i64 @lumen_sub(i64 %v8, i64 %v9)
  %v11 = call i64 @lumen_mul(i64 %v7, i64 %v10)
  ret i64 %v11
next3:
  %v12 = load i64, ptr %p0.slot
  %v13 = getelementptr inbounds [5 x i8], ptr @.str5, i64 0, i64 0
  %v14 = call i64 @lumen_str_new(ptr %v13)
  %v15 = call i64 @lumen_eq(i64 %v12, i64 %v14)
  %v16 = call i32 @lumen_truthy(i64 %v15)
  %v17 = icmp ne i32 %v16, 0
  br i1 %v17, label %then4, label %next5
then4:
  %v19 = load i64, ptr %p1.slot
  %v20 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v21 = call i64 @lumen_gt(i64 %v19, i64 %v20)
  %v22 = call i32 @lumen_truthy(i64 %v21)
  %v23 = icmp ne i32 %v22, 0
  br i1 %v23, label %tern_t6, label %tern_f7
tern_t6:
  %v24 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v24, ptr %v18
  br label %tern_e8
tern_f7:
  %v25 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v25, ptr %v18
  br label %tern_e8
tern_e8:
  %v26 = load i64, ptr %v18
  ret i64 %v26
next5:
  %v27 = load i64, ptr %p0.slot
  %v28 = getelementptr inbounds [5 x i8], ptr @.str6, i64 0, i64 0
  %v29 = call i64 @lumen_str_new(ptr %v28)
  %v30 = call i64 @lumen_eq(i64 %v27, i64 %v29)
  %v31 = call i32 @lumen_truthy(i64 %v30)
  %v32 = icmp ne i32 %v31, 0
  br i1 %v32, label %then9, label %next10
then9:
  %v33 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v34 = load i64, ptr %p1.slot
  %v35 = load i64, ptr %p1.slot
  %v36 = call i64 @lumen_mul(i64 %v34, i64 %v35)
  %v37 = call i64 @lumen_sub(i64 %v33, i64 %v36)
  ret i64 %v37
next10:
  store i32 44, ptr @lumen_current_line
  %v38 = getelementptr inbounds [21 x i8], ptr @.str7, i64 0, i64 0
  %v39 = call i64 @lumen_str_new(ptr %v38)
  %v40 = load i64, ptr %p0.slot
  %v41 = call i64 @lumen_add(i64 %v39, i64 %v40)
  %v42 = call i64 @lumen_to_str(i64 %v41)
  %v43 = call i64 @lumen_raise(i64 %v42)
  br label %ifend1
ifend1:
  %v44 = call i64 @lumen_nil()
  ret i64 %v44
}

define i64 @lm_new_layer(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.limit = alloca i64
  %v7 = alloca i64
  %l.w = alloca i64
  %v13 = alloca i64
  %v14 = alloca i64
  %l.i = alloca i64
  %v21 = alloca i64
  %l.row = alloca i64
  %v27 = alloca i64
  %v28 = alloca i64
  %l.j = alloca i64
  %l.__lc_acc_50 = alloca i64
  %v56 = alloca i64
  %v57 = alloca i64
  %l.b = alloca i64
  %v71 = alloca i64
  %v88 = alloca i64
  %v93 = alloca i64
  store i32 57, ptr @lumen_current_line
  %v1 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v2 = load i64, ptr %p0.slot
  %v3 = call i64 @lumen_to_float_val(i64 %v2)
  %v4 = call i64 @lumen_math_sqrt(i64 %v3)
  %v5 = call i64 @lumen_div(i64 %v1, i64 %v4)
  store i64 %v5, ptr %l.limit
  store i32 58, ptr @lumen_current_line
  %v6 = call i64 @lumen_list_new(i64 0)
  store i64 %v6, ptr %v7
  %v8 = load i64, ptr %v7
  store i64 %v8, ptr %l.w
  %v9 = call i64 @lumen_from_int(i64 0)
  %v10 = load i64, ptr %p1.slot
  %v11 = call i64 @lumen_to_int(i64 %v9)
  %v12 = call i64 @lumen_to_int(i64 %v10)
  store i64 %v11, ptr %v13
  store i64 %v12, ptr %v14
  br label %ftop1
ftop1:
  %v15 = load i64, ptr %v13
  %v16 = load i64, ptr %v14
  %v17 = icmp slt i64 %v15, %v16
  br i1 %v17, label %fbody2, label %fend4
fbody2:
  store i64 %v15, ptr %l.i
  %v18 = load i64, ptr @lumen_allocs_since_gc
  %v19 = icmp sge i64 %v18, 512
  br i1 %v19, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 60, ptr @lumen_current_line
  %v20 = call i64 @lumen_list_new(i64 0)
  store i64 %v20, ptr %v21
  %v22 = load i64, ptr %v21
  store i64 %v22, ptr %l.row
  %v23 = call i64 @lumen_from_int(i64 0)
  %v24 = load i64, ptr %p0.slot
  %v25 = call i64 @lumen_to_int(i64 %v23)
  %v26 = call i64 @lumen_to_int(i64 %v24)
  store i64 %v25, ptr %v27
  store i64 %v26, ptr %v28
  br label %ftop7
ftop7:
  %v29 = load i64, ptr %v27
  %v30 = load i64, ptr %v28
  %v31 = icmp slt i64 %v29, %v30
  br i1 %v31, label %fbody8, label %fend10
fbody8:
  store i64 %v29, ptr %l.j
  %v32 = load i64, ptr @lumen_allocs_since_gc
  %v33 = icmp sge i64 %v32, 512
  br i1 %v33, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 62, ptr @lumen_current_line
  %v34 = load i64, ptr %l.row
  %v35 = call i64 @lumen_rand_float()
  %v36 = call i64 @lumen_from_double(double 0x4000000000000000)
  %v37 = call i64 @lumen_mul(i64 %v35, i64 %v36)
  %v38 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v39 = call i64 @lumen_sub(i64 %v37, i64 %v38)
  %v40 = load i64, ptr %l.limit
  %v41 = call i64 @lumen_mul(i64 %v39, i64 %v40)
  %v42 = call i64 @lumen_list_push(i64 %v34, i64 %v41)
  br label %fcont9
fcont9:
  %v43 = load i64, ptr %v27
  %v44 = add i64 %v43, 1
  store i64 %v44, ptr %v27
  br label %ftop7
fend10:
  store i32 63, ptr @lumen_current_line
  %v45 = load i64, ptr %l.w
  %v46 = load i64, ptr %l.row
  %v47 = call i64 @lumen_list_push(i64 %v45, i64 %v46)
  br label %fcont3
fcont3:
  %v48 = load i64, ptr %v13
  %v49 = add i64 %v48, 1
  store i64 %v49, ptr %v13
  br label %ftop1
fend4:
  store i32 64, ptr @lumen_current_line
  %v51 = call i64 @lumen_list_new(i64 0)
  store i64 %v51, ptr %l.__lc_acc_50
  %v52 = call i64 @lumen_from_int(i64 0)
  %v53 = load i64, ptr %p1.slot
  %v54 = call i64 @lumen_to_int(i64 %v52)
  %v55 = call i64 @lumen_to_int(i64 %v53)
  store i64 %v54, ptr %v56
  store i64 %v55, ptr %v57
  br label %ftop13
ftop13:
  %v58 = load i64, ptr %v56
  %v59 = load i64, ptr %v57
  %v60 = icmp slt i64 %v58, %v59
  br i1 %v60, label %fbody14, label %fend16
fbody14:
  store i64 %v58, ptr %l.i
  %v61 = load i64, ptr @lumen_allocs_since_gc
  %v62 = icmp sge i64 %v61, 512
  br i1 %v62, label %gc17, label %gcskip18
gc17:
  call void @lumen_gc_collect()
  br label %gcskip18
gcskip18:
  %v63 = load i64, ptr %l.__lc_acc_50
  %v64 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v65 = call i64 @lumen_list_push(i64 %v63, i64 %v64)
  br label %fcont15
fcont15:
  %v66 = load i64, ptr %v56
  %v67 = add i64 %v66, 1
  store i64 %v67, ptr %v56
  br label %ftop13
fend16:
  %v68 = load i64, ptr %l.__lc_acc_50
  store i64 %v68, ptr %l.b
  store i32 65, ptr @lumen_current_line
  %v69 = getelementptr inbounds [6 x i8], ptr @.str15, i64 0, i64 0
  %v70 = call i64 @lumen_struct_new(ptr %v69, i64 7, ptr @.fields.Layer)
  store i64 %v70, ptr %v71
  %v72 = load i64, ptr %p0.slot
  %v73 = getelementptr inbounds [5 x i8], ptr @.str16, i64 0, i64 0
  %v74 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v74, ptr %v73, i64 %v72)
  %v75 = load i64, ptr %p1.slot
  %v76 = getelementptr inbounds [6 x i8], ptr @.str17, i64 0, i64 0
  %v77 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v77, ptr %v76, i64 %v75)
  %v78 = load i64, ptr %p2.slot
  %v79 = getelementptr inbounds [4 x i8], ptr @.str18, i64 0, i64 0
  %v80 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v80, ptr %v79, i64 %v78)
  %v81 = load i64, ptr %l.w
  %v82 = getelementptr inbounds [2 x i8], ptr @.str19, i64 0, i64 0
  %v83 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v83, ptr %v82, i64 %v81)
  %v84 = load i64, ptr %l.b
  %v85 = getelementptr inbounds [2 x i8], ptr @.str20, i64 0, i64 0
  %v86 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v86, ptr %v85, i64 %v84)
  %v87 = call i64 @lumen_list_new(i64 0)
  store i64 %v87, ptr %v88
  %v89 = load i64, ptr %v88
  %v90 = getelementptr inbounds [8 x i8], ptr @.str21, i64 0, i64 0
  %v91 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v91, ptr %v90, i64 %v89)
  %v92 = call i64 @lumen_list_new(i64 0)
  store i64 %v92, ptr %v93
  %v94 = load i64, ptr %v93
  %v95 = getelementptr inbounds [9 x i8], ptr @.str22, i64 0, i64 0
  %v96 = load i64, ptr %v71
  call void @lumen_struct_set(i64 %v96, ptr %v95, i64 %v94)
  %v97 = load i64, ptr %v71
  ret i64 %v97
}

define i64 @lm_new_net(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %v25 = alloca i64
  %v52 = alloca i64
  %l.layers = alloca i64
  %v60 = alloca i64
  %v61 = alloca i64
  %l.i = alloca i64
  %v92 = alloca i64
  store i32 101, ptr @lumen_current_line
  %v1 = load i64, ptr %p0.slot
  %v2 = call i64 @lumen_len(i64 %v1)
  %v3 = call i64 @lumen_from_int(i64 %v2)
  %v4 = call i64 @lumen_from_int(i64 2)
  %v5 = call i64 @lumen_lt(i64 %v3, i64 %v4)
  %v6 = call i32 @lumen_truthy(i64 %v5)
  %v7 = icmp ne i32 %v6, 0
  br i1 %v7, label %then2, label %next3
then2:
  store i32 102, ptr @lumen_current_line
  %v8 = getelementptr inbounds [49 x i8], ptr @.str23, i64 0, i64 0
  %v9 = call i64 @lumen_str_new(ptr %v8)
  %v10 = call i64 @lumen_to_str(i64 %v9)
  %v11 = call i64 @lumen_raise(i64 %v10)
  br label %ifend1
next3:
  br label %ifend1
ifend1:
  store i32 103, ptr @lumen_current_line
  %v12 = load i64, ptr %p1.slot
  %v13 = call i64 @lumen_len(i64 %v12)
  %v14 = call i64 @lumen_from_int(i64 %v13)
  %v15 = load i64, ptr %p0.slot
  %v16 = call i64 @lumen_len(i64 %v15)
  %v17 = call i64 @lumen_from_int(i64 %v16)
  %v18 = call i64 @lumen_from_int(i64 1)
  %v19 = call i64 @lumen_sub(i64 %v17, i64 %v18)
  %v20 = call i64 @lumen_ne(i64 %v14, i64 %v19)
  %v21 = call i32 @lumen_truthy(i64 %v20)
  %v22 = icmp ne i32 %v21, 0
  br i1 %v22, label %then5, label %next6
then5:
  store i32 104, ptr @lumen_current_line
  %v23 = getelementptr inbounds [1 x i8], ptr @.str24, i64 0, i64 0
  %v24 = call i64 @lumen_str_new(ptr %v23)
  store i64 %v24, ptr %v25
  %v26 = getelementptr inbounds [10 x i8], ptr @.str25, i64 0, i64 0
  %v27 = call i64 @lumen_str_new(ptr %v26)
  %v28 = load i64, ptr %v25
  %v29 = call i64 @lumen_str_concat(i64 %v28, i64 %v27)
  store i64 %v29, ptr %v25
  %v30 = load i64, ptr %p0.slot
  %v31 = call i64 @lumen_len(i64 %v30)
  %v32 = call i64 @lumen_from_int(i64 %v31)
  %v33 = call i64 @lumen_from_int(i64 1)
  %v34 = call i64 @lumen_sub(i64 %v32, i64 %v33)
  %v35 = call i64 @lumen_to_str(i64 %v34)
  %v36 = load i64, ptr %v25
  %v37 = call i64 @lumen_str_concat(i64 %v36, i64 %v35)
  store i64 %v37, ptr %v25
  %v38 = getelementptr inbounds [19 x i8], ptr @.str26, i64 0, i64 0
  %v39 = call i64 @lumen_str_new(ptr %v38)
  %v40 = load i64, ptr %v25
  %v41 = call i64 @lumen_str_concat(i64 %v40, i64 %v39)
  store i64 %v41, ptr %v25
  %v42 = load i64, ptr %p1.slot
  %v43 = call i64 @lumen_len(i64 %v42)
  %v44 = call i64 @lumen_from_int(i64 %v43)
  %v45 = call i64 @lumen_to_str(i64 %v44)
  %v46 = load i64, ptr %v25
  %v47 = call i64 @lumen_str_concat(i64 %v46, i64 %v45)
  store i64 %v47, ptr %v25
  %v48 = load i64, ptr %v25
  %v49 = call i64 @lumen_to_str(i64 %v48)
  %v50 = call i64 @lumen_raise(i64 %v49)
  br label %ifend4
next6:
  br label %ifend4
ifend4:
  store i32 105, ptr @lumen_current_line
  %v51 = call i64 @lumen_list_new(i64 0)
  store i64 %v51, ptr %v52
  %v53 = load i64, ptr %v52
  store i64 %v53, ptr %l.layers
  store i32 106, ptr @lumen_current_line
  %v54 = call i64 @lumen_from_int(i64 0)
  %v55 = load i64, ptr %p1.slot
  %v56 = call i64 @lumen_len(i64 %v55)
  %v57 = call i64 @lumen_from_int(i64 %v56)
  %v58 = call i64 @lumen_to_int(i64 %v54)
  %v59 = call i64 @lumen_to_int(i64 %v57)
  store i64 %v58, ptr %v60
  store i64 %v59, ptr %v61
  br label %ftop7
ftop7:
  %v62 = load i64, ptr %v60
  %v63 = load i64, ptr %v61
  %v64 = icmp slt i64 %v62, %v63
  br i1 %v64, label %fbody8, label %fend10
fbody8:
  store i64 %v62, ptr %l.i
  %v65 = load i64, ptr @lumen_allocs_since_gc
  %v66 = icmp sge i64 %v65, 512
  br i1 %v66, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 107, ptr @lumen_current_line
  %v67 = load i64, ptr %l.layers
  %v68 = load i64, ptr %p0.slot
  %v69 = load i64, ptr %l.i
  %v70 = and i64 %v69, 281474976710655
  %v71 = or i64 %v70, 9221401712017801216
  %v72 = call i64 @lumen_index_get(i64 %v68, i64 %v71)
  %v73 = load i64, ptr %p0.slot
  %v74 = load i64, ptr %l.i
  %v75 = add i64 %v74, 1
  %v76 = shl i64 %v75, 16
  %v77 = ashr i64 %v76, 16
  %v78 = and i64 %v77, 281474976710655
  %v79 = or i64 %v78, 9221401712017801216
  %v80 = call i64 @lumen_index_get(i64 %v73, i64 %v79)
  %v81 = load i64, ptr %p1.slot
  %v82 = load i64, ptr %l.i
  %v83 = and i64 %v82, 281474976710655
  %v84 = or i64 %v83, 9221401712017801216
  %v85 = call i64 @lumen_index_get(i64 %v81, i64 %v84)
  %v86 = call i64 @lm_new_layer(i64 %v72, i64 %v80, i64 %v85)
  %v87 = call i64 @lumen_list_push(i64 %v67, i64 %v86)
  br label %fcont9
fcont9:
  %v88 = load i64, ptr %v60
  %v89 = add i64 %v88, 1
  store i64 %v89, ptr %v60
  br label %ftop7
fend10:
  store i32 108, ptr @lumen_current_line
  %v90 = getelementptr inbounds [4 x i8], ptr @.str29, i64 0, i64 0
  %v91 = call i64 @lumen_struct_new(ptr %v90, i64 2, ptr @.fields.Net)
  store i64 %v91, ptr %v92
  %v93 = load i64, ptr %l.layers
  %v94 = getelementptr inbounds [7 x i8], ptr @.str30, i64 0, i64 0
  %v95 = load i64, ptr %v92
  call void @lumen_struct_set(i64 %v95, ptr %v94, i64 %v93)
  %v96 = load i64, ptr %p2.slot
  %v97 = getelementptr inbounds [3 x i8], ptr @.str31, i64 0, i64 0
  %v98 = load i64, ptr %v92
  call void @lumen_struct_set(i64 %v98, ptr %v97, i64 %v96)
  %v99 = load i64, ptr %v92
  ret i64 %v99
}

define i64 @lm_fixed(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %l.neg = alloca i64
  %v6 = alloca i64
  %l.v = alloca i64
  %l.scale = alloca i64
  %v20 = alloca i64
  %v21 = alloca i64
  %l.i = alloca i64
  %l.scaled = alloca i64
  %l.whole = alloca i64
  %l.frac = alloca i64
  %l.fs = alloca i64
  %l.out = alloca i64
  %v75 = alloca i64
  %v3 = load i64, ptr %p0.slot
  %v4 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v5 = call i64 @lumen_lt(i64 %v3, i64 %v4)
  store i64 %v5, ptr %l.neg
  %v7 = load i64, ptr %l.neg
  %v8 = call i32 @lumen_truthy(i64 %v7)
  %v9 = icmp ne i32 %v8, 0
  br i1 %v9, label %tern_t1, label %tern_f2
tern_t1:
  %v10 = load i64, ptr %p0.slot
  %v11 = call i64 @lumen_neg(i64 %v10)
  store i64 %v11, ptr %v6
  br label %tern_e3
tern_f2:
  %v12 = load i64, ptr %p0.slot
  store i64 %v12, ptr %v6
  br label %tern_e3
tern_e3:
  %v13 = load i64, ptr %v6
  store i64 %v13, ptr %l.v
  store i64 1, ptr %l.scale
  %v14 = call i64 @lumen_from_int(i64 0)
  %v15 = load i64, ptr %p1.slot
  %v16 = and i64 %v15, 281474976710655
  %v17 = or i64 %v16, 9221401712017801216
  %v18 = call i64 @lumen_to_int(i64 %v14)
  %v19 = call i64 @lumen_to_int(i64 %v17)
  store i64 %v18, ptr %v20
  store i64 %v19, ptr %v21
  br label %ftop4
ftop4:
  %v22 = load i64, ptr %v20
  %v23 = load i64, ptr %v21
  %v24 = icmp slt i64 %v22, %v23
  br i1 %v24, label %fbody5, label %fend7
fbody5:
  store i64 %v22, ptr %l.i
  %v25 = load i64, ptr %l.scale
  %v26 = mul i64 %v25, 10
  %v27 = shl i64 %v26, 16
  %v28 = ashr i64 %v27, 16
  store i64 %v28, ptr %l.scale
  br label %fcont6
fcont6:
  %v29 = load i64, ptr %v20
  %v30 = add i64 %v29, 1
  store i64 %v30, ptr %v20
  br label %ftop4
fend7:
  store i32 10, ptr @lumen_current_line
  %v31 = load i64, ptr %l.v
  %v32 = load i64, ptr %l.scale
  %v33 = and i64 %v32, 281474976710655
  %v34 = or i64 %v33, 9221401712017801216
  %v35 = call i64 @lumen_to_float_val(i64 %v34)
  %v36 = call i64 @lumen_mul(i64 %v31, i64 %v35)
  %v37 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v38 = call i64 @lumen_add(i64 %v36, i64 %v37)
  %v39 = call i64 @lumen_to_int_val(i64 %v38)
  store i64 %v39, ptr %l.scaled
  store i32 11, ptr @lumen_current_line
  %v40 = load i64, ptr %l.scaled
  %v41 = load i64, ptr %l.scale
  %v42 = and i64 %v41, 281474976710655
  %v43 = or i64 %v42, 9221401712017801216
  %v44 = call i64 @lumen_div(i64 %v40, i64 %v43)
  store i64 %v44, ptr %l.whole
  store i32 12, ptr @lumen_current_line
  %v45 = load i64, ptr %l.scaled
  %v46 = load i64, ptr %l.scale
  %v47 = and i64 %v46, 281474976710655
  %v48 = or i64 %v47, 9221401712017801216
  %v49 = call i64 @lumen_mod(i64 %v45, i64 %v48)
  store i64 %v49, ptr %l.frac
  store i32 13, ptr @lumen_current_line
  %v50 = load i64, ptr %l.frac
  %v51 = call i64 @lumen_to_str(i64 %v50)
  store i64 %v51, ptr %l.fs
  store i32 14, ptr @lumen_current_line
  br label %wtop8
wtop8:
  %v52 = load i64, ptr %l.fs
  %v53 = call i64 @lumen_len(i64 %v52)
  %v54 = call i64 @lumen_from_int(i64 %v53)
  %v55 = load i64, ptr %p1.slot
  %v56 = and i64 %v55, 281474976710655
  %v57 = or i64 %v56, 9221401712017801216
  %v58 = call i64 @lumen_lt(i64 %v54, i64 %v57)
  %v59 = call i32 @lumen_truthy(i64 %v58)
  %v60 = icmp ne i32 %v59, 0
  br i1 %v60, label %wbody9, label %wend10
wbody9:
  %v61 = getelementptr inbounds [2 x i8], ptr @.str32, i64 0, i64 0
  %v62 = call i64 @lumen_str_new(ptr %v61)
  %v63 = load i64, ptr %l.fs
  %v64 = call i64 @lumen_add(i64 %v62, i64 %v63)
  store i64 %v64, ptr %l.fs
  br label %wtop8
wend10:
  store i32 16, ptr @lumen_current_line
  %v65 = load i64, ptr %l.whole
  %v66 = call i64 @lumen_to_str(i64 %v65)
  store i64 %v66, ptr %l.out
  %v67 = load i64, ptr %p1.slot
  %v68 = icmp sgt i64 %v67, 0
  br i1 %v68, label %then12, label %next13
then12:
  %v69 = load i64, ptr %l.out
  %v70 = getelementptr inbounds [2 x i8], ptr @.str33, i64 0, i64 0
  %v71 = call i64 @lumen_str_new(ptr %v70)
  %v72 = call i64 @lumen_add(i64 %v69, i64 %v71)
  %v73 = load i64, ptr %l.fs
  %v74 = call i64 @lumen_add(i64 %v72, i64 %v73)
  store i64 %v74, ptr %l.out
  br label %ifend11
next13:
  br label %ifend11
ifend11:
  %v76 = load i64, ptr %l.neg
  %v77 = call i32 @lumen_truthy(i64 %v76)
  %v78 = icmp ne i32 %v77, 0
  br i1 %v78, label %tern_t14, label %tern_f15
tern_t14:
  %v79 = getelementptr inbounds [2 x i8], ptr @.str34, i64 0, i64 0
  %v80 = call i64 @lumen_str_new(ptr %v79)
  %v81 = load i64, ptr %l.out
  %v82 = call i64 @lumen_add(i64 %v80, i64 %v81)
  store i64 %v82, ptr %v75
  br label %tern_e16
tern_f15:
  %v83 = load i64, ptr %l.out
  store i64 %v83, ptr %v75
  br label %tern_e16
tern_e16:
  %v84 = load i64, ptr %v75
  ret i64 %v84
}

define i64 @lm_pad_left(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %l.out = alloca i64
  %v3 = load i64, ptr %p0.slot
  store i64 %v3, ptr %l.out
  store i32 23, ptr @lumen_current_line
  br label %wtop1
wtop1:
  %v4 = load i64, ptr %l.out
  %v5 = call i64 @lumen_len(i64 %v4)
  %v6 = call i64 @lumen_from_int(i64 %v5)
  %v7 = load i64, ptr %p1.slot
  %v8 = and i64 %v7, 281474976710655
  %v9 = or i64 %v8, 9221401712017801216
  %v10 = call i64 @lumen_lt(i64 %v6, i64 %v9)
  %v11 = call i32 @lumen_truthy(i64 %v10)
  %v12 = icmp ne i32 %v11, 0
  br i1 %v12, label %wbody2, label %wend3
wbody2:
  %v13 = getelementptr inbounds [2 x i8], ptr @.str35, i64 0, i64 0
  %v14 = call i64 @lumen_str_new(ptr %v13)
  %v15 = load i64, ptr %l.out
  %v16 = call i64 @lumen_add(i64 %v14, i64 %v15)
  store i64 %v16, ptr %l.out
  br label %wtop1
wend3:
  %v17 = load i64, ptr %l.out
  ret i64 %v17
}

define i64 @lm_pad_right(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %l.out = alloca i64
  %v3 = load i64, ptr %p0.slot
  store i64 %v3, ptr %l.out
  store i32 29, ptr @lumen_current_line
  br label %wtop1
wtop1:
  %v4 = load i64, ptr %l.out
  %v5 = call i64 @lumen_len(i64 %v4)
  %v6 = call i64 @lumen_from_int(i64 %v5)
  %v7 = load i64, ptr %p1.slot
  %v8 = and i64 %v7, 281474976710655
  %v9 = or i64 %v8, 9221401712017801216
  %v10 = call i64 @lumen_lt(i64 %v6, i64 %v9)
  %v11 = call i32 @lumen_truthy(i64 %v10)
  %v12 = icmp ne i32 %v11, 0
  br i1 %v12, label %wbody2, label %wend3
wbody2:
  %v13 = load i64, ptr %l.out
  %v14 = getelementptr inbounds [2 x i8], ptr @.str36, i64 0, i64 0
  %v15 = call i64 @lumen_str_new(ptr %v14)
  %v16 = call i64 @lumen_add(i64 %v13, i64 %v15)
  store i64 %v16, ptr %l.out
  br label %wtop1
wend3:
  %v17 = load i64, ptr %l.out
  ret i64 %v17
}

define i64 @lm_rule(i64 %a0) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  store i32 34, ptr @lumen_current_line
  %v3 = getelementptr inbounds [2 x i8], ptr @.str37, i64 0, i64 0
  %v4 = call i64 @lumen_str_new(ptr %v3)
  %v5 = load i64, ptr %p0.slot
  %v6 = and i64 %v5, 281474976710655
  %v7 = or i64 %v6, 9221401712017801216
  %v8 = call i64 @lumen_str_repeat(i64 %v4, i64 %v7)
  ret i64 %v8
}

define i64 @lm_banner(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  store i32 37, ptr @lumen_current_line
  %v1 = getelementptr inbounds [1 x i8], ptr @.str38, i64 0, i64 0
  %v2 = call i64 @lumen_str_new(ptr %v1)
  call void @lumen_print(i64 %v2)
  %v3 = call i64 @lumen_nil()
  store i32 38, ptr @lumen_current_line
  %v4 = getelementptr inbounds [2 x i8], ptr @.str39, i64 0, i64 0
  %v5 = call i64 @lumen_str_new(ptr %v4)
  %v6 = call i64 @lumen_from_int(i64 58)
  %v7 = call i64 @lumen_str_repeat(i64 %v5, i64 %v6)
  call void @lumen_print(i64 %v7)
  %v8 = call i64 @lumen_nil()
  store i32 39, ptr @lumen_current_line
  %v9 = getelementptr inbounds [3 x i8], ptr @.str40, i64 0, i64 0
  %v10 = call i64 @lumen_str_new(ptr %v9)
  %v11 = load i64, ptr %p0.slot
  %v12 = call i64 @lumen_add(i64 %v10, i64 %v11)
  call void @lumen_print(i64 %v12)
  %v13 = call i64 @lumen_nil()
  store i32 40, ptr @lumen_current_line
  %v14 = getelementptr inbounds [2 x i8], ptr @.str41, i64 0, i64 0
  %v15 = call i64 @lumen_str_new(ptr %v14)
  %v16 = call i64 @lumen_from_int(i64 58)
  %v17 = call i64 @lumen_str_repeat(i64 %v15, i64 %v16)
  call void @lumen_print(i64 %v17)
  %v18 = call i64 @lumen_nil()
  %v19 = call i64 @lumen_nil()
  ret i64 %v19
}

define i64 @lm_plot_loss(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %l.worst = alloca i64
  %v6 = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l._d0 = alloca i64
  %l.e = alloca i64
  %l.l = alloca i64
  %v49 = alloca i64
  %v51 = alloca i64
  %v52 = alloca i64
  %l._d1 = alloca i64
  %l.n = alloca i64
  %v3 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v3, ptr %l.worst
  %v4 = load i64, ptr %p0.slot
  %v5 = call i64 @lumen_iter_prep(i64 %v4)
  store i64 %v5, ptr %v6
  %v7 = call i64 @lumen_len(i64 %v5)
  store i64 %v7, ptr %v8
  store i64 0, ptr %v9
  br label %ltop1
ltop1:
  %v10 = load i64, ptr %v9
  %v11 = load i64, ptr %v8
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %lbody2, label %lend4
lbody2:
  %v13 = load i64, ptr %v6
  %v14 = call i64 @lumen_list_get(i64 %v13, i64 %v10)
  store i64 %v14, ptr %l._d0
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  %v17 = load i64, ptr %l._d0
  %v18 = call i64 @lumen_from_int(i64 0)
  %v19 = call i64 @lumen_index_get(i64 %v17, i64 %v18)
  store i64 %v19, ptr %l.e
  %v20 = load i64, ptr %l._d0
  %v21 = call i64 @lumen_from_int(i64 1)
  %v22 = call i64 @lumen_index_get(i64 %v20, i64 %v21)
  store i64 %v22, ptr %l.l
  %v23 = load i64, ptr %l.l
  %v24 = load i64, ptr %l.worst
  %v25 = call i64 @lumen_gt(i64 %v23, i64 %v24)
  %v26 = call i32 @lumen_truthy(i64 %v25)
  %v27 = icmp ne i32 %v26, 0
  br i1 %v27, label %then8, label %next9
then8:
  %v28 = load i64, ptr %l.l
  store i64 %v28, ptr %l.worst
  br label %ifend7
next9:
  br label %ifend7
ifend7:
  br label %lcont3
lcont3:
  %v29 = load i64, ptr %v9
  %v30 = add i64 %v29, 1
  store i64 %v30, ptr %v9
  br label %ltop1
lend4:
  store i32 47, ptr @lumen_current_line
  %v31 = getelementptr inbounds [6 x i8], ptr @.str42, i64 0, i64 0
  %v32 = call i64 @lumen_str_new(ptr %v31)
  %v33 = call i64 @lumen_from_int(i64 7)
  %v34 = call i64 @lm_pad_left(i64 %v32, i64 %v33)
  %v35 = getelementptr inbounds [5 x i8], ptr @.str43, i64 0, i64 0
  %v36 = call i64 @lumen_str_new(ptr %v35)
  %v37 = call i64 @lumen_from_int(i64 12)
  %v38 = call i64 @lm_pad_left(i64 %v36, i64 %v37)
  %v39 = call i64 @lumen_add(i64 %v34, i64 %v38)
  %v40 = getelementptr inbounds [9 x i8], ptr @.str44, i64 0, i64 0
  %v41 = call i64 @lumen_str_new(ptr %v40)
  %v42 = call i64 @lumen_add(i64 %v39, i64 %v41)
  call void @lumen_print(i64 %v42)
  %v43 = call i64 @lumen_nil()
  store i32 48, ptr @lumen_current_line
  %v44 = call i64 @lumen_from_int(i64 58)
  %v45 = call i64 @lm_rule(i64 %v44)
  call void @lumen_print(i64 %v45)
  %v46 = call i64 @lumen_nil()
  %v47 = load i64, ptr %p0.slot
  %v48 = call i64 @lumen_iter_prep(i64 %v47)
  store i64 %v48, ptr %v49
  %v50 = call i64 @lumen_len(i64 %v48)
  store i64 %v50, ptr %v51
  store i64 0, ptr %v52
  br label %ltop10
ltop10:
  %v53 = load i64, ptr %v52
  %v54 = load i64, ptr %v51
  %v55 = icmp slt i64 %v53, %v54
  br i1 %v55, label %lbody11, label %lend13
lbody11:
  %v56 = load i64, ptr %v49
  %v57 = call i64 @lumen_list_get(i64 %v56, i64 %v53)
  store i64 %v57, ptr %l._d1
  %v58 = load i64, ptr @lumen_allocs_since_gc
  %v59 = icmp sge i64 %v58, 512
  br i1 %v59, label %gc14, label %gcskip15
gc14:
  call void @lumen_gc_collect()
  br label %gcskip15
gcskip15:
  %v60 = load i64, ptr %l._d1
  %v61 = call i64 @lumen_from_int(i64 0)
  %v62 = call i64 @lumen_index_get(i64 %v60, i64 %v61)
  store i64 %v62, ptr %l.e
  %v63 = load i64, ptr %l._d1
  %v64 = call i64 @lumen_from_int(i64 1)
  %v65 = call i64 @lumen_index_get(i64 %v63, i64 %v64)
  store i64 %v65, ptr %l.l
  %v66 = call i64 @lumen_from_int(i64 0)
  store i64 %v66, ptr %l.n
  %v67 = load i64, ptr %l.worst
  %v68 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v69 = call i64 @lumen_gt(i64 %v67, i64 %v68)
  %v70 = call i32 @lumen_truthy(i64 %v69)
  %v71 = icmp ne i32 %v70, 0
  br i1 %v71, label %then17, label %next18
then17:
  store i32 52, ptr @lumen_current_line
  %v72 = load i64, ptr %l.l
  %v73 = load i64, ptr %l.worst
  %v74 = call i64 @lumen_div(i64 %v72, i64 %v73)
  %v75 = load i64, ptr %p1.slot
  %v76 = and i64 %v75, 281474976710655
  %v77 = or i64 %v76, 9221401712017801216
  %v78 = call i64 @lumen_to_float_val(i64 %v77)
  %v79 = call i64 @lumen_mul(i64 %v74, i64 %v78)
  %v80 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v81 = call i64 @lumen_add(i64 %v79, i64 %v80)
  %v82 = call i64 @lumen_to_int_val(i64 %v81)
  store i64 %v82, ptr %l.n
  br label %ifend16
next18:
  br label %ifend16
ifend16:
  store i32 53, ptr @lumen_current_line
  %v83 = load i64, ptr %l.e
  %v84 = call i64 @lumen_to_str(i64 %v83)
  %v85 = call i64 @lumen_from_int(i64 7)
  %v86 = call i64 @lm_pad_left(i64 %v84, i64 %v85)
  %v87 = load i64, ptr %l.l
  %v88 = call i64 @lumen_from_int(i64 6)
  %v89 = call i64 @lm_fixed(i64 %v87, i64 %v88)
  %v90 = call i64 @lumen_from_int(i64 12)
  %v91 = call i64 @lm_pad_left(i64 %v89, i64 %v90)
  %v92 = call i64 @lumen_add(i64 %v86, i64 %v91)
  %v93 = getelementptr inbounds [4 x i8], ptr @.str45, i64 0, i64 0
  %v94 = call i64 @lumen_str_new(ptr %v93)
  %v95 = call i64 @lumen_add(i64 %v92, i64 %v94)
  %v96 = getelementptr inbounds [2 x i8], ptr @.str46, i64 0, i64 0
  %v97 = call i64 @lumen_str_new(ptr %v96)
  %v98 = load i64, ptr %l.n
  %v99 = call i64 @lumen_str_repeat(i64 %v97, i64 %v98)
  %v100 = call i64 @lumen_add(i64 %v95, i64 %v99)
  call void @lumen_print(i64 %v100)
  %v101 = call i64 @lumen_nil()
  br label %lcont12
lcont12:
  %v102 = load i64, ptr %v52
  %v103 = add i64 %v102, 1
  store i64 %v103, ptr %v52
  br label %ltop10
lend13:
  %v104 = call i64 @lumen_nil()
  ret i64 %v104
}

define i64 @lm_xor_inputs() {
entry:
  %v2 = alloca i64
  %v4 = alloca i64
  %v12 = alloca i64
  %v20 = alloca i64
  %v28 = alloca i64
  store i32 56, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 4)
  store i64 %v1, ptr %v2
  %v3 = call i64 @lumen_list_new(i64 2)
  store i64 %v3, ptr %v4
  %v5 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v6 = load i64, ptr %v4
  call void @lumen_list_push(i64 %v6, i64 %v5)
  %v7 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v8 = load i64, ptr %v4
  call void @lumen_list_push(i64 %v8, i64 %v7)
  %v9 = load i64, ptr %v4
  %v10 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v10, i64 %v9)
  %v11 = call i64 @lumen_list_new(i64 2)
  store i64 %v11, ptr %v12
  %v13 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v14 = load i64, ptr %v12
  call void @lumen_list_push(i64 %v14, i64 %v13)
  %v15 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v16 = load i64, ptr %v12
  call void @lumen_list_push(i64 %v16, i64 %v15)
  %v17 = load i64, ptr %v12
  %v18 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v18, i64 %v17)
  %v19 = call i64 @lumen_list_new(i64 2)
  store i64 %v19, ptr %v20
  %v21 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v22 = load i64, ptr %v20
  call void @lumen_list_push(i64 %v22, i64 %v21)
  %v23 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v24 = load i64, ptr %v20
  call void @lumen_list_push(i64 %v24, i64 %v23)
  %v25 = load i64, ptr %v20
  %v26 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v26, i64 %v25)
  %v27 = call i64 @lumen_list_new(i64 2)
  store i64 %v27, ptr %v28
  %v29 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v30 = load i64, ptr %v28
  call void @lumen_list_push(i64 %v30, i64 %v29)
  %v31 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v32 = load i64, ptr %v28
  call void @lumen_list_push(i64 %v32, i64 %v31)
  %v33 = load i64, ptr %v28
  %v34 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v34, i64 %v33)
  %v35 = load i64, ptr %v2
  ret i64 %v35
}

define i64 @lm_xor_targets() {
entry:
  %v2 = alloca i64
  %v4 = alloca i64
  %v10 = alloca i64
  %v16 = alloca i64
  %v22 = alloca i64
  store i32 59, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 4)
  store i64 %v1, ptr %v2
  %v3 = call i64 @lumen_list_new(i64 1)
  store i64 %v3, ptr %v4
  %v5 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v6 = load i64, ptr %v4
  call void @lumen_list_push(i64 %v6, i64 %v5)
  %v7 = load i64, ptr %v4
  %v8 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v8, i64 %v7)
  %v9 = call i64 @lumen_list_new(i64 1)
  store i64 %v9, ptr %v10
  %v11 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v12 = load i64, ptr %v10
  call void @lumen_list_push(i64 %v12, i64 %v11)
  %v13 = load i64, ptr %v10
  %v14 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v14, i64 %v13)
  %v15 = call i64 @lumen_list_new(i64 1)
  store i64 %v15, ptr %v16
  %v17 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v18 = load i64, ptr %v16
  call void @lumen_list_push(i64 %v18, i64 %v17)
  %v19 = load i64, ptr %v16
  %v20 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v20, i64 %v19)
  %v21 = call i64 @lumen_list_new(i64 1)
  store i64 %v21, ptr %v22
  %v23 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v24 = load i64, ptr %v22
  call void @lumen_list_push(i64 %v24, i64 %v23)
  %v25 = load i64, ptr %v22
  %v26 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v26, i64 %v25)
  %v27 = load i64, ptr %v2
  ret i64 %v27
}

define i64 @lm_demo_xor() {
entry:
  %l.xs = alloca i64
  %l.ys = alloca i64
  %v7 = alloca i64
  %v16 = alloca i64
  %l.model = alloca i64
  %l.history = alloca i64
  store i32 62, ptr @lumen_current_line
  %v1 = getelementptr inbounds [25 x i8], ptr @.str47, i64 0, i64 0
  %v2 = call i64 @lumen_str_new(ptr %v1)
  %v3 = call i64 @lm_banner(i64 %v2)
  store i32 64, ptr @lumen_current_line
  %v4 = call i64 @lm_xor_inputs()
  store i64 %v4, ptr %l.xs
  store i32 65, ptr @lumen_current_line
  %v5 = call i64 @lm_xor_targets()
  store i64 %v5, ptr %l.ys
  store i32 66, ptr @lumen_current_line
  %v6 = call i64 @lumen_list_new(i64 3)
  store i64 %v6, ptr %v7
  %v8 = call i64 @lumen_from_int(i64 2)
  %v9 = load i64, ptr %v7
  call void @lumen_list_push(i64 %v9, i64 %v8)
  %v10 = call i64 @lumen_from_int(i64 4)
  %v11 = load i64, ptr %v7
  call void @lumen_list_push(i64 %v11, i64 %v10)
  %v12 = call i64 @lumen_from_int(i64 1)
  %v13 = load i64, ptr %v7
  call void @lumen_list_push(i64 %v13, i64 %v12)
  %v14 = load i64, ptr %v7
  %v15 = call i64 @lumen_list_new(i64 2)
  store i64 %v15, ptr %v16
  %v17 = getelementptr inbounds [5 x i8], ptr @.str48, i64 0, i64 0
  %v18 = call i64 @lumen_str_new(ptr %v17)
  %v19 = load i64, ptr %v16
  call void @lumen_list_push(i64 %v19, i64 %v18)
  %v20 = getelementptr inbounds [8 x i8], ptr @.str49, i64 0, i64 0
  %v21 = call i64 @lumen_str_new(ptr %v20)
  %v22 = load i64, ptr %v16
  call void @lumen_list_push(i64 %v22, i64 %v21)
  %v23 = load i64, ptr %v16
  %v24 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v25 = call i64 @lm_new_net(i64 %v14, i64 %v23, i64 %v24)
  store i64 %v25, ptr %l.model
  store i32 70, ptr @lumen_current_line
  %v26 = getelementptr inbounds [14 x i8], ptr @.str50, i64 0, i64 0
  %v27 = call i64 @lumen_str_new(ptr %v26)
  %v28 = load i64, ptr %l.model
  %v29 = call i64 @lm_Net__shape(i64 %v28)
  %v30 = call i64 @lumen_add(i64 %v27, i64 %v29)
  call void @lumen_print(i64 %v30)
  %v31 = call i64 @lumen_nil()
  store i32 71, ptr @lumen_current_line
  %v32 = getelementptr inbounds [14 x i8], ptr @.str51, i64 0, i64 0
  %v33 = call i64 @lumen_str_new(ptr %v32)
  %v34 = load i64, ptr %l.model
  %v35 = call i64 @lm_Net__param_count(i64 %v34)
  %v36 = call i64 @lumen_to_str(i64 %v35)
  %v37 = call i64 @lumen_add(i64 %v33, i64 %v36)
  call void @lumen_print(i64 %v37)
  %v38 = call i64 @lumen_nil()
  store i32 72, ptr @lumen_current_line
  %v39 = getelementptr inbounds [1 x i8], ptr @.str52, i64 0, i64 0
  %v40 = call i64 @lumen_str_new(ptr %v39)
  call void @lumen_print(i64 %v40)
  %v41 = call i64 @lumen_nil()
  store i32 73, ptr @lumen_current_line
  %v42 = getelementptr inbounds [19 x i8], ptr @.str53, i64 0, i64 0
  %v43 = call i64 @lumen_str_new(ptr %v42)
  call void @lumen_print(i64 %v43)
  %v44 = call i64 @lumen_nil()
  store i32 74, ptr @lumen_current_line
  %v45 = load i64, ptr %l.model
  %v46 = load i64, ptr %l.xs
  %v47 = load i64, ptr %l.ys
  %v48 = call i64 @lm_show_xor_table(i64 %v45, i64 %v46, i64 %v47)
  store i32 76, ptr @lumen_current_line
  %v49 = load i64, ptr %l.model
  %v50 = load i64, ptr %l.xs
  %v51 = load i64, ptr %l.ys
  %v52 = call i64 @lumen_from_int(i64 4000)
  %v53 = call i64 @lumen_from_int(i64 250)
  %v54 = call i64 @lm_Net__fit(i64 %v49, i64 %v50, i64 %v51, i64 %v52, i64 %v53)
  store i64 %v54, ptr %l.history
  store i32 77, ptr @lumen_current_line
  %v55 = getelementptr inbounds [1 x i8], ptr @.str54, i64 0, i64 0
  %v56 = call i64 @lumen_str_new(ptr %v55)
  call void @lumen_print(i64 %v56)
  %v57 = call i64 @lumen_nil()
  store i32 78, ptr @lumen_current_line
  %v58 = load i64, ptr %l.history
  %v59 = call i64 @lumen_from_int(i64 34)
  %v60 = call i64 @lm_plot_loss(i64 %v58, i64 %v59)
  store i32 80, ptr @lumen_current_line
  %v61 = getelementptr inbounds [1 x i8], ptr @.str55, i64 0, i64 0
  %v62 = call i64 @lumen_str_new(ptr %v61)
  call void @lumen_print(i64 %v62)
  %v63 = call i64 @lumen_nil()
  store i32 81, ptr @lumen_current_line
  %v64 = getelementptr inbounds [18 x i8], ptr @.str56, i64 0, i64 0
  %v65 = call i64 @lumen_str_new(ptr %v64)
  call void @lumen_print(i64 %v65)
  %v66 = call i64 @lumen_nil()
  store i32 82, ptr @lumen_current_line
  %v67 = load i64, ptr %l.model
  %v68 = load i64, ptr %l.xs
  %v69 = load i64, ptr %l.ys
  %v70 = call i64 @lm_show_xor_table(i64 %v67, i64 %v68, i64 %v69)
  store i32 83, ptr @lumen_current_line
  %v71 = getelementptr inbounds [1 x i8], ptr @.str57, i64 0, i64 0
  %v72 = call i64 @lumen_str_new(ptr %v71)
  call void @lumen_print(i64 %v72)
  %v73 = call i64 @lumen_nil()
  store i32 84, ptr @lumen_current_line
  %v74 = getelementptr inbounds [14 x i8], ptr @.str58, i64 0, i64 0
  %v75 = call i64 @lumen_str_new(ptr %v74)
  %v76 = load i64, ptr %l.model
  %v77 = load i64, ptr %l.xs
  %v78 = load i64, ptr %l.ys
  %v79 = call i64 @lm_Net__accuracy(i64 %v76, i64 %v77, i64 %v78)
  %v80 = call i64 @lumen_from_double(double 0x4059000000000000)
  %v81 = call i64 @lumen_mul(i64 %v79, i64 %v80)
  %v82 = call i64 @lumen_from_int(i64 1)
  %v83 = call i64 @lm_fixed(i64 %v81, i64 %v82)
  %v84 = call i64 @lumen_add(i64 %v75, i64 %v83)
  %v85 = getelementptr inbounds [2 x i8], ptr @.str59, i64 0, i64 0
  %v86 = call i64 @lumen_str_new(ptr %v85)
  %v87 = call i64 @lumen_add(i64 %v84, i64 %v86)
  call void @lumen_print(i64 %v87)
  %v88 = call i64 @lumen_nil()
  %v89 = call i64 @lumen_nil()
  ret i64 %v89
}

define i64 @lm_show_xor_table(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %v39 = alloca i64
  %v40 = alloca i64
  %l.i = alloca i64
  %l.out = alloca i64
  %l.want = alloca i64
  %l.got = alloca i64
  %v63 = alloca i64
  %l.bit = alloca i64
  %v72 = alloca i64
  %l.mark = alloca i64
  store i32 87, ptr @lumen_current_line
  %v1 = getelementptr inbounds [5 x i8], ptr @.str60, i64 0, i64 0
  %v2 = call i64 @lumen_str_new(ptr %v1)
  %v3 = getelementptr inbounds [2 x i8], ptr @.str61, i64 0, i64 0
  %v4 = call i64 @lumen_str_new(ptr %v3)
  %v5 = call i64 @lumen_from_int(i64 4)
  %v6 = call i64 @lm_pad_right(i64 %v4, i64 %v5)
  %v7 = call i64 @lumen_add(i64 %v2, i64 %v6)
  %v8 = getelementptr inbounds [2 x i8], ptr @.str62, i64 0, i64 0
  %v9 = call i64 @lumen_str_new(ptr %v8)
  %v10 = call i64 @lumen_from_int(i64 4)
  %v11 = call i64 @lm_pad_right(i64 %v9, i64 %v10)
  %v12 = call i64 @lumen_add(i64 %v7, i64 %v11)
  %v13 = getelementptr inbounds [7 x i8], ptr @.str63, i64 0, i64 0
  %v14 = call i64 @lumen_str_new(ptr %v13)
  %v15 = call i64 @lumen_from_int(i64 9)
  %v16 = call i64 @lm_pad_right(i64 %v14, i64 %v15)
  %v17 = call i64 @lumen_add(i64 %v12, i64 %v16)
  %v18 = getelementptr inbounds [7 x i8], ptr @.str64, i64 0, i64 0
  %v19 = call i64 @lumen_str_new(ptr %v18)
  %v20 = call i64 @lumen_from_int(i64 10)
  %v21 = call i64 @lm_pad_right(i64 %v19, i64 %v20)
  %v22 = call i64 @lumen_add(i64 %v17, i64 %v21)
  %v23 = getelementptr inbounds [8 x i8], ptr @.str65, i64 0, i64 0
  %v24 = call i64 @lumen_str_new(ptr %v23)
  %v25 = call i64 @lumen_add(i64 %v22, i64 %v24)
  call void @lumen_print(i64 %v25)
  %v26 = call i64 @lumen_nil()
  store i32 89, ptr @lumen_current_line
  %v27 = getelementptr inbounds [5 x i8], ptr @.str66, i64 0, i64 0
  %v28 = call i64 @lumen_str_new(ptr %v27)
  %v29 = call i64 @lumen_from_int(i64 40)
  %v30 = call i64 @lm_rule(i64 %v29)
  %v31 = call i64 @lumen_add(i64 %v28, i64 %v30)
  call void @lumen_print(i64 %v31)
  %v32 = call i64 @lumen_nil()
  store i32 90, ptr @lumen_current_line
  %v33 = call i64 @lumen_from_int(i64 0)
  %v34 = load i64, ptr %p1.slot
  %v35 = call i64 @lumen_len(i64 %v34)
  %v36 = call i64 @lumen_from_int(i64 %v35)
  %v37 = call i64 @lumen_to_int(i64 %v33)
  %v38 = call i64 @lumen_to_int(i64 %v36)
  store i64 %v37, ptr %v39
  store i64 %v38, ptr %v40
  br label %ftop1
ftop1:
  %v41 = load i64, ptr %v39
  %v42 = load i64, ptr %v40
  %v43 = icmp slt i64 %v41, %v42
  br i1 %v43, label %fbody2, label %fend4
fbody2:
  store i64 %v41, ptr %l.i
  %v44 = load i64, ptr @lumen_allocs_since_gc
  %v45 = icmp sge i64 %v44, 512
  br i1 %v45, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 91, ptr @lumen_current_line
  %v46 = load i64, ptr %p0.slot
  %v47 = load i64, ptr %p1.slot
  %v48 = load i64, ptr %l.i
  %v49 = and i64 %v48, 281474976710655
  %v50 = or i64 %v49, 9221401712017801216
  %v51 = call i64 @lumen_index_get(i64 %v47, i64 %v50)
  %v52 = call i64 @lm_Net__predict(i64 %v46, i64 %v51)
  store i64 %v52, ptr %l.out
  store i32 92, ptr @lumen_current_line
  %v53 = load i64, ptr %p2.slot
  %v54 = load i64, ptr %l.i
  %v55 = and i64 %v54, 281474976710655
  %v56 = or i64 %v55, 9221401712017801216
  %v57 = call i64 @lumen_index_get(i64 %v53, i64 %v56)
  %v58 = call i64 @lumen_from_int(i64 0)
  %v59 = call i64 @lumen_index_get(i64 %v57, i64 %v58)
  store i64 %v59, ptr %l.want
  store i32 93, ptr @lumen_current_line
  %v60 = load i64, ptr %l.out
  %v61 = call i64 @lumen_from_int(i64 0)
  %v62 = call i64 @lumen_index_get(i64 %v60, i64 %v61)
  store i64 %v62, ptr %l.got
  %v64 = load i64, ptr %l.got
  %v65 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v66 = call i64 @lumen_ge(i64 %v64, i64 %v65)
  %v67 = call i32 @lumen_truthy(i64 %v66)
  %v68 = icmp ne i32 %v67, 0
  br i1 %v68, label %tern_t7, label %tern_f8
tern_t7:
  %v69 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v69, ptr %v63
  br label %tern_e9
tern_f8:
  %v70 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v70, ptr %v63
  br label %tern_e9
tern_e9:
  %v71 = load i64, ptr %v63
  store i64 %v71, ptr %l.bit
  %v73 = load i64, ptr %l.bit
  %v74 = load i64, ptr %l.want
  %v75 = call i64 @lumen_eq(i64 %v73, i64 %v74)
  %v76 = call i32 @lumen_truthy(i64 %v75)
  %v77 = icmp ne i32 %v76, 0
  br i1 %v77, label %tern_t10, label %tern_f11
tern_t10:
  %v78 = getelementptr inbounds [3 x i8], ptr @.str67, i64 0, i64 0
  %v79 = call i64 @lumen_str_new(ptr %v78)
  store i64 %v79, ptr %v72
  br label %tern_e12
tern_f11:
  %v80 = getelementptr inbounds [6 x i8], ptr @.str68, i64 0, i64 0
  %v81 = call i64 @lumen_str_new(ptr %v80)
  store i64 %v81, ptr %v72
  br label %tern_e12
tern_e12:
  %v82 = load i64, ptr %v72
  store i64 %v82, ptr %l.mark
  store i32 96, ptr @lumen_current_line
  %v83 = getelementptr inbounds [5 x i8], ptr @.str69, i64 0, i64 0
  %v84 = call i64 @lumen_str_new(ptr %v83)
  %v85 = load i64, ptr %p1.slot
  %v86 = load i64, ptr %l.i
  %v87 = and i64 %v86, 281474976710655
  %v88 = or i64 %v87, 9221401712017801216
  %v89 = call i64 @lumen_index_get(i64 %v85, i64 %v88)
  %v90 = call i64 @lumen_from_int(i64 0)
  %v91 = call i64 @lumen_index_get(i64 %v89, i64 %v90)
  %v92 = call i64 @lumen_from_int(i64 0)
  %v93 = call i64 @lm_fixed(i64 %v91, i64 %v92)
  %v94 = call i64 @lumen_from_int(i64 4)
  %v95 = call i64 @lm_pad_right(i64 %v93, i64 %v94)
  %v96 = call i64 @lumen_add(i64 %v84, i64 %v95)
  %v97 = load i64, ptr %p1.slot
  %v98 = load i64, ptr %l.i
  %v99 = and i64 %v98, 281474976710655
  %v100 = or i64 %v99, 9221401712017801216
  %v101 = call i64 @lumen_index_get(i64 %v97, i64 %v100)
  %v102 = call i64 @lumen_from_int(i64 1)
  %v103 = call i64 @lumen_index_get(i64 %v101, i64 %v102)
  %v104 = call i64 @lumen_from_int(i64 0)
  %v105 = call i64 @lm_fixed(i64 %v103, i64 %v104)
  %v106 = call i64 @lumen_from_int(i64 4)
  %v107 = call i64 @lm_pad_right(i64 %v105, i64 %v106)
  %v108 = call i64 @lumen_add(i64 %v96, i64 %v107)
  %v109 = load i64, ptr %l.want
  %v110 = call i64 @lumen_from_int(i64 0)
  %v111 = call i64 @lm_fixed(i64 %v109, i64 %v110)
  %v112 = call i64 @lumen_from_int(i64 9)
  %v113 = call i64 @lm_pad_right(i64 %v111, i64 %v112)
  %v114 = call i64 @lumen_add(i64 %v108, i64 %v113)
  %v115 = load i64, ptr %l.got
  %v116 = call i64 @lumen_from_int(i64 4)
  %v117 = call i64 @lm_fixed(i64 %v115, i64 %v116)
  %v118 = call i64 @lumen_from_int(i64 10)
  %v119 = call i64 @lm_pad_right(i64 %v117, i64 %v118)
  %v120 = call i64 @lumen_add(i64 %v114, i64 %v119)
  %v121 = load i64, ptr %l.mark
  %v122 = call i64 @lumen_add(i64 %v120, i64 %v121)
  call void @lumen_print(i64 %v122)
  %v123 = call i64 @lumen_nil()
  br label %fcont3
fcont3:
  %v124 = load i64, ptr %v39
  %v125 = add i64 %v124, 1
  store i64 %v125, ptr %v39
  br label %ftop1
fend4:
  %v126 = call i64 @lumen_nil()
  ret i64 %v126
}

define i64 @lm_digit_glyphs() {
entry:
  %v2 = alloca i64
  %v6 = alloca i64
  %v27 = alloca i64
  %v48 = alloca i64
  store i32 105, ptr @lumen_current_line
  %v1 = call i64 @lumen_map_new()
  store i64 %v1, ptr %v2
  %v3 = getelementptr inbounds [2 x i8], ptr @.str70, i64 0, i64 0
  %v4 = call i64 @lumen_str_new(ptr %v3)
  %v5 = call i64 @lumen_list_new(i64 5)
  store i64 %v5, ptr %v6
  %v7 = getelementptr inbounds [6 x i8], ptr @.str71, i64 0, i64 0
  %v8 = call i64 @lumen_str_new(ptr %v7)
  %v9 = load i64, ptr %v6
  call void @lumen_list_push(i64 %v9, i64 %v8)
  %v10 = getelementptr inbounds [6 x i8], ptr @.str72, i64 0, i64 0
  %v11 = call i64 @lumen_str_new(ptr %v10)
  %v12 = load i64, ptr %v6
  call void @lumen_list_push(i64 %v12, i64 %v11)
  %v13 = getelementptr inbounds [6 x i8], ptr @.str73, i64 0, i64 0
  %v14 = call i64 @lumen_str_new(ptr %v13)
  %v15 = load i64, ptr %v6
  call void @lumen_list_push(i64 %v15, i64 %v14)
  %v16 = getelementptr inbounds [6 x i8], ptr @.str74, i64 0, i64 0
  %v17 = call i64 @lumen_str_new(ptr %v16)
  %v18 = load i64, ptr %v6
  call void @lumen_list_push(i64 %v18, i64 %v17)
  %v19 = getelementptr inbounds [6 x i8], ptr @.str75, i64 0, i64 0
  %v20 = call i64 @lumen_str_new(ptr %v19)
  %v21 = load i64, ptr %v6
  call void @lumen_list_push(i64 %v21, i64 %v20)
  %v22 = load i64, ptr %v6
  %v23 = load i64, ptr %v2
  call void @lumen_map_set(i64 %v23, i64 %v4, i64 %v22)
  %v24 = getelementptr inbounds [2 x i8], ptr @.str76, i64 0, i64 0
  %v25 = call i64 @lumen_str_new(ptr %v24)
  %v26 = call i64 @lumen_list_new(i64 5)
  store i64 %v26, ptr %v27
  %v28 = getelementptr inbounds [6 x i8], ptr @.str77, i64 0, i64 0
  %v29 = call i64 @lumen_str_new(ptr %v28)
  %v30 = load i64, ptr %v27
  call void @lumen_list_push(i64 %v30, i64 %v29)
  %v31 = getelementptr inbounds [6 x i8], ptr @.str78, i64 0, i64 0
  %v32 = call i64 @lumen_str_new(ptr %v31)
  %v33 = load i64, ptr %v27
  call void @lumen_list_push(i64 %v33, i64 %v32)
  %v34 = getelementptr inbounds [6 x i8], ptr @.str79, i64 0, i64 0
  %v35 = call i64 @lumen_str_new(ptr %v34)
  %v36 = load i64, ptr %v27
  call void @lumen_list_push(i64 %v36, i64 %v35)
  %v37 = getelementptr inbounds [6 x i8], ptr @.str80, i64 0, i64 0
  %v38 = call i64 @lumen_str_new(ptr %v37)
  %v39 = load i64, ptr %v27
  call void @lumen_list_push(i64 %v39, i64 %v38)
  %v40 = getelementptr inbounds [6 x i8], ptr @.str81, i64 0, i64 0
  %v41 = call i64 @lumen_str_new(ptr %v40)
  %v42 = load i64, ptr %v27
  call void @lumen_list_push(i64 %v42, i64 %v41)
  %v43 = load i64, ptr %v27
  %v44 = load i64, ptr %v2
  call void @lumen_map_set(i64 %v44, i64 %v25, i64 %v43)
  %v45 = getelementptr inbounds [2 x i8], ptr @.str82, i64 0, i64 0
  %v46 = call i64 @lumen_str_new(ptr %v45)
  %v47 = call i64 @lumen_list_new(i64 5)
  store i64 %v47, ptr %v48
  %v49 = getelementptr inbounds [6 x i8], ptr @.str83, i64 0, i64 0
  %v50 = call i64 @lumen_str_new(ptr %v49)
  %v51 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v51, i64 %v50)
  %v52 = getelementptr inbounds [6 x i8], ptr @.str84, i64 0, i64 0
  %v53 = call i64 @lumen_str_new(ptr %v52)
  %v54 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v54, i64 %v53)
  %v55 = getelementptr inbounds [6 x i8], ptr @.str85, i64 0, i64 0
  %v56 = call i64 @lumen_str_new(ptr %v55)
  %v57 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v57, i64 %v56)
  %v58 = getelementptr inbounds [6 x i8], ptr @.str86, i64 0, i64 0
  %v59 = call i64 @lumen_str_new(ptr %v58)
  %v60 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v60, i64 %v59)
  %v61 = getelementptr inbounds [6 x i8], ptr @.str87, i64 0, i64 0
  %v62 = call i64 @lumen_str_new(ptr %v61)
  %v63 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v63, i64 %v62)
  %v64 = load i64, ptr %v48
  %v65 = load i64, ptr %v2
  call void @lumen_map_set(i64 %v65, i64 %v46, i64 %v64)
  %v66 = load i64, ptr %v2
  ret i64 %v66
}

define i64 @lm_glyph_to_vector(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %v2 = alloca i64
  %l.v = alloca i64
  %v6 = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.row = alloca i64
  %v19 = alloca i64
  %v21 = alloca i64
  %v22 = alloca i64
  %l.ch = alloca i64
  %v31 = alloca i64
  store i32 130, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 0)
  store i64 %v1, ptr %v2
  %v3 = load i64, ptr %v2
  store i64 %v3, ptr %l.v
  %v4 = load i64, ptr %p0.slot
  %v5 = call i64 @lumen_iter_prep(i64 %v4)
  store i64 %v5, ptr %v6
  %v7 = call i64 @lumen_len(i64 %v5)
  store i64 %v7, ptr %v8
  store i64 0, ptr %v9
  br label %ltop1
ltop1:
  %v10 = load i64, ptr %v9
  %v11 = load i64, ptr %v8
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %lbody2, label %lend4
lbody2:
  %v13 = load i64, ptr %v6
  %v14 = call i64 @lumen_list_get(i64 %v13, i64 %v10)
  store i64 %v14, ptr %l.row
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  %v17 = load i64, ptr %l.row
  %v18 = call i64 @lumen_iter_prep(i64 %v17)
  store i64 %v18, ptr %v19
  %v20 = call i64 @lumen_len(i64 %v18)
  store i64 %v20, ptr %v21
  store i64 0, ptr %v22
  br label %ltop7
ltop7:
  %v23 = load i64, ptr %v22
  %v24 = load i64, ptr %v21
  %v25 = icmp slt i64 %v23, %v24
  br i1 %v25, label %lbody8, label %lend10
lbody8:
  %v26 = load i64, ptr %v19
  %v27 = call i64 @lumen_list_get(i64 %v26, i64 %v23)
  store i64 %v27, ptr %l.ch
  %v28 = load i64, ptr @lumen_allocs_since_gc
  %v29 = icmp sge i64 %v28, 512
  br i1 %v29, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 133, ptr @lumen_current_line
  %v30 = load i64, ptr %l.v
  %v32 = load i64, ptr %l.ch
  %v33 = getelementptr inbounds [2 x i8], ptr @.str88, i64 0, i64 0
  %v34 = call i64 @lumen_str_new(ptr %v33)
  %v35 = call i64 @lumen_eq(i64 %v32, i64 %v34)
  %v36 = call i32 @lumen_truthy(i64 %v35)
  %v37 = icmp ne i32 %v36, 0
  br i1 %v37, label %tern_t13, label %tern_f14
tern_t13:
  %v38 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v38, ptr %v31
  br label %tern_e15
tern_f14:
  %v39 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v39, ptr %v31
  br label %tern_e15
tern_e15:
  %v40 = load i64, ptr %v31
  %v41 = call i64 @lumen_list_push(i64 %v30, i64 %v40)
  br label %lcont9
lcont9:
  %v42 = load i64, ptr %v22
  %v43 = add i64 %v42, 1
  store i64 %v43, ptr %v22
  br label %ltop7
lend10:
  br label %lcont3
lcont3:
  %v44 = load i64, ptr %v9
  %v45 = add i64 %v44, 1
  store i64 %v45, ptr %v9
  br label %ltop1
lend4:
  %v46 = load i64, ptr %l.v
  ret i64 %v46
}

define i64 @lm_one_hot(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  %v1 = shl i64 %a0, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %l.__lc_acc_3 = alloca i64
  %v9 = alloca i64
  %v10 = alloca i64
  %l.j = alloca i64
  %v18 = alloca i64
  store i32 137, ptr @lumen_current_line
  %v4 = call i64 @lumen_list_new(i64 0)
  store i64 %v4, ptr %l.__lc_acc_3
  %v5 = call i64 @lumen_from_int(i64 0)
  %v6 = load i64, ptr %p1.slot
  %v7 = call i64 @lumen_to_int(i64 %v5)
  %v8 = call i64 @lumen_to_int(i64 %v6)
  store i64 %v7, ptr %v9
  store i64 %v8, ptr %v10
  br label %ftop1
ftop1:
  %v11 = load i64, ptr %v9
  %v12 = load i64, ptr %v10
  %v13 = icmp slt i64 %v11, %v12
  br i1 %v13, label %fbody2, label %fend4
fbody2:
  %v14 = call i64 @lumen_from_int(i64 %v11)
  store i64 %v14, ptr %l.j
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  %v17 = load i64, ptr %l.__lc_acc_3
  %v19 = load i64, ptr %l.j
  %v20 = load i64, ptr %p0.slot
  %v21 = and i64 %v20, 281474976710655
  %v22 = or i64 %v21, 9221401712017801216
  %v23 = call i64 @lumen_eq(i64 %v19, i64 %v22)
  %v24 = call i32 @lumen_truthy(i64 %v23)
  %v25 = icmp ne i32 %v24, 0
  br i1 %v25, label %tern_t7, label %tern_f8
tern_t7:
  %v26 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v26, ptr %v18
  br label %tern_e9
tern_f8:
  %v27 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v27, ptr %v18
  br label %tern_e9
tern_e9:
  %v28 = load i64, ptr %v18
  %v29 = call i64 @lumen_list_push(i64 %v17, i64 %v28)
  br label %fcont3
fcont3:
  %v30 = load i64, ptr %v9
  %v31 = add i64 %v30, 1
  store i64 %v31, ptr %v9
  br label %ftop1
fend4:
  %v32 = load i64, ptr %l.__lc_acc_3
  ret i64 %v32
}

define i64 @lm_add_noise(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %l.__lc_acc_3 = alloca i64
  %v7 = alloca i64
  %v9 = alloca i64
  %v10 = alloca i64
  %l.x = alloca i64
  %l.out = alloca i64
  %v30 = alloca i64
  %v31 = alloca i64
  %l.i = alloca i64
  %l.idx = alloca i64
  store i32 140, ptr @lumen_current_line
  %v4 = call i64 @lumen_list_new(i64 0)
  store i64 %v4, ptr %l.__lc_acc_3
  %v5 = load i64, ptr %p0.slot
  %v6 = call i64 @lumen_iter_prep(i64 %v5)
  store i64 %v6, ptr %v7
  %v8 = call i64 @lumen_len(i64 %v6)
  store i64 %v8, ptr %v9
  store i64 0, ptr %v10
  br label %ltop1
ltop1:
  %v11 = load i64, ptr %v10
  %v12 = load i64, ptr %v9
  %v13 = icmp slt i64 %v11, %v12
  br i1 %v13, label %lbody2, label %lend4
lbody2:
  %v14 = load i64, ptr %v7
  %v15 = call i64 @lumen_list_get(i64 %v14, i64 %v11)
  store i64 %v15, ptr %l.x
  %v16 = load i64, ptr @lumen_allocs_since_gc
  %v17 = icmp sge i64 %v16, 512
  br i1 %v17, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  %v18 = load i64, ptr %l.__lc_acc_3
  %v19 = load i64, ptr %l.x
  %v20 = call i64 @lumen_list_push(i64 %v18, i64 %v19)
  br label %lcont3
lcont3:
  %v21 = load i64, ptr %v10
  %v22 = add i64 %v21, 1
  store i64 %v22, ptr %v10
  br label %ltop1
lend4:
  %v23 = load i64, ptr %l.__lc_acc_3
  store i64 %v23, ptr %l.out
  %v24 = call i64 @lumen_from_int(i64 0)
  %v25 = load i64, ptr %p1.slot
  %v26 = and i64 %v25, 281474976710655
  %v27 = or i64 %v26, 9221401712017801216
  %v28 = call i64 @lumen_to_int(i64 %v24)
  %v29 = call i64 @lumen_to_int(i64 %v27)
  store i64 %v28, ptr %v30
  store i64 %v29, ptr %v31
  br label %ftop7
ftop7:
  %v32 = load i64, ptr %v30
  %v33 = load i64, ptr %v31
  %v34 = icmp slt i64 %v32, %v33
  br i1 %v34, label %fbody8, label %fend10
fbody8:
  store i64 %v32, ptr %l.i
  %v35 = load i64, ptr @lumen_allocs_since_gc
  %v36 = icmp sge i64 %v35, 512
  br i1 %v36, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 142, ptr @lumen_current_line
  %v37 = call i64 @lumen_from_int(i64 0)
  %v38 = load i64, ptr %l.out
  %v39 = call i64 @lumen_len(i64 %v38)
  %v40 = call i64 @lumen_from_int(i64 %v39)
  %v41 = call i64 @lumen_from_int(i64 1)
  %v42 = call i64 @lumen_sub(i64 %v40, i64 %v41)
  %v43 = call i64 @lumen_rand_int(i64 %v37, i64 %v42)
  store i64 %v43, ptr %l.idx
  store i32 143, ptr @lumen_current_line
  %v44 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  %v45 = load i64, ptr %l.out
  %v46 = load i64, ptr %l.idx
  %v47 = call i64 @lumen_index_get(i64 %v45, i64 %v46)
  %v48 = call i64 @lumen_sub(i64 %v44, i64 %v47)
  %v49 = load i64, ptr %l.out
  %v50 = load i64, ptr %l.idx
  call void @lumen_index_set(i64 %v49, i64 %v50, i64 %v48)
  br label %fcont9
fcont9:
  %v51 = load i64, ptr %v30
  %v52 = add i64 %v51, 1
  store i64 %v52, ptr %v30
  br label %ftop7
fend10:
  %v53 = load i64, ptr %l.out
  ret i64 %v53
}

define i64 @lm_render_vector(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  %v1 = shl i64 %a1, 16
  %v2 = ashr i64 %v1, 16
  store i64 %v2, ptr %p1.slot
  %v4 = alloca i64
  %l.lines = alloca i64
  %l.r = alloca i64
  %l.line = alloca i64
  %v27 = alloca i64
  %v28 = alloca i64
  %l.c = alloca i64
  %v35 = alloca i64
  store i32 147, ptr @lumen_current_line
  %v3 = call i64 @lumen_list_new(i64 0)
  store i64 %v3, ptr %v4
  %v5 = load i64, ptr %v4
  store i64 %v5, ptr %l.lines
  store i64 0, ptr %l.r
  store i32 149, ptr @lumen_current_line
  br label %wtop1
wtop1:
  %v6 = load i64, ptr %l.r
  %v7 = load i64, ptr %p1.slot
  %v8 = mul i64 %v6, %v7
  %v9 = shl i64 %v8, 16
  %v10 = ashr i64 %v9, 16
  %v11 = and i64 %v10, 281474976710655
  %v12 = or i64 %v11, 9221401712017801216
  %v13 = load i64, ptr %p0.slot
  %v14 = call i64 @lumen_len(i64 %v13)
  %v15 = call i64 @lumen_from_int(i64 %v14)
  %v16 = call i64 @lumen_lt(i64 %v12, i64 %v15)
  %v17 = call i32 @lumen_truthy(i64 %v16)
  %v18 = icmp ne i32 %v17, 0
  br i1 %v18, label %wbody2, label %wend3
wbody2:
  %v19 = getelementptr inbounds [1 x i8], ptr @.str89, i64 0, i64 0
  %v20 = call i64 @lumen_str_new(ptr %v19)
  store i64 %v20, ptr %l.line
  %v21 = call i64 @lumen_from_int(i64 0)
  %v22 = load i64, ptr %p1.slot
  %v23 = and i64 %v22, 281474976710655
  %v24 = or i64 %v23, 9221401712017801216
  %v25 = call i64 @lumen_to_int(i64 %v21)
  %v26 = call i64 @lumen_to_int(i64 %v24)
  store i64 %v25, ptr %v27
  store i64 %v26, ptr %v28
  br label %ftop4
ftop4:
  %v29 = load i64, ptr %v27
  %v30 = load i64, ptr %v28
  %v31 = icmp slt i64 %v29, %v30
  br i1 %v31, label %fbody5, label %fend7
fbody5:
  store i64 %v29, ptr %l.c
  %v32 = load i64, ptr @lumen_allocs_since_gc
  %v33 = icmp sge i64 %v32, 512
  br i1 %v33, label %gc8, label %gcskip9
gc8:
  call void @lumen_gc_collect()
  br label %gcskip9
gcskip9:
  store i32 152, ptr @lumen_current_line
  %v34 = load i64, ptr %l.line
  %v36 = load i64, ptr %p0.slot
  %v37 = load i64, ptr %l.r
  %v38 = load i64, ptr %p1.slot
  %v39 = mul i64 %v37, %v38
  %v40 = shl i64 %v39, 16
  %v41 = ashr i64 %v40, 16
  %v42 = load i64, ptr %l.c
  %v43 = add i64 %v41, %v42
  %v44 = shl i64 %v43, 16
  %v45 = ashr i64 %v44, 16
  %v46 = and i64 %v45, 281474976710655
  %v47 = or i64 %v46, 9221401712017801216
  %v48 = call i64 @lumen_index_get(i64 %v36, i64 %v47)
  %v49 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v50 = call i64 @lumen_ge(i64 %v48, i64 %v49)
  %v51 = call i32 @lumen_truthy(i64 %v50)
  %v52 = icmp ne i32 %v51, 0
  br i1 %v52, label %tern_t10, label %tern_f11
tern_t10:
  %v53 = getelementptr inbounds [2 x i8], ptr @.str90, i64 0, i64 0
  %v54 = call i64 @lumen_str_new(ptr %v53)
  store i64 %v54, ptr %v35
  br label %tern_e12
tern_f11:
  %v55 = getelementptr inbounds [2 x i8], ptr @.str91, i64 0, i64 0
  %v56 = call i64 @lumen_str_new(ptr %v55)
  store i64 %v56, ptr %v35
  br label %tern_e12
tern_e12:
  %v57 = load i64, ptr %v35
  %v58 = call i64 @lumen_add(i64 %v34, i64 %v57)
  store i64 %v58, ptr %l.line
  br label %fcont6
fcont6:
  %v59 = load i64, ptr %v27
  %v60 = add i64 %v59, 1
  store i64 %v60, ptr %v27
  br label %ftop4
fend7:
  store i32 154, ptr @lumen_current_line
  %v61 = load i64, ptr %l.lines
  %v62 = load i64, ptr %l.line
  %v63 = call i64 @lumen_list_push(i64 %v61, i64 %v62)
  %v64 = load i64, ptr %l.r
  %v65 = add i64 %v64, 1
  %v66 = shl i64 %v65, 16
  %v67 = ashr i64 %v66, 16
  store i64 %v67, ptr %l.r
  br label %wtop1
wend3:
  %v68 = load i64, ptr %l.lines
  ret i64 %v68
}

define i64 @lm_argmax(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %l.best = alloca i64
  %v7 = alloca i64
  %v8 = alloca i64
  %l.i = alloca i64
  store i64 0, ptr %l.best
  store i32 160, ptr @lumen_current_line
  %v1 = call i64 @lumen_from_int(i64 0)
  %v2 = load i64, ptr %p0.slot
  %v3 = call i64 @lumen_len(i64 %v2)
  %v4 = call i64 @lumen_from_int(i64 %v3)
  %v5 = call i64 @lumen_to_int(i64 %v1)
  %v6 = call i64 @lumen_to_int(i64 %v4)
  store i64 %v5, ptr %v7
  store i64 %v6, ptr %v8
  br label %ftop1
ftop1:
  %v9 = load i64, ptr %v7
  %v10 = load i64, ptr %v8
  %v11 = icmp slt i64 %v9, %v10
  br i1 %v11, label %fbody2, label %fend4
fbody2:
  store i64 %v9, ptr %l.i
  %v12 = load i64, ptr @lumen_allocs_since_gc
  %v13 = icmp sge i64 %v12, 512
  br i1 %v13, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 161, ptr @lumen_current_line
  %v14 = load i64, ptr %p0.slot
  %v15 = load i64, ptr %l.i
  %v16 = and i64 %v15, 281474976710655
  %v17 = or i64 %v16, 9221401712017801216
  %v18 = call i64 @lumen_index_get(i64 %v14, i64 %v17)
  %v19 = load i64, ptr %p0.slot
  %v20 = load i64, ptr %l.best
  %v21 = and i64 %v20, 281474976710655
  %v22 = or i64 %v21, 9221401712017801216
  %v23 = call i64 @lumen_index_get(i64 %v19, i64 %v22)
  %v24 = call i64 @lumen_gt(i64 %v18, i64 %v23)
  %v25 = call i32 @lumen_truthy(i64 %v24)
  %v26 = icmp ne i32 %v25, 0
  br i1 %v26, label %then8, label %next9
then8:
  %v27 = load i64, ptr %l.i
  store i64 %v27, ptr %l.best
  br label %ifend7
next9:
  br label %ifend7
ifend7:
  br label %fcont3
fcont3:
  %v28 = load i64, ptr %v7
  %v29 = add i64 %v28, 1
  store i64 %v29, ptr %v7
  br label %ftop1
fend4:
  %v30 = load i64, ptr %l.best
  %v31 = and i64 %v30, 281474976710655
  %v32 = or i64 %v31, 9221401712017801216
  ret i64 %v32
}

define i64 @lm_demo_digits() {
entry:
  %l.glyphs = alloca i64
  %l.labels = alloca i64
  %v8 = alloca i64
  %l.xs = alloca i64
  %v11 = alloca i64
  %l.ys = alloca i64
  %v19 = alloca i64
  %v20 = alloca i64
  %l.i = alloca i64
  %v48 = alloca i64
  %v59 = alloca i64
  %l.model = alloca i64
  %l.history = alloca i64
  %v114 = alloca i64
  %v115 = alloca i64
  %l.correct = alloca i64
  %v145 = alloca i64
  %v146 = alloca i64
  %l.noisy = alloca i64
  store i32 166, ptr @lumen_current_line
  %v1 = getelementptr inbounds [35 x i8], ptr @.str92, i64 0, i64 0
  %v2 = call i64 @lumen_str_new(ptr %v1)
  %v3 = call i64 @lm_banner(i64 %v2)
  store i32 168, ptr @lumen_current_line
  %v4 = call i64 @lm_digit_glyphs()
  store i64 %v4, ptr %l.glyphs
  store i32 169, ptr @lumen_current_line
  %v5 = load i64, ptr %l.glyphs
  %v6 = call i64 @lumen_map_keys(i64 %v5)
  store i64 %v6, ptr %l.labels
  store i32 170, ptr @lumen_current_line
  %v7 = call i64 @lumen_list_new(i64 0)
  store i64 %v7, ptr %v8
  %v9 = load i64, ptr %v8
  store i64 %v9, ptr %l.xs
  store i32 171, ptr @lumen_current_line
  %v10 = call i64 @lumen_list_new(i64 0)
  store i64 %v10, ptr %v11
  %v12 = load i64, ptr %v11
  store i64 %v12, ptr %l.ys
  store i32 172, ptr @lumen_current_line
  %v13 = call i64 @lumen_from_int(i64 0)
  %v14 = load i64, ptr %l.labels
  %v15 = call i64 @lumen_len(i64 %v14)
  %v16 = call i64 @lumen_from_int(i64 %v15)
  %v17 = call i64 @lumen_to_int(i64 %v13)
  %v18 = call i64 @lumen_to_int(i64 %v16)
  store i64 %v17, ptr %v19
  store i64 %v18, ptr %v20
  br label %ftop1
ftop1:
  %v21 = load i64, ptr %v19
  %v22 = load i64, ptr %v20
  %v23 = icmp slt i64 %v21, %v22
  br i1 %v23, label %fbody2, label %fend4
fbody2:
  store i64 %v21, ptr %l.i
  %v24 = load i64, ptr @lumen_allocs_since_gc
  %v25 = icmp sge i64 %v24, 512
  br i1 %v25, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 173, ptr @lumen_current_line
  %v26 = load i64, ptr %l.xs
  %v27 = load i64, ptr %l.glyphs
  %v28 = load i64, ptr %l.labels
  %v29 = load i64, ptr %l.i
  %v30 = and i64 %v29, 281474976710655
  %v31 = or i64 %v30, 9221401712017801216
  %v32 = call i64 @lumen_index_get(i64 %v28, i64 %v31)
  %v33 = call i64 @lumen_index_get(i64 %v27, i64 %v32)
  %v34 = call i64 @lm_glyph_to_vector(i64 %v33)
  %v35 = call i64 @lumen_list_push(i64 %v26, i64 %v34)
  store i32 174, ptr @lumen_current_line
  %v36 = load i64, ptr %l.ys
  %v37 = load i64, ptr %l.i
  %v38 = and i64 %v37, 281474976710655
  %v39 = or i64 %v38, 9221401712017801216
  %v40 = load i64, ptr %l.labels
  %v41 = call i64 @lumen_len(i64 %v40)
  %v42 = call i64 @lumen_from_int(i64 %v41)
  %v43 = call i64 @lm_one_hot(i64 %v39, i64 %v42)
  %v44 = call i64 @lumen_list_push(i64 %v36, i64 %v43)
  br label %fcont3
fcont3:
  %v45 = load i64, ptr %v19
  %v46 = add i64 %v45, 1
  store i64 %v46, ptr %v19
  br label %ftop1
fend4:
  store i32 176, ptr @lumen_current_line
  %v47 = call i64 @lumen_list_new(i64 3)
  store i64 %v47, ptr %v48
  %v49 = call i64 @lumen_from_int(i64 25)
  %v50 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v50, i64 %v49)
  %v51 = call i64 @lumen_from_int(i64 8)
  %v52 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v52, i64 %v51)
  %v53 = load i64, ptr %l.labels
  %v54 = call i64 @lumen_len(i64 %v53)
  %v55 = call i64 @lumen_from_int(i64 %v54)
  %v56 = load i64, ptr %v48
  call void @lumen_list_push(i64 %v56, i64 %v55)
  %v57 = load i64, ptr %v48
  %v58 = call i64 @lumen_list_new(i64 2)
  store i64 %v58, ptr %v59
  %v60 = getelementptr inbounds [5 x i8], ptr @.str93, i64 0, i64 0
  %v61 = call i64 @lumen_str_new(ptr %v60)
  %v62 = load i64, ptr %v59
  call void @lumen_list_push(i64 %v62, i64 %v61)
  %v63 = getelementptr inbounds [8 x i8], ptr @.str94, i64 0, i64 0
  %v64 = call i64 @lumen_str_new(ptr %v63)
  %v65 = load i64, ptr %v59
  call void @lumen_list_push(i64 %v65, i64 %v64)
  %v66 = load i64, ptr %v59
  %v67 = call i64 @lumen_from_double(double 0x3FD0000000000000)
  %v68 = call i64 @lm_new_net(i64 %v57, i64 %v66, i64 %v67)
  store i64 %v68, ptr %l.model
  store i32 178, ptr @lumen_current_line
  %v69 = getelementptr inbounds [14 x i8], ptr @.str95, i64 0, i64 0
  %v70 = call i64 @lumen_str_new(ptr %v69)
  %v71 = load i64, ptr %l.model
  %v72 = call i64 @lm_Net__shape(i64 %v71)
  %v73 = call i64 @lumen_add(i64 %v70, i64 %v72)
  call void @lumen_print(i64 %v73)
  %v74 = call i64 @lumen_nil()
  store i32 179, ptr @lumen_current_line
  %v75 = getelementptr inbounds [14 x i8], ptr @.str96, i64 0, i64 0
  %v76 = call i64 @lumen_str_new(ptr %v75)
  %v77 = load i64, ptr %l.model
  %v78 = call i64 @lm_Net__param_count(i64 %v77)
  %v79 = call i64 @lumen_to_str(i64 %v78)
  %v80 = call i64 @lumen_add(i64 %v76, i64 %v79)
  call void @lumen_print(i64 %v80)
  %v81 = call i64 @lumen_nil()
  store i32 180, ptr @lumen_current_line
  %v82 = getelementptr inbounds [14 x i8], ptr @.str97, i64 0, i64 0
  %v83 = call i64 @lumen_str_new(ptr %v82)
  %v84 = load i64, ptr %l.labels
  %v85 = getelementptr inbounds [3 x i8], ptr @.str98, i64 0, i64 0
  %v86 = call i64 @lumen_str_new(ptr %v85)
  %v87 = call i64 @lumen_join(i64 %v84, i64 %v86)
  %v88 = call i64 @lumen_add(i64 %v83, i64 %v87)
  call void @lumen_print(i64 %v88)
  %v89 = call i64 @lumen_nil()
  store i32 182, ptr @lumen_current_line
  %v90 = load i64, ptr %l.model
  %v91 = load i64, ptr %l.xs
  %v92 = load i64, ptr %l.ys
  %v93 = call i64 @lumen_from_int(i64 1200)
  %v94 = call i64 @lumen_from_int(i64 150)
  %v95 = call i64 @lm_Net__fit(i64 %v90, i64 %v91, i64 %v92, i64 %v93, i64 %v94)
  store i64 %v95, ptr %l.history
  store i32 183, ptr @lumen_current_line
  %v96 = getelementptr inbounds [1 x i8], ptr @.str99, i64 0, i64 0
  %v97 = call i64 @lumen_str_new(ptr %v96)
  call void @lumen_print(i64 %v97)
  %v98 = call i64 @lumen_nil()
  store i32 184, ptr @lumen_current_line
  %v99 = load i64, ptr %l.history
  %v100 = call i64 @lumen_from_int(i64 34)
  %v101 = call i64 @lm_plot_loss(i64 %v99, i64 %v100)
  store i32 186, ptr @lumen_current_line
  %v102 = getelementptr inbounds [1 x i8], ptr @.str100, i64 0, i64 0
  %v103 = call i64 @lumen_str_new(ptr %v102)
  call void @lumen_print(i64 %v103)
  %v104 = call i64 @lumen_nil()
  store i32 187, ptr @lumen_current_line
  %v105 = getelementptr inbounds [18 x i8], ptr @.str101, i64 0, i64 0
  %v106 = call i64 @lumen_str_new(ptr %v105)
  call void @lumen_print(i64 %v106)
  %v107 = call i64 @lumen_nil()
  store i32 188, ptr @lumen_current_line
  %v108 = call i64 @lumen_from_int(i64 0)
  %v109 = load i64, ptr %l.xs
  %v110 = call i64 @lumen_len(i64 %v109)
  %v111 = call i64 @lumen_from_int(i64 %v110)
  %v112 = call i64 @lumen_to_int(i64 %v108)
  %v113 = call i64 @lumen_to_int(i64 %v111)
  store i64 %v112, ptr %v114
  store i64 %v113, ptr %v115
  br label %ftop7
ftop7:
  %v116 = load i64, ptr %v114
  %v117 = load i64, ptr %v115
  %v118 = icmp slt i64 %v116, %v117
  br i1 %v118, label %fbody8, label %fend10
fbody8:
  store i64 %v116, ptr %l.i
  %v119 = load i64, ptr @lumen_allocs_since_gc
  %v120 = icmp sge i64 %v119, 512
  br i1 %v120, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 189, ptr @lumen_current_line
  %v121 = load i64, ptr %l.model
  %v122 = load i64, ptr %l.labels
  %v123 = load i64, ptr %l.xs
  %v124 = load i64, ptr %l.i
  %v125 = and i64 %v124, 281474976710655
  %v126 = or i64 %v125, 9221401712017801216
  %v127 = call i64 @lumen_index_get(i64 %v123, i64 %v126)
  %v128 = load i64, ptr %l.labels
  %v129 = load i64, ptr %l.i
  %v130 = and i64 %v129, 281474976710655
  %v131 = or i64 %v130, 9221401712017801216
  %v132 = call i64 @lumen_index_get(i64 %v128, i64 %v131)
  %v133 = call i64 @lm_report_digit(i64 %v121, i64 %v122, i64 %v127, i64 %v132)
  br label %fcont9
fcont9:
  %v134 = load i64, ptr %v114
  %v135 = add i64 %v134, 1
  store i64 %v135, ptr %v114
  br label %ftop7
fend10:
  store i32 191, ptr @lumen_current_line
  %v136 = getelementptr inbounds [39 x i8], ptr @.str102, i64 0, i64 0
  %v137 = call i64 @lumen_str_new(ptr %v136)
  call void @lumen_print(i64 %v137)
  %v138 = call i64 @lumen_nil()
  store i64 0, ptr %l.correct
  store i32 193, ptr @lumen_current_line
  %v139 = call i64 @lumen_from_int(i64 0)
  %v140 = load i64, ptr %l.xs
  %v141 = call i64 @lumen_len(i64 %v140)
  %v142 = call i64 @lumen_from_int(i64 %v141)
  %v143 = call i64 @lumen_to_int(i64 %v139)
  %v144 = call i64 @lumen_to_int(i64 %v142)
  store i64 %v143, ptr %v145
  store i64 %v144, ptr %v146
  br label %ftop13
ftop13:
  %v147 = load i64, ptr %v145
  %v148 = load i64, ptr %v146
  %v149 = icmp slt i64 %v147, %v148
  br i1 %v149, label %fbody14, label %fend16
fbody14:
  store i64 %v147, ptr %l.i
  %v150 = load i64, ptr @lumen_allocs_since_gc
  %v151 = icmp sge i64 %v150, 512
  br i1 %v151, label %gc17, label %gcskip18
gc17:
  call void @lumen_gc_collect()
  br label %gcskip18
gcskip18:
  store i32 194, ptr @lumen_current_line
  %v152 = load i64, ptr %l.xs
  %v153 = load i64, ptr %l.i
  %v154 = and i64 %v153, 281474976710655
  %v155 = or i64 %v154, 9221401712017801216
  %v156 = call i64 @lumen_index_get(i64 %v152, i64 %v155)
  %v157 = call i64 @lumen_from_int(i64 2)
  %v158 = call i64 @lm_add_noise(i64 %v156, i64 %v157)
  store i64 %v158, ptr %l.noisy
  store i32 195, ptr @lumen_current_line
  %v159 = load i64, ptr %l.model
  %v160 = load i64, ptr %l.labels
  %v161 = load i64, ptr %l.noisy
  %v162 = load i64, ptr %l.labels
  %v163 = load i64, ptr %l.i
  %v164 = and i64 %v163, 281474976710655
  %v165 = or i64 %v164, 9221401712017801216
  %v166 = call i64 @lumen_index_get(i64 %v162, i64 %v165)
  %v167 = call i64 @lm_report_digit(i64 %v159, i64 %v160, i64 %v161, i64 %v166)
  %v168 = call i32 @lumen_truthy(i64 %v167)
  %v169 = icmp ne i32 %v168, 0
  br i1 %v169, label %then20, label %next21
then20:
  %v170 = load i64, ptr %l.correct
  %v171 = add i64 %v170, 1
  %v172 = shl i64 %v171, 16
  %v173 = ashr i64 %v172, 16
  store i64 %v173, ptr %l.correct
  br label %ifend19
next21:
  br label %ifend19
ifend19:
  br label %fcont15
fcont15:
  %v174 = load i64, ptr %v145
  %v175 = add i64 %v174, 1
  store i64 %v175, ptr %v145
  br label %ftop13
fend16:
  store i32 197, ptr @lumen_current_line
  %v176 = getelementptr inbounds [20 x i8], ptr @.str103, i64 0, i64 0
  %v177 = call i64 @lumen_str_new(ptr %v176)
  %v178 = load i64, ptr %l.correct
  %v179 = and i64 %v178, 281474976710655
  %v180 = or i64 %v179, 9221401712017801216
  %v181 = call i64 @lumen_to_str(i64 %v180)
  %v182 = call i64 @lumen_add(i64 %v177, i64 %v181)
  %v183 = getelementptr inbounds [2 x i8], ptr @.str104, i64 0, i64 0
  %v184 = call i64 @lumen_str_new(ptr %v183)
  %v185 = call i64 @lumen_add(i64 %v182, i64 %v184)
  %v186 = load i64, ptr %l.xs
  %v187 = call i64 @lumen_len(i64 %v186)
  %v188 = call i64 @lumen_from_int(i64 %v187)
  %v189 = call i64 @lumen_to_str(i64 %v188)
  %v190 = call i64 @lumen_add(i64 %v185, i64 %v189)
  call void @lumen_print(i64 %v190)
  %v191 = call i64 @lumen_nil()
  %v192 = call i64 @lumen_nil()
  ret i64 %v192
}

define i64 @lm_report_digit(i64 %a0, i64 %a1, i64 %a2, i64 %a3) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %p3.slot = alloca i64
  store i64 %a3, ptr %p3.slot
  %l.out = alloca i64
  %l.pick = alloca i64
  %l.got = alloca i64
  %l.art = alloca i64
  %v16 = alloca i64
  %l.mark = alloca i64
  %v33 = alloca i64
  %v34 = alloca i64
  %l.r = alloca i64
  %l.tag = alloca i64
  store i32 200, ptr @lumen_current_line
  %v1 = load i64, ptr %p0.slot
  %v2 = load i64, ptr %p2.slot
  %v3 = call i64 @lm_Net__predict(i64 %v1, i64 %v2)
  store i64 %v3, ptr %l.out
  store i32 201, ptr @lumen_current_line
  %v4 = load i64, ptr %l.out
  %v5 = call i64 @lm_argmax(i64 %v4)
  %v6 = shl i64 %v5, 16
  %v7 = ashr i64 %v6, 16
  store i64 %v7, ptr %l.pick
  store i32 202, ptr @lumen_current_line
  %v8 = load i64, ptr %p1.slot
  %v9 = load i64, ptr %l.pick
  %v10 = and i64 %v9, 281474976710655
  %v11 = or i64 %v10, 9221401712017801216
  %v12 = call i64 @lumen_index_get(i64 %v8, i64 %v11)
  store i64 %v12, ptr %l.got
  store i32 203, ptr @lumen_current_line
  %v13 = load i64, ptr %p2.slot
  %v14 = call i64 @lumen_from_int(i64 5)
  %v15 = call i64 @lm_render_vector(i64 %v13, i64 %v14)
  store i64 %v15, ptr %l.art
  %v17 = load i64, ptr %l.got
  %v18 = load i64, ptr %p3.slot
  %v19 = call i64 @lumen_eq(i64 %v17, i64 %v18)
  %v20 = call i32 @lumen_truthy(i64 %v19)
  %v21 = icmp ne i32 %v20, 0
  br i1 %v21, label %tern_t1, label %tern_f2
tern_t1:
  %v22 = getelementptr inbounds [3 x i8], ptr @.str105, i64 0, i64 0
  %v23 = call i64 @lumen_str_new(ptr %v22)
  store i64 %v23, ptr %v16
  br label %tern_e3
tern_f2:
  %v24 = getelementptr inbounds [6 x i8], ptr @.str106, i64 0, i64 0
  %v25 = call i64 @lumen_str_new(ptr %v24)
  store i64 %v25, ptr %v16
  br label %tern_e3
tern_e3:
  %v26 = load i64, ptr %v16
  store i64 %v26, ptr %l.mark
  store i32 205, ptr @lumen_current_line
  %v27 = call i64 @lumen_from_int(i64 0)
  %v28 = load i64, ptr %l.art
  %v29 = call i64 @lumen_len(i64 %v28)
  %v30 = call i64 @lumen_from_int(i64 %v29)
  %v31 = call i64 @lumen_to_int(i64 %v27)
  %v32 = call i64 @lumen_to_int(i64 %v30)
  store i64 %v31, ptr %v33
  store i64 %v32, ptr %v34
  br label %ftop4
ftop4:
  %v35 = load i64, ptr %v33
  %v36 = load i64, ptr %v34
  %v37 = icmp slt i64 %v35, %v36
  br i1 %v37, label %fbody5, label %fend7
fbody5:
  store i64 %v35, ptr %l.r
  %v38 = load i64, ptr @lumen_allocs_since_gc
  %v39 = icmp sge i64 %v38, 512
  br i1 %v39, label %gc8, label %gcskip9
gc8:
  call void @lumen_gc_collect()
  br label %gcskip9
gcskip9:
  %v40 = getelementptr inbounds [1 x i8], ptr @.str107, i64 0, i64 0
  %v41 = call i64 @lumen_str_new(ptr %v40)
  store i64 %v41, ptr %l.tag
  %v42 = load i64, ptr %l.r
  %v43 = icmp eq i64 %v42, 1
  br i1 %v43, label %then11, label %next12
then11:
  %v44 = getelementptr inbounds [8 x i8], ptr @.str108, i64 0, i64 0
  %v45 = call i64 @lumen_str_new(ptr %v44)
  %v46 = load i64, ptr %p3.slot
  %v47 = call i64 @lumen_add(i64 %v45, i64 %v46)
  %v48 = getelementptr inbounds [14 x i8], ptr @.str109, i64 0, i64 0
  %v49 = call i64 @lumen_str_new(ptr %v48)
  %v50 = call i64 @lumen_add(i64 %v47, i64 %v49)
  %v51 = load i64, ptr %l.got
  %v52 = call i64 @lumen_add(i64 %v50, i64 %v51)
  %v53 = getelementptr inbounds [2 x i8], ptr @.str110, i64 0, i64 0
  %v54 = call i64 @lumen_str_new(ptr %v53)
  %v55 = call i64 @lumen_add(i64 %v52, i64 %v54)
  store i64 %v55, ptr %l.tag
  br label %ifend10
next12:
  br label %ifend10
ifend10:
  %v56 = load i64, ptr %l.r
  %v57 = icmp eq i64 %v56, 2
  br i1 %v57, label %then14, label %next15
then14:
  store i32 210, ptr @lumen_current_line
  %v58 = getelementptr inbounds [14 x i8], ptr @.str111, i64 0, i64 0
  %v59 = call i64 @lumen_str_new(ptr %v58)
  %v60 = load i64, ptr %l.out
  %v61 = load i64, ptr %l.pick
  %v62 = and i64 %v61, 281474976710655
  %v63 = or i64 %v62, 9221401712017801216
  %v64 = call i64 @lumen_index_get(i64 %v60, i64 %v63)
  %v65 = call i64 @lumen_from_double(double 0x4059000000000000)
  %v66 = call i64 @lumen_mul(i64 %v64, i64 %v65)
  %v67 = call i64 @lumen_from_int(i64 1)
  %v68 = call i64 @lm_fixed(i64 %v66, i64 %v67)
  %v69 = call i64 @lumen_add(i64 %v59, i64 %v68)
  %v70 = getelementptr inbounds [5 x i8], ptr @.str112, i64 0, i64 0
  %v71 = call i64 @lumen_str_new(ptr %v70)
  %v72 = call i64 @lumen_add(i64 %v69, i64 %v71)
  %v73 = load i64, ptr %l.mark
  %v74 = call i64 @lumen_add(i64 %v72, i64 %v73)
  store i64 %v74, ptr %l.tag
  br label %ifend13
next15:
  br label %ifend13
ifend13:
  store i32 211, ptr @lumen_current_line
  %v75 = getelementptr inbounds [5 x i8], ptr @.str113, i64 0, i64 0
  %v76 = call i64 @lumen_str_new(ptr %v75)
  %v77 = load i64, ptr %l.art
  %v78 = load i64, ptr %l.r
  %v79 = and i64 %v78, 281474976710655
  %v80 = or i64 %v79, 9221401712017801216
  %v81 = call i64 @lumen_index_get(i64 %v77, i64 %v80)
  %v82 = call i64 @lumen_add(i64 %v76, i64 %v81)
  %v83 = load i64, ptr %l.tag
  %v84 = call i64 @lumen_add(i64 %v82, i64 %v83)
  call void @lumen_print(i64 %v84)
  %v85 = call i64 @lumen_nil()
  br label %fcont6
fcont6:
  %v86 = load i64, ptr %v33
  %v87 = add i64 %v86, 1
  store i64 %v87, ptr %v33
  br label %ftop4
fend7:
  store i32 212, ptr @lumen_current_line
  %v88 = getelementptr inbounds [1 x i8], ptr @.str114, i64 0, i64 0
  %v89 = call i64 @lumen_str_new(ptr %v88)
  call void @lumen_print(i64 %v89)
  %v90 = call i64 @lumen_nil()
  %v91 = load i64, ptr %l.got
  %v92 = load i64, ptr %p3.slot
  %v93 = call i64 @lumen_eq(i64 %v91, i64 %v92)
  ret i64 %v93
}

define i64 @lm_main() {
entry:
  store i32 216, ptr @lumen_current_line
  %v1 = call i64 @lumen_from_int(i64 20260601)
  %v2 = call i64 @lumen_rand_seed(i64 %v1)
  store i32 217, ptr @lumen_current_line
  %v3 = call i64 @lm_demo_xor()
  store i32 218, ptr @lumen_current_line
  %v4 = call i64 @lm_demo_digits()
  %v5 = call i64 @lumen_nil()
  ret i64 %v5
}

define i64 @lm_Net__train_epoch(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.total = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.i = alloca i64
  %v1 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v1, ptr %l.total
  store i32 140, ptr @lumen_current_line
  %v2 = call i64 @lumen_from_int(i64 0)
  %v3 = load i64, ptr %p1.slot
  %v4 = call i64 @lumen_len(i64 %v3)
  %v5 = call i64 @lumen_from_int(i64 %v4)
  %v6 = call i64 @lumen_to_int(i64 %v2)
  %v7 = call i64 @lumen_to_int(i64 %v5)
  store i64 %v6, ptr %v8
  store i64 %v7, ptr %v9
  br label %ftop1
ftop1:
  %v10 = load i64, ptr %v8
  %v11 = load i64, ptr %v9
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %fbody2, label %fend4
fbody2:
  %v13 = call i64 @lumen_from_int(i64 %v10)
  store i64 %v13, ptr %l.i
  %v14 = load i64, ptr @lumen_allocs_since_gc
  %v15 = icmp sge i64 %v14, 512
  br i1 %v15, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 141, ptr @lumen_current_line
  %v16 = load i64, ptr %l.total
  %v17 = load i64, ptr %p0.slot
  %v18 = load i64, ptr %p1.slot
  %v19 = load i64, ptr %l.i
  %v20 = call i64 @lumen_index_get(i64 %v18, i64 %v19)
  %v21 = load i64, ptr %p2.slot
  %v22 = load i64, ptr %l.i
  %v23 = call i64 @lumen_index_get(i64 %v21, i64 %v22)
  %v24 = call i64 @lm_Net__train_step(i64 %v17, i64 %v20, i64 %v23)
  %v25 = call i64 @lumen_add(i64 %v16, i64 %v24)
  store i64 %v25, ptr %l.total
  br label %fcont3
fcont3:
  %v26 = load i64, ptr %v8
  %v27 = add i64 %v26, 1
  store i64 %v27, ptr %v8
  br label %ftop1
fend4:
  store i32 142, ptr @lumen_current_line
  %v28 = load i64, ptr %l.total
  %v29 = load i64, ptr %p1.slot
  %v30 = call i64 @lumen_len(i64 %v29)
  %v31 = call i64 @lumen_from_int(i64 %v30)
  %v32 = call i64 @lumen_to_float_val(i64 %v31)
  %v33 = call i64 @lumen_div(i64 %v28, i64 %v32)
  ret i64 %v33
}

define i64 @lm_Net__accuracy(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.hits = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.i = alloca i64
  %l.pred = alloca i64
  %l.ok = alloca i64
  %v28 = alloca i64
  %v29 = alloca i64
  %l.j = alloca i64
  %v36 = alloca i64
  %l.bit = alloca i64
  %v1 = call i64 @lumen_from_int(i64 0)
  store i64 %v1, ptr %l.hits
  store i32 154, ptr @lumen_current_line
  %v2 = call i64 @lumen_from_int(i64 0)
  %v3 = load i64, ptr %p1.slot
  %v4 = call i64 @lumen_len(i64 %v3)
  %v5 = call i64 @lumen_from_int(i64 %v4)
  %v6 = call i64 @lumen_to_int(i64 %v2)
  %v7 = call i64 @lumen_to_int(i64 %v5)
  store i64 %v6, ptr %v8
  store i64 %v7, ptr %v9
  br label %ftop1
ftop1:
  %v10 = load i64, ptr %v8
  %v11 = load i64, ptr %v9
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %fbody2, label %fend4
fbody2:
  %v13 = call i64 @lumen_from_int(i64 %v10)
  store i64 %v13, ptr %l.i
  %v14 = load i64, ptr @lumen_allocs_since_gc
  %v15 = icmp sge i64 %v14, 512
  br i1 %v15, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 155, ptr @lumen_current_line
  %v16 = load i64, ptr %p0.slot
  %v17 = load i64, ptr %p1.slot
  %v18 = load i64, ptr %l.i
  %v19 = call i64 @lumen_index_get(i64 %v17, i64 %v18)
  %v20 = call i64 @lm_Net__predict(i64 %v16, i64 %v19)
  store i64 %v20, ptr %l.pred
  %v21 = call i64 @lumen_bool(i32 1)
  store i64 %v21, ptr %l.ok
  store i32 157, ptr @lumen_current_line
  %v22 = call i64 @lumen_from_int(i64 0)
  %v23 = load i64, ptr %l.pred
  %v24 = call i64 @lumen_len(i64 %v23)
  %v25 = call i64 @lumen_from_int(i64 %v24)
  %v26 = call i64 @lumen_to_int(i64 %v22)
  %v27 = call i64 @lumen_to_int(i64 %v25)
  store i64 %v26, ptr %v28
  store i64 %v27, ptr %v29
  br label %ftop7
ftop7:
  %v30 = load i64, ptr %v28
  %v31 = load i64, ptr %v29
  %v32 = icmp slt i64 %v30, %v31
  br i1 %v32, label %fbody8, label %fend10
fbody8:
  %v33 = call i64 @lumen_from_int(i64 %v30)
  store i64 %v33, ptr %l.j
  %v34 = load i64, ptr @lumen_allocs_since_gc
  %v35 = icmp sge i64 %v34, 512
  br i1 %v35, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 158, ptr @lumen_current_line
  %v37 = load i64, ptr %l.pred
  %v38 = load i64, ptr %l.j
  %v39 = call i64 @lumen_index_get(i64 %v37, i64 %v38)
  %v40 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v41 = call i64 @lumen_ge(i64 %v39, i64 %v40)
  %v42 = call i32 @lumen_truthy(i64 %v41)
  %v43 = icmp ne i32 %v42, 0
  br i1 %v43, label %tern_t13, label %tern_f14
tern_t13:
  %v44 = call i64 @lumen_from_double(double 0x3FF0000000000000)
  store i64 %v44, ptr %v36
  br label %tern_e15
tern_f14:
  %v45 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v45, ptr %v36
  br label %tern_e15
tern_e15:
  %v46 = load i64, ptr %v36
  store i64 %v46, ptr %l.bit
  store i32 159, ptr @lumen_current_line
  %v47 = load i64, ptr %l.bit
  %v48 = load i64, ptr %p2.slot
  %v49 = load i64, ptr %l.i
  %v50 = call i64 @lumen_index_get(i64 %v48, i64 %v49)
  %v51 = load i64, ptr %l.j
  %v52 = call i64 @lumen_index_get(i64 %v50, i64 %v51)
  %v53 = call i64 @lumen_ne(i64 %v47, i64 %v52)
  %v54 = call i32 @lumen_truthy(i64 %v53)
  %v55 = icmp ne i32 %v54, 0
  br i1 %v55, label %then17, label %next18
then17:
  %v56 = call i64 @lumen_bool(i32 0)
  store i64 %v56, ptr %l.ok
  br label %ifend16
next18:
  br label %ifend16
ifend16:
  br label %fcont9
fcont9:
  %v57 = load i64, ptr %v28
  %v58 = add i64 %v57, 1
  store i64 %v58, ptr %v28
  br label %ftop7
fend10:
  %v59 = load i64, ptr %l.ok
  %v60 = call i32 @lumen_truthy(i64 %v59)
  %v61 = icmp ne i32 %v60, 0
  br i1 %v61, label %then20, label %next21
then20:
  %v62 = load i64, ptr %l.hits
  %v63 = call i64 @lumen_from_int(i64 1)
  %v64 = call i64 @lumen_add(i64 %v62, i64 %v63)
  store i64 %v64, ptr %l.hits
  br label %ifend19
next21:
  br label %ifend19
ifend19:
  br label %fcont3
fcont3:
  %v65 = load i64, ptr %v8
  %v66 = add i64 %v65, 1
  store i64 %v66, ptr %v8
  br label %ftop1
fend4:
  store i32 163, ptr @lumen_current_line
  %v67 = load i64, ptr %l.hits
  %v68 = call i64 @lumen_to_float_val(i64 %v67)
  %v69 = load i64, ptr %p1.slot
  %v70 = call i64 @lumen_len(i64 %v69)
  %v71 = call i64 @lumen_from_int(i64 %v70)
  %v72 = call i64 @lumen_to_float_val(i64 %v71)
  %v73 = call i64 @lumen_div(i64 %v68, i64 %v72)
  ret i64 %v73
}

define i64 @lm_Net__train_step(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.pred = alloca i64
  %l.l = alloca i64
  %v9 = alloca i64
  %l.grad = alloca i64
  %v17 = alloca i64
  %v18 = alloca i64
  %l.i = alloca i64
  store i32 126, ptr @lumen_current_line
  %v1 = load i64, ptr %p0.slot
  %v2 = load i64, ptr %p1.slot
  %v3 = call i64 @lm_Net__predict(i64 %v1, i64 %v2)
  store i64 %v3, ptr %l.pred
  store i32 127, ptr @lumen_current_line
  %v4 = load i64, ptr %p0.slot
  %v5 = load i64, ptr %l.pred
  %v6 = load i64, ptr %p2.slot
  %v7 = call i64 @lm_Net__loss(i64 %v4, i64 %v5, i64 %v6)
  store i64 %v7, ptr %l.l
  store i32 128, ptr @lumen_current_line
  %v8 = call i64 @lumen_list_new(i64 0)
  store i64 %v8, ptr %v9
  %v10 = load i64, ptr %v9
  store i64 %v10, ptr %l.grad
  store i32 129, ptr @lumen_current_line
  %v11 = call i64 @lumen_from_int(i64 0)
  %v12 = load i64, ptr %l.pred
  %v13 = call i64 @lumen_len(i64 %v12)
  %v14 = call i64 @lumen_from_int(i64 %v13)
  %v15 = call i64 @lumen_to_int(i64 %v11)
  %v16 = call i64 @lumen_to_int(i64 %v14)
  store i64 %v15, ptr %v17
  store i64 %v16, ptr %v18
  br label %ftop1
ftop1:
  %v19 = load i64, ptr %v17
  %v20 = load i64, ptr %v18
  %v21 = icmp slt i64 %v19, %v20
  br i1 %v21, label %fbody2, label %fend4
fbody2:
  %v22 = call i64 @lumen_from_int(i64 %v19)
  store i64 %v22, ptr %l.i
  %v23 = load i64, ptr @lumen_allocs_since_gc
  %v24 = icmp sge i64 %v23, 512
  br i1 %v24, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 130, ptr @lumen_current_line
  %v25 = load i64, ptr %l.grad
  %v26 = load i64, ptr %l.pred
  %v27 = load i64, ptr %l.i
  %v28 = call i64 @lumen_index_get(i64 %v26, i64 %v27)
  %v29 = load i64, ptr %p2.slot
  %v30 = load i64, ptr %l.i
  %v31 = call i64 @lumen_index_get(i64 %v29, i64 %v30)
  %v32 = call i64 @lumen_sub(i64 %v28, i64 %v31)
  %v33 = load i64, ptr %l.pred
  %v34 = call i64 @lumen_len(i64 %v33)
  %v35 = call i64 @lumen_from_int(i64 %v34)
  %v36 = call i64 @lumen_to_float_val(i64 %v35)
  %v37 = call i64 @lumen_div(i64 %v32, i64 %v36)
  %v38 = call i64 @lumen_list_push(i64 %v25, i64 %v37)
  br label %fcont3
fcont3:
  %v39 = load i64, ptr %v17
  %v40 = add i64 %v39, 1
  store i64 %v40, ptr %v17
  br label %ftop1
fend4:
  store i32 132, ptr @lumen_current_line
  %v41 = load i64, ptr %p0.slot
  %v42 = getelementptr inbounds [7 x i8], ptr @.str115, i64 0, i64 0
  %v43 = call i64 @lumen_struct_get(i64 %v41, ptr %v42)
  %v44 = call i64 @lumen_len(i64 %v43)
  %v45 = call i64 @lumen_from_int(i64 %v44)
  %v46 = call i64 @lumen_from_int(i64 1)
  %v47 = call i64 @lumen_sub(i64 %v45, i64 %v46)
  store i64 %v47, ptr %l.i
  br label %wtop7
wtop7:
  %v48 = load i64, ptr %l.i
  %v49 = call i64 @lumen_from_int(i64 0)
  %v50 = call i64 @lumen_ge(i64 %v48, i64 %v49)
  %v51 = call i32 @lumen_truthy(i64 %v50)
  %v52 = icmp ne i32 %v51, 0
  br i1 %v52, label %wbody8, label %wend9
wbody8:
  store i32 134, ptr @lumen_current_line
  %v53 = load i64, ptr %p0.slot
  %v54 = getelementptr inbounds [7 x i8], ptr @.str116, i64 0, i64 0
  %v55 = call i64 @lumen_struct_get(i64 %v53, ptr %v54)
  %v56 = load i64, ptr %l.i
  %v57 = call i64 @lumen_index_get(i64 %v55, i64 %v56)
  %v58 = load i64, ptr %l.grad
  %v59 = load i64, ptr %p0.slot
  %v60 = getelementptr inbounds [3 x i8], ptr @.str117, i64 0, i64 0
  %v61 = call i64 @lumen_struct_get(i64 %v59, ptr %v60)
  %v62 = call i64 @lm_Layer__backward(i64 %v57, i64 %v58, i64 %v61)
  store i64 %v62, ptr %l.grad
  %v63 = load i64, ptr %l.i
  %v64 = call i64 @lumen_from_int(i64 1)
  %v65 = call i64 @lumen_sub(i64 %v63, i64 %v64)
  store i64 %v65, ptr %l.i
  br label %wtop7
wend9:
  %v66 = load i64, ptr %l.l
  ret i64 %v66
}

define i64 @lm_Layer__forward(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %v2 = alloca i64
  %l.out = alloca i64
  %v10 = alloca i64
  %v11 = alloca i64
  %l.i = alloca i64
  %l.row = alloca i64
  %l.z = alloca i64
  %v34 = alloca i64
  %v35 = alloca i64
  %l.j = alloca i64
  store i32 70, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 0)
  store i64 %v1, ptr %v2
  %v3 = load i64, ptr %v2
  store i64 %v3, ptr %l.out
  store i32 71, ptr @lumen_current_line
  %v4 = call i64 @lumen_from_int(i64 0)
  %v5 = load i64, ptr %p0.slot
  %v6 = getelementptr inbounds [6 x i8], ptr @.str118, i64 0, i64 0
  %v7 = call i64 @lumen_struct_get(i64 %v5, ptr %v6)
  %v8 = call i64 @lumen_to_int(i64 %v4)
  %v9 = call i64 @lumen_to_int(i64 %v7)
  store i64 %v8, ptr %v10
  store i64 %v9, ptr %v11
  br label %ftop1
ftop1:
  %v12 = load i64, ptr %v10
  %v13 = load i64, ptr %v11
  %v14 = icmp slt i64 %v12, %v13
  br i1 %v14, label %fbody2, label %fend4
fbody2:
  %v15 = call i64 @lumen_from_int(i64 %v12)
  store i64 %v15, ptr %l.i
  %v16 = load i64, ptr @lumen_allocs_since_gc
  %v17 = icmp sge i64 %v16, 512
  br i1 %v17, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 72, ptr @lumen_current_line
  %v18 = load i64, ptr %p0.slot
  %v19 = getelementptr inbounds [2 x i8], ptr @.str119, i64 0, i64 0
  %v20 = call i64 @lumen_struct_get(i64 %v18, ptr %v19)
  %v21 = load i64, ptr %l.i
  %v22 = call i64 @lumen_index_get(i64 %v20, i64 %v21)
  store i64 %v22, ptr %l.row
  store i32 73, ptr @lumen_current_line
  %v23 = load i64, ptr %p0.slot
  %v24 = getelementptr inbounds [2 x i8], ptr @.str120, i64 0, i64 0
  %v25 = call i64 @lumen_struct_get(i64 %v23, ptr %v24)
  %v26 = load i64, ptr %l.i
  %v27 = call i64 @lumen_index_get(i64 %v25, i64 %v26)
  store i64 %v27, ptr %l.z
  store i32 74, ptr @lumen_current_line
  %v28 = call i64 @lumen_from_int(i64 0)
  %v29 = load i64, ptr %p0.slot
  %v30 = getelementptr inbounds [5 x i8], ptr @.str121, i64 0, i64 0
  %v31 = call i64 @lumen_struct_get(i64 %v29, ptr %v30)
  %v32 = call i64 @lumen_to_int(i64 %v28)
  %v33 = call i64 @lumen_to_int(i64 %v31)
  store i64 %v32, ptr %v34
  store i64 %v33, ptr %v35
  br label %ftop7
ftop7:
  %v36 = load i64, ptr %v34
  %v37 = load i64, ptr %v35
  %v38 = icmp slt i64 %v36, %v37
  br i1 %v38, label %fbody8, label %fend10
fbody8:
  %v39 = call i64 @lumen_from_int(i64 %v36)
  store i64 %v39, ptr %l.j
  %v40 = load i64, ptr @lumen_allocs_since_gc
  %v41 = icmp sge i64 %v40, 512
  br i1 %v41, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 75, ptr @lumen_current_line
  %v42 = load i64, ptr %l.z
  %v43 = load i64, ptr %l.row
  %v44 = load i64, ptr %l.j
  %v45 = call i64 @lumen_index_get(i64 %v43, i64 %v44)
  %v46 = load i64, ptr %p1.slot
  %v47 = load i64, ptr %l.j
  %v48 = call i64 @lumen_index_get(i64 %v46, i64 %v47)
  %v49 = call i64 @lumen_mul(i64 %v45, i64 %v48)
  %v50 = call i64 @lumen_add(i64 %v42, i64 %v49)
  store i64 %v50, ptr %l.z
  br label %fcont9
fcont9:
  %v51 = load i64, ptr %v34
  %v52 = add i64 %v51, 1
  store i64 %v52, ptr %v34
  br label %ftop7
fend10:
  store i32 76, ptr @lumen_current_line
  %v53 = load i64, ptr %l.out
  %v54 = load i64, ptr %p0.slot
  %v55 = getelementptr inbounds [4 x i8], ptr @.str122, i64 0, i64 0
  %v56 = call i64 @lumen_struct_get(i64 %v54, ptr %v55)
  %v57 = load i64, ptr %l.z
  %v58 = call i64 @lm_apply_act(i64 %v56, i64 %v57)
  %v59 = call i64 @lumen_list_push(i64 %v53, i64 %v58)
  br label %fcont3
fcont3:
  %v60 = load i64, ptr %v10
  %v61 = add i64 %v60, 1
  store i64 %v61, ptr %v10
  br label %ftop1
fend4:
  store i32 77, ptr @lumen_current_line
  %v62 = load i64, ptr %p1.slot
  %v63 = load i64, ptr %p0.slot
  %v64 = getelementptr inbounds [8 x i8], ptr @.str123, i64 0, i64 0
  call void @lumen_struct_set(i64 %v63, ptr %v64, i64 %v62)
  store i32 78, ptr @lumen_current_line
  %v65 = load i64, ptr %l.out
  %v66 = load i64, ptr %p0.slot
  %v67 = getelementptr inbounds [9 x i8], ptr @.str124, i64 0, i64 0
  call void @lumen_struct_set(i64 %v66, ptr %v67, i64 %v65)
  %v68 = load i64, ptr %l.out
  ret i64 %v68
}

define i64 @lm_Net__predict(i64 %a0, i64 %a1) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %l.a = alloca i64
  %v6 = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.layer = alloca i64
  %v1 = load i64, ptr %p1.slot
  store i64 %v1, ptr %l.a
  store i32 113, ptr @lumen_current_line
  %v2 = load i64, ptr %p0.slot
  %v3 = getelementptr inbounds [7 x i8], ptr @.str125, i64 0, i64 0
  %v4 = call i64 @lumen_struct_get(i64 %v2, ptr %v3)
  %v5 = call i64 @lumen_iter_prep(i64 %v4)
  store i64 %v5, ptr %v6
  %v7 = call i64 @lumen_len(i64 %v5)
  store i64 %v7, ptr %v8
  store i64 0, ptr %v9
  br label %ltop1
ltop1:
  %v10 = load i64, ptr %v9
  %v11 = load i64, ptr %v8
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %lbody2, label %lend4
lbody2:
  %v13 = load i64, ptr %v6
  %v14 = call i64 @lumen_list_get(i64 %v13, i64 %v10)
  store i64 %v14, ptr %l.layer
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 114, ptr @lumen_current_line
  %v17 = load i64, ptr %l.layer
  %v18 = load i64, ptr %l.a
  %v19 = call i64 @lm_Layer__forward(i64 %v17, i64 %v18)
  store i64 %v19, ptr %l.a
  br label %lcont3
lcont3:
  %v20 = load i64, ptr %v9
  %v21 = add i64 %v20, 1
  store i64 %v21, ptr %v9
  br label %ltop1
lend4:
  %v22 = load i64, ptr %l.a
  ret i64 %v22
}

define i64 @lm_Layer__backward(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.__lc_acc_1 = alloca i64
  %v9 = alloca i64
  %v10 = alloca i64
  %l.j = alloca i64
  %l.grad_in = alloca i64
  %v29 = alloca i64
  %v30 = alloca i64
  %l.i = alloca i64
  %l.delta = alloca i64
  %l.row = alloca i64
  %v61 = alloca i64
  %v62 = alloca i64
  store i32 83, ptr @lumen_current_line
  %v2 = call i64 @lumen_list_new(i64 0)
  store i64 %v2, ptr %l.__lc_acc_1
  %v3 = call i64 @lumen_from_int(i64 0)
  %v4 = load i64, ptr %p0.slot
  %v5 = getelementptr inbounds [5 x i8], ptr @.str126, i64 0, i64 0
  %v6 = call i64 @lumen_struct_get(i64 %v4, ptr %v5)
  %v7 = call i64 @lumen_to_int(i64 %v3)
  %v8 = call i64 @lumen_to_int(i64 %v6)
  store i64 %v7, ptr %v9
  store i64 %v8, ptr %v10
  br label %ftop1
ftop1:
  %v11 = load i64, ptr %v9
  %v12 = load i64, ptr %v10
  %v13 = icmp slt i64 %v11, %v12
  br i1 %v13, label %fbody2, label %fend4
fbody2:
  %v14 = call i64 @lumen_from_int(i64 %v11)
  store i64 %v14, ptr %l.j
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  %v17 = load i64, ptr %l.__lc_acc_1
  %v18 = call i64 @lumen_from_double(double 0x0000000000000000)
  %v19 = call i64 @lumen_list_push(i64 %v17, i64 %v18)
  br label %fcont3
fcont3:
  %v20 = load i64, ptr %v9
  %v21 = add i64 %v20, 1
  store i64 %v21, ptr %v9
  br label %ftop1
fend4:
  %v22 = load i64, ptr %l.__lc_acc_1
  store i64 %v22, ptr %l.grad_in
  store i32 84, ptr @lumen_current_line
  %v23 = call i64 @lumen_from_int(i64 0)
  %v24 = load i64, ptr %p0.slot
  %v25 = getelementptr inbounds [6 x i8], ptr @.str127, i64 0, i64 0
  %v26 = call i64 @lumen_struct_get(i64 %v24, ptr %v25)
  %v27 = call i64 @lumen_to_int(i64 %v23)
  %v28 = call i64 @lumen_to_int(i64 %v26)
  store i64 %v27, ptr %v29
  store i64 %v28, ptr %v30
  br label %ftop7
ftop7:
  %v31 = load i64, ptr %v29
  %v32 = load i64, ptr %v30
  %v33 = icmp slt i64 %v31, %v32
  br i1 %v33, label %fbody8, label %fend10
fbody8:
  %v34 = call i64 @lumen_from_int(i64 %v31)
  store i64 %v34, ptr %l.i
  %v35 = load i64, ptr @lumen_allocs_since_gc
  %v36 = icmp sge i64 %v35, 512
  br i1 %v36, label %gc11, label %gcskip12
gc11:
  call void @lumen_gc_collect()
  br label %gcskip12
gcskip12:
  store i32 85, ptr @lumen_current_line
  %v37 = load i64, ptr %p1.slot
  %v38 = load i64, ptr %l.i
  %v39 = call i64 @lumen_index_get(i64 %v37, i64 %v38)
  %v40 = load i64, ptr %p0.slot
  %v41 = getelementptr inbounds [4 x i8], ptr @.str128, i64 0, i64 0
  %v42 = call i64 @lumen_struct_get(i64 %v40, ptr %v41)
  %v43 = load i64, ptr %p0.slot
  %v44 = getelementptr inbounds [9 x i8], ptr @.str129, i64 0, i64 0
  %v45 = call i64 @lumen_struct_get(i64 %v43, ptr %v44)
  %v46 = load i64, ptr %l.i
  %v47 = call i64 @lumen_index_get(i64 %v45, i64 %v46)
  %v48 = call i64 @lm_apply_dact(i64 %v42, i64 %v47)
  %v49 = call i64 @lumen_mul(i64 %v39, i64 %v48)
  store i64 %v49, ptr %l.delta
  store i32 87, ptr @lumen_current_line
  %v50 = load i64, ptr %p0.slot
  %v51 = getelementptr inbounds [2 x i8], ptr @.str130, i64 0, i64 0
  %v52 = call i64 @lumen_struct_get(i64 %v50, ptr %v51)
  %v53 = load i64, ptr %l.i
  %v54 = call i64 @lumen_index_get(i64 %v52, i64 %v53)
  store i64 %v54, ptr %l.row
  store i32 88, ptr @lumen_current_line
  %v55 = call i64 @lumen_from_int(i64 0)
  %v56 = load i64, ptr %p0.slot
  %v57 = getelementptr inbounds [5 x i8], ptr @.str131, i64 0, i64 0
  %v58 = call i64 @lumen_struct_get(i64 %v56, ptr %v57)
  %v59 = call i64 @lumen_to_int(i64 %v55)
  %v60 = call i64 @lumen_to_int(i64 %v58)
  store i64 %v59, ptr %v61
  store i64 %v60, ptr %v62
  br label %ftop13
ftop13:
  %v63 = load i64, ptr %v61
  %v64 = load i64, ptr %v62
  %v65 = icmp slt i64 %v63, %v64
  br i1 %v65, label %fbody14, label %fend16
fbody14:
  %v66 = call i64 @lumen_from_int(i64 %v63)
  store i64 %v66, ptr %l.j
  %v67 = load i64, ptr @lumen_allocs_since_gc
  %v68 = icmp sge i64 %v67, 512
  br i1 %v68, label %gc17, label %gcskip18
gc17:
  call void @lumen_gc_collect()
  br label %gcskip18
gcskip18:
  store i32 89, ptr @lumen_current_line
  %v69 = load i64, ptr %l.grad_in
  %v70 = load i64, ptr %l.j
  %v71 = call i64 @lumen_index_get(i64 %v69, i64 %v70)
  %v72 = load i64, ptr %l.row
  %v73 = load i64, ptr %l.j
  %v74 = call i64 @lumen_index_get(i64 %v72, i64 %v73)
  %v75 = load i64, ptr %l.delta
  %v76 = call i64 @lumen_mul(i64 %v74, i64 %v75)
  %v77 = call i64 @lumen_add(i64 %v71, i64 %v76)
  %v78 = load i64, ptr %l.grad_in
  %v79 = load i64, ptr %l.j
  call void @lumen_index_set(i64 %v78, i64 %v79, i64 %v77)
  store i32 91, ptr @lumen_current_line
  %v80 = load i64, ptr %l.row
  %v81 = load i64, ptr %l.j
  %v82 = call i64 @lumen_index_get(i64 %v80, i64 %v81)
  %v83 = load i64, ptr %p2.slot
  %v84 = load i64, ptr %l.delta
  %v85 = call i64 @lumen_mul(i64 %v83, i64 %v84)
  %v86 = load i64, ptr %p0.slot
  %v87 = getelementptr inbounds [8 x i8], ptr @.str132, i64 0, i64 0
  %v88 = call i64 @lumen_struct_get(i64 %v86, ptr %v87)
  %v89 = load i64, ptr %l.j
  %v90 = call i64 @lumen_index_get(i64 %v88, i64 %v89)
  %v91 = call i64 @lumen_mul(i64 %v85, i64 %v90)
  %v92 = call i64 @lumen_sub(i64 %v82, i64 %v91)
  %v93 = load i64, ptr %l.row
  %v94 = load i64, ptr %l.j
  call void @lumen_index_set(i64 %v93, i64 %v94, i64 %v92)
  br label %fcont15
fcont15:
  %v95 = load i64, ptr %v61
  %v96 = add i64 %v95, 1
  store i64 %v96, ptr %v61
  br label %ftop13
fend16:
  store i32 93, ptr @lumen_current_line
  %v97 = load i64, ptr %p0.slot
  %v98 = getelementptr inbounds [2 x i8], ptr @.str133, i64 0, i64 0
  %v99 = call i64 @lumen_struct_get(i64 %v97, ptr %v98)
  %v100 = load i64, ptr %l.i
  %v101 = call i64 @lumen_index_get(i64 %v99, i64 %v100)
  %v102 = load i64, ptr %p2.slot
  %v103 = load i64, ptr %l.delta
  %v104 = call i64 @lumen_mul(i64 %v102, i64 %v103)
  %v105 = call i64 @lumen_sub(i64 %v101, i64 %v104)
  %v106 = load i64, ptr %p0.slot
  %v107 = getelementptr inbounds [2 x i8], ptr @.str134, i64 0, i64 0
  %v108 = call i64 @lumen_struct_get(i64 %v106, ptr %v107)
  %v109 = load i64, ptr %l.i
  call void @lumen_index_set(i64 %v108, i64 %v109, i64 %v105)
  br label %fcont9
fcont9:
  %v110 = load i64, ptr %v29
  %v111 = add i64 %v110, 1
  store i64 %v111, ptr %v29
  br label %ftop7
fend10:
  %v112 = load i64, ptr %l.grad_in
  ret i64 %v112
}

define i64 @lm_Net__fit(i64 %a0, i64 %a1, i64 %a2, i64 %a3, i64 %a4) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %p3.slot = alloca i64
  store i64 %a3, ptr %p3.slot
  %p4.slot = alloca i64
  store i64 %a4, ptr %p4.slot
  %v2 = alloca i64
  %l.history = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.e = alloca i64
  %l.l = alloca i64
  %v20 = alloca i64
  %v36 = alloca i64
  store i32 145, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 0)
  store i64 %v1, ptr %v2
  %v3 = load i64, ptr %v2
  store i64 %v3, ptr %l.history
  %v4 = call i64 @lumen_from_int(i64 0)
  %v5 = load i64, ptr %p3.slot
  %v6 = call i64 @lumen_to_int(i64 %v4)
  %v7 = call i64 @lumen_to_int(i64 %v5)
  store i64 %v6, ptr %v8
  store i64 %v7, ptr %v9
  br label %ftop1
ftop1:
  %v10 = load i64, ptr %v8
  %v11 = load i64, ptr %v9
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %fbody2, label %fend4
fbody2:
  %v13 = call i64 @lumen_from_int(i64 %v10)
  store i64 %v13, ptr %l.e
  %v14 = load i64, ptr @lumen_allocs_since_gc
  %v15 = icmp sge i64 %v14, 512
  br i1 %v15, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 147, ptr @lumen_current_line
  %v16 = load i64, ptr %p0.slot
  %v17 = load i64, ptr %p1.slot
  %v18 = load i64, ptr %p2.slot
  %v19 = call i64 @lm_Net__train_epoch(i64 %v16, i64 %v17, i64 %v18)
  store i64 %v19, ptr %l.l
  store i32 148, ptr @lumen_current_line
  %v21 = load i64, ptr %p4.slot
  %v22 = call i64 @lumen_from_int(i64 0)
  %v23 = call i64 @lumen_gt(i64 %v21, i64 %v22)
  store i64 %v23, ptr %v20
  %v24 = call i32 @lumen_truthy(i64 %v23)
  %v25 = icmp ne i32 %v24, 0
  br i1 %v25, label %sc_rhs10, label %sc_end11
sc_rhs10:
  %v26 = load i64, ptr %l.e
  %v27 = load i64, ptr %p4.slot
  %v28 = call i64 @lumen_mod(i64 %v26, i64 %v27)
  %v29 = call i64 @lumen_from_int(i64 0)
  %v30 = call i64 @lumen_eq(i64 %v28, i64 %v29)
  store i64 %v30, ptr %v20
  br label %sc_end11
sc_end11:
  %v31 = load i64, ptr %v20
  %v32 = call i32 @lumen_truthy(i64 %v31)
  %v33 = icmp ne i32 %v32, 0
  br i1 %v33, label %then8, label %next9
then8:
  store i32 149, ptr @lumen_current_line
  %v34 = load i64, ptr %l.history
  %v35 = call i64 @lumen_list_new(i64 2)
  store i64 %v35, ptr %v36
  %v37 = load i64, ptr %l.e
  %v38 = load i64, ptr %v36
  call void @lumen_list_push(i64 %v38, i64 %v37)
  %v39 = load i64, ptr %l.l
  %v40 = load i64, ptr %v36
  call void @lumen_list_push(i64 %v40, i64 %v39)
  %v41 = load i64, ptr %v36
  %v42 = call i64 @lumen_list_push(i64 %v34, i64 %v41)
  br label %ifend7
next9:
  br label %ifend7
ifend7:
  br label %fcont3
fcont3:
  %v43 = load i64, ptr %v8
  %v44 = add i64 %v43, 1
  store i64 %v44, ptr %v8
  br label %ftop1
fend4:
  %v45 = load i64, ptr %l.history
  ret i64 %v45
}

define i64 @lm_Net__shape(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %v2 = alloca i64
  %l.parts = alloca i64
  %v17 = alloca i64
  %v19 = alloca i64
  %v20 = alloca i64
  %l.layer = alloca i64
  store i32 166, ptr @lumen_current_line
  %v1 = call i64 @lumen_list_new(i64 1)
  store i64 %v1, ptr %v2
  %v3 = load i64, ptr %p0.slot
  %v4 = getelementptr inbounds [7 x i8], ptr @.str135, i64 0, i64 0
  %v5 = call i64 @lumen_struct_get(i64 %v3, ptr %v4)
  %v6 = call i64 @lumen_from_int(i64 0)
  %v7 = call i64 @lumen_index_get(i64 %v5, i64 %v6)
  %v8 = getelementptr inbounds [5 x i8], ptr @.str136, i64 0, i64 0
  %v9 = call i64 @lumen_struct_get(i64 %v7, ptr %v8)
  %v10 = call i64 @lumen_to_str(i64 %v9)
  %v11 = load i64, ptr %v2
  call void @lumen_list_push(i64 %v11, i64 %v10)
  %v12 = load i64, ptr %v2
  store i64 %v12, ptr %l.parts
  store i32 167, ptr @lumen_current_line
  %v13 = load i64, ptr %p0.slot
  %v14 = getelementptr inbounds [7 x i8], ptr @.str137, i64 0, i64 0
  %v15 = call i64 @lumen_struct_get(i64 %v13, ptr %v14)
  %v16 = call i64 @lumen_iter_prep(i64 %v15)
  store i64 %v16, ptr %v17
  %v18 = call i64 @lumen_len(i64 %v16)
  store i64 %v18, ptr %v19
  store i64 0, ptr %v20
  br label %ltop1
ltop1:
  %v21 = load i64, ptr %v20
  %v22 = load i64, ptr %v19
  %v23 = icmp slt i64 %v21, %v22
  br i1 %v23, label %lbody2, label %lend4
lbody2:
  %v24 = load i64, ptr %v17
  %v25 = call i64 @lumen_list_get(i64 %v24, i64 %v21)
  store i64 %v25, ptr %l.layer
  %v26 = load i64, ptr @lumen_allocs_since_gc
  %v27 = icmp sge i64 %v26, 512
  br i1 %v27, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 168, ptr @lumen_current_line
  %v28 = load i64, ptr %l.parts
  %v29 = load i64, ptr %l.layer
  %v30 = getelementptr inbounds [6 x i8], ptr @.str138, i64 0, i64 0
  %v31 = call i64 @lumen_struct_get(i64 %v29, ptr %v30)
  %v32 = call i64 @lumen_to_str(i64 %v31)
  %v33 = call i64 @lumen_list_push(i64 %v28, i64 %v32)
  br label %lcont3
lcont3:
  %v34 = load i64, ptr %v20
  %v35 = add i64 %v34, 1
  store i64 %v35, ptr %v20
  br label %ltop1
lend4:
  store i32 169, ptr @lumen_current_line
  %v36 = load i64, ptr %l.parts
  %v37 = getelementptr inbounds [5 x i8], ptr @.str139, i64 0, i64 0
  %v38 = call i64 @lumen_str_new(ptr %v37)
  %v39 = call i64 @lumen_join(i64 %v36, i64 %v38)
  ret i64 %v39
}

define i64 @lm_Net__loss(i64 %a0, i64 %a1, i64 %a2) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %p1.slot = alloca i64
  store i64 %a1, ptr %p1.slot
  %p2.slot = alloca i64
  store i64 %a2, ptr %p2.slot
  %l.total = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.i = alloca i64
  %l.d = alloca i64
  %v1 = call i64 @lumen_from_double(double 0x0000000000000000)
  store i64 %v1, ptr %l.total
  store i32 119, ptr @lumen_current_line
  %v2 = call i64 @lumen_from_int(i64 0)
  %v3 = load i64, ptr %p1.slot
  %v4 = call i64 @lumen_len(i64 %v3)
  %v5 = call i64 @lumen_from_int(i64 %v4)
  %v6 = call i64 @lumen_to_int(i64 %v2)
  %v7 = call i64 @lumen_to_int(i64 %v5)
  store i64 %v6, ptr %v8
  store i64 %v7, ptr %v9
  br label %ftop1
ftop1:
  %v10 = load i64, ptr %v8
  %v11 = load i64, ptr %v9
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %fbody2, label %fend4
fbody2:
  %v13 = call i64 @lumen_from_int(i64 %v10)
  store i64 %v13, ptr %l.i
  %v14 = load i64, ptr @lumen_allocs_since_gc
  %v15 = icmp sge i64 %v14, 512
  br i1 %v15, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 120, ptr @lumen_current_line
  %v16 = load i64, ptr %p1.slot
  %v17 = load i64, ptr %l.i
  %v18 = call i64 @lumen_index_get(i64 %v16, i64 %v17)
  %v19 = load i64, ptr %p2.slot
  %v20 = load i64, ptr %l.i
  %v21 = call i64 @lumen_index_get(i64 %v19, i64 %v20)
  %v22 = call i64 @lumen_sub(i64 %v18, i64 %v21)
  store i64 %v22, ptr %l.d
  %v23 = load i64, ptr %l.total
  %v24 = load i64, ptr %l.d
  %v25 = load i64, ptr %l.d
  %v26 = call i64 @lumen_mul(i64 %v24, i64 %v25)
  %v27 = call i64 @lumen_add(i64 %v23, i64 %v26)
  store i64 %v27, ptr %l.total
  br label %fcont3
fcont3:
  %v28 = load i64, ptr %v8
  %v29 = add i64 %v28, 1
  store i64 %v29, ptr %v8
  br label %ftop1
fend4:
  store i32 122, ptr @lumen_current_line
  %v30 = load i64, ptr %l.total
  %v31 = load i64, ptr %p1.slot
  %v32 = call i64 @lumen_len(i64 %v31)
  %v33 = call i64 @lumen_from_int(i64 %v32)
  %v34 = call i64 @lumen_to_float_val(i64 %v33)
  %v35 = call i64 @lumen_div(i64 %v30, i64 %v34)
  %v36 = call i64 @lumen_from_double(double 0x3FE0000000000000)
  %v37 = call i64 @lumen_mul(i64 %v35, i64 %v36)
  ret i64 %v37
}

define i64 @lm_Net__param_count(i64 %a0) {
entry:
  %p0.slot = alloca i64
  store i64 %a0, ptr %p0.slot
  %l.n = alloca i64
  %v6 = alloca i64
  %v8 = alloca i64
  %v9 = alloca i64
  %l.layer = alloca i64
  %v1 = call i64 @lumen_from_int(i64 0)
  store i64 %v1, ptr %l.n
  store i32 173, ptr @lumen_current_line
  %v2 = load i64, ptr %p0.slot
  %v3 = getelementptr inbounds [7 x i8], ptr @.str140, i64 0, i64 0
  %v4 = call i64 @lumen_struct_get(i64 %v2, ptr %v3)
  %v5 = call i64 @lumen_iter_prep(i64 %v4)
  store i64 %v5, ptr %v6
  %v7 = call i64 @lumen_len(i64 %v5)
  store i64 %v7, ptr %v8
  store i64 0, ptr %v9
  br label %ltop1
ltop1:
  %v10 = load i64, ptr %v9
  %v11 = load i64, ptr %v8
  %v12 = icmp slt i64 %v10, %v11
  br i1 %v12, label %lbody2, label %lend4
lbody2:
  %v13 = load i64, ptr %v6
  %v14 = call i64 @lumen_list_get(i64 %v13, i64 %v10)
  store i64 %v14, ptr %l.layer
  %v15 = load i64, ptr @lumen_allocs_since_gc
  %v16 = icmp sge i64 %v15, 512
  br i1 %v16, label %gc5, label %gcskip6
gc5:
  call void @lumen_gc_collect()
  br label %gcskip6
gcskip6:
  store i32 174, ptr @lumen_current_line
  %v17 = load i64, ptr %l.n
  %v18 = load i64, ptr %l.layer
  %v19 = getelementptr inbounds [5 x i8], ptr @.str141, i64 0, i64 0
  %v20 = call i64 @lumen_struct_get(i64 %v18, ptr %v19)
  %v21 = load i64, ptr %l.layer
  %v22 = getelementptr inbounds [6 x i8], ptr @.str142, i64 0, i64 0
  %v23 = call i64 @lumen_struct_get(i64 %v21, ptr %v22)
  %v24 = call i64 @lumen_mul(i64 %v20, i64 %v23)
  %v25 = call i64 @lumen_add(i64 %v17, i64 %v24)
  %v26 = load i64, ptr %l.layer
  %v27 = getelementptr inbounds [6 x i8], ptr @.str143, i64 0, i64 0
  %v28 = call i64 @lumen_struct_get(i64 %v26, ptr %v27)
  %v29 = call i64 @lumen_add(i64 %v25, i64 %v28)
  store i64 %v29, ptr %l.n
  br label %lcont3
lcont3:
  %v30 = load i64, ptr %v9
  %v31 = add i64 %v30, 1
  store i64 %v31, ptr %v9
  br label %ltop1
lend4:
  %v32 = load i64, ptr %l.n
  ret i64 %v32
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
