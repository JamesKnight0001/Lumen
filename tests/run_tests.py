#!/usr/bin/env python3
"""
Lumen differential conformance test runner.

For each .lm program, this runs it through BOTH the Tier-0 interpreter
(`lumen run`) and the native backend (`lumen build` + execute the .exe), and
checks THREE things for a "both" case:

  1. interp stdout == native stdout   (the byte-identical backend contract)
  2. interp stdout == EXPECTED stdout  (the output is actually CORRECT, not just
     agreed-upon — two backends could agree on a wrong answer)

Expected outputs are golden files under tests/expected/<name>.txt, captured from
the interpreter and reviewed for correctness. Regenerate them after an
intentional output change with:

    python run_tests.py --update-golden

Usage:
    python run_tests.py
"""

import json
import sys
import os
import re
import tempfile
import threading
from concurrent.futures import ThreadPoolExecutor

from processes import run_limited

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
IS_WIN = sys.platform == "win32"
EXE_EXT = ".exe" if IS_WIN else ""
DEFAULT_BIN = os.path.join(ROOT, "compiler", "target", "debug", "lumen" + EXE_EXT)
LUMEN = os.path.abspath(os.environ.get("LUMEN_TEST_COMPILER", os.environ.get("LUMEN_BIN", DEFAULT_BIN)))
EXAMPLES = os.path.join(ROOT, "examples")
EXPECTED_DIR = os.path.join(HERE, "expected")

# (file, mode, expected_stdout)
#   mode "both"       -> run interpreter AND native; require interp == native AND
#                        both == the golden expected output (tests/expected/*.txt)
#   mode "both_llvm"  -> "both" without the hosted assembly backend, for programs
#                        using constructs it does not support
#   mode "native"     -> both native backends == the golden, for programs that
#                        `lumen run` does not run in process (`thread.spawn`)
#   mode "native_llvm"-> "native" without the hosted assembly backend
#   mode "build"      -> LLVM must build + run with exit 0; the output is not checked
#   mode "error_line" -> runtime error must report the given source line (both backends)
#   mode "error_exact"-> runtime error: exit 1, golden stdout, and stderr equal to
#                        tests/expected/<name>.stderr on every engine. The case
#                        builds and runs in its own directory, so paths in the
#                        stderr are bare file names. See check_error_exact().
#
# The examples are a curated language tour plus the AI/ neural-network showcase;
# together they exercise every language feature. The differential check keeps the
# two backends identical; the golden check keeps the actual values correct.

# Fixed stdin scripts for interactive (`both_stdin`) examples. The same bytes are
# piped to BOTH backends and their stdout must match exactly. input() returns nil
# at end-of-stream, so the program terminates cleanly when the script runs out.
STDIN = {
    "28_calc_repl.lm":
        "3 + 4 * 2\n"
        "(3 + 4) * 2\n"
        "ans * 10\n"
        "let x = 9\n"
        "x * x\n"
        "let y = x + 1\n"
        "y * 2\n"
        "-5 + 2\n"
        "2 * (3 + -4)\n"
        "7 / 2\n"
        "1 / 0\n"
        "bogus +\n"
        "vars\n"
        "\n"
        "quit\n",
}

CASES = [
    # --- language tour (01–15): every feature, each byte-identical + goldened ---
    ("01_hello.lm",        "both",       None),
    ("02_variables.lm",    "both",       None),
    ("03_control_flow.lm", "both",       None),
    ("04_operators.lm",    "both",       None),
    ("05_strings.lm",      "both",       None),
    ("06_lists.lm",        "both",       None),
    ("07_maps.lm",         "both",       None),
    ("08_functions.lm",    "both",       None),
    ("09_structs.lm",      "both",       None),
    ("10_errors.lm",       "both",       None),   # try / catch / raise
    ("11_uncaught.lm",     "error_line", 5),      # uncaught fault reports its line
    ("12_modules.lm",      "both",       None),
    ("13_math.lm",         "both",       None),
    ("14_data.lm",         "both",       None),   # rand / json / time
    ("15_system.lm",       "both",       None),   # os.exec / system / args / exit
    ("16_files.lm",        "both",       None),   # os.mkdir / write / read / listdir / rename / remove / rmdir
    ("17_ffi_float.lm" if IS_WIN else "17_ffi_linux.lm", "both", None),   # FFI: float args/returns via libc/libm/msvcrt
    ("18_cbuf.lm",         "both",       None),   # FFI: C buffers (cffi) for structs/out-params
    ("19_net.lm",         "both",       None),   # net: TCP/UDP loopback (Winsock2)
    ("20_defaults.lm",    "both",       None),   # default function arguments
    ("21_maps.lm",        "both",       None),   # hashed interp map (S6): build/get/remove/iterate
    ("22_numkeys.lm",     "both",       None),   # int/float map keys unify (1 == 1.0), both backends
    ("23_optfix.lm",      "both",       None),   # optimizer fixpoint (S5): nested inline+fold collapses
    ("24_intlist.lm",     "both",       None),   # int-list unboxed read/store fast path (S3)
    ("25_intaccum.lm",    "both",       None),   # int-accumulator register promotion (S10)
    ("26_modpow2.lm",     "both",       None),   # x % 2^k via mask, not divide (S11)
    # --- newer features (40–44): str methods, match, destructuring, enums ---
    ("40_str_methods.lm",  "both",       None),
    ("41_match.lm",        "both",       None),
    ("42_destructure.lm",  "both",       None),
    ("43_enum.lm",         "both",       None),
    ("44_map_items.lm",    "both",       None),
    ("transformer_layer.lm", "both",     None),   # tensor kernels, generics, layers
    ("lua_vm_mini.lm",     "both_llvm",  None),   # a bytecode loop with @nogc, f16 and bf16
    ("flash_attention_rope.lm", "hosted", "flash_attn_rope ok=true o0=true\n"),   # its GPU kernel needs a build
    # --- edge-case goldens from tests/ (previously orphaned, never run) ---
    ("tests/golden_unicode.lm",      "both", None),  # bytes-everywhere string model
    ("tests/golden_int_edges.lm",    "both", None),  # int()/round() saturation edges
    ("tests/golden_tco_recursion.lm","both", None),  # deep recursion / tail calls
    ("tests/g_inf.lm",               "both", None),  # inf printing + int(inf)
    ("tests/g_nan.lm",               "both", None),  # NaN printing + int/round(NaN)
    # --- regression corpus for the P0/P1 fixes ---
    ("tests/regressions/top_dce.lm",         "both", None),
    ("tests/regressions/fstring_nested_spec.lm", "both", None),
    ("tests/regressions/main_once.lm",       "both", None),
    ("tests/regressions/method_dispatch.lm", "both", None),
    ("tests/regressions/map_python_methods.lm", "both", None),
    ("tests/regressions/list_pop_at.lm", "both", None),
    ("tests/regressions/bigint_large.lm", "both", None),  # long products, checked against identities
    ("tests/regressions/parallel_worker_errors.lm", "both", None),  # a try catches what a worker raises
    ("tests/regressions/callback_error_in_try.lm", "both", None),
    ("tests/regressions/net_poll_no_socket.lm", "both", None),  # a wait without a socket ends
    ("tests/regressions/generators_take_generators.lm", "both", None),  # loops with yield or await take one item at a time
    ("tests/regressions/string_python_methods.lm", "both", None),
    ("tests/regressions/text_characters.lm",  "both", None),
    ("tests/regressions/io_print.lm",         "both", None),
    ("tests/regressions/datetime_names.lm",   "both", None),
    ("tests/regressions/list_and_arena.lm",  "both", None),
    ("tests/regressions/fstr_nested.lm",     "both", None),
    ("tests/regressions/fromdot/main.lm",    "both", None),
    ("tests/regressions/pkgimport/main.lm",  "both", None),
    ("tests/regressions/range_cap.lm",       "both", None),
    ("tests/regressions/ascii_case.lm",      "both", None),
    ("tests/regressions/function_defaults.lm", "both", None),
    ("tests/regressions/nulstr.lm",          "both", None),
    ("tests/regressions/fndupe/main.lm",     "both", None),
    ("tests/regressions/recvfrom_clamp.lm",  "both", None),
    ("tests/regressions/bom.lm",             "both", None),
    ("tests/regressions/raw_calls.lm",       "both", None),
    ("tests/regressions/map_index.lm",       "both", None),
    ("tests/regressions/yield_brackets.lm",  "both", None),
    ("tests/regressions/yield_as_name.lm",   "both", None),
    ("tests/regressions/await_order_left_to_right.lm", "both", None),
    ("tests/regressions/await_order_static.lm", "both", None),
    ("tests/regressions/list_fastpath.lm",   "both", None),
    ("tests/regressions/gc_churn.lm",        "both", None),
    # Pass-3 regressions (P3-01..P3-11). Each failed on the pre-fix tree.
    ("tests/regressions/arena_user_method.lm", "both", None),
    ("tests/regressions/dispatch_unknown_receiver.lm", "both", None),
    ("tests/regressions/dispatch_runtime_tag.lm", "both", None),
    ("tests/regressions/dispatch_defaults_wide.lm", "both", None),
    ("tests/regressions/dispatch_arity_error.lm", "error_line", 16),
    ("tests/regressions/map_on_param.lm",    "both", None),
    ("tests/regressions/filter_on_param.lm", "both", None),
    ("tests/regressions/closure_param_cell.lm", "both", None),
    ("tests/regressions/lambda_block_let.lm", "both", None),
    ("tests/regressions/desugar_branch_kind.lm", "both", None),
    ("tests/regressions/deep_value_gc.lm",   "both", None),
    ("tests/regressions/lambda_name_collision.lm", "both", None),
    ("tests/regressions/typed_float_params.lm", "both", None),
    ("tests/regressions/bitwise_const.lm", "both", None),
    ("tests/regressions/systems_memory.lm", "both", None),
    ("tests/regressions/int64_range.lm",    "both", None),  # i64 range, wrap and saturation on every engine
    ("tests/regressions/float_shortest.lm", "both", None),  # shortest round-trip float text (Ryu)
    ("tests/regressions/caught_raise_memory.lm", "both", None),  # caught raises give back scratch buffers
    ("tests/regressions/numeric_text_parse.lm", "both", None),  # int()/float() of text raise on bad input everywhere
    ("tests/regressions/fused_compare_branches.lm", "both", None),  # fused VM compare-branch and immediate ops keep generic semantics
    ("tests/regressions/operator_error_messages.lm", "both", None),  # operator and truthiness errors read the same on every engine
    ("tests/regressions/top_level_comprehensions.lm", "both", None),  # comprehensions and map/filter work in top-level code on the VM
    ("tests/regressions/map_comprehensions.lm", "both", None),  # LANG-81
    ("tests/regressions/iterable_kinds.lm", "both", None),  # LANG-82
    ("tests/regressions/await_in_comprehensions.lm", "both", None),  # LANG-83
    ("tests/regressions/list_comprehension_names.lm", "both", None),  # LANG-84
    ("tests/regressions/stdlib_csv.lm", "both", None),  # the csv module is written in Lumen and embedded in the compiler
    ("tests/regressions/stdlib_csv_wrong_types.lm", "both", None),  # csv names the argument type it got, in one message on every engine
    ("tests/regressions/str_find_start.lm", "both", None),  # str.find(sub, start) follows Python on every engine
    ("tests/regressions/vm_frame_stack.lm", "both", None),  # deep, wide calls overflow the VM register stack into heap frames
    ("tests/regressions/join_and_fstring_text.lm", "both", None),  # join and f-string fast paths keep each value's text
    ("tests/regressions/gc_exact_roots.lm", "both", None),  # values held by local lists, maps and deques survive collection
    ("tests/regressions/loop_variable_after_loop.lm", "both", None),  # a loop variable keeps its last value after the loop
    ("tests/regressions/loop_updates_survive_raise.lm", "both", None),  # a handler sees the updates a loop made before raising
    ("tests/regressions/map_get_default_always_runs.lm", "both", None),  # map.get evaluates its default even on a hit
    ("tests/regressions/struct_fields_evaluate_as_written.lm", "both", None),  # constructor fields run in call order
    ("tests/regressions/method_receiver_before_arguments.lm", "both", None),  # an argument cannot swap the receiver
    ("tests/regressions/machine_numbers.lm", "both_llvm", None),
    ("tests/regressions/low_level_methods.lm", "both_llvm", None),
    ("tests/regressions/functions_for_c.lm", "both", None),
    ("tests/regressions/number_suffixes.lm", "both_llvm", None),
    ("tests/regressions/generic_method_without_instance.lm", "both", None),
    ("tests/regressions/smallest_int.lm", "both", None),
    ("tests/regressions/deflate_same_bytes.lm", "both", None),
    ("tests/regressions/nogc_fn_pointer_args.lm", "both_llvm", None),  # @nogc fns passed by name to fn-pointer params run natively
    ("tests/regressions/ordered_map_deletion.lm", "both", None),
    ("tests/regressions/boxed_nan_keys.lm", "both", None),
    ("tests/regressions/closure_forms.lm", "both", None),
    ("tests/regressions/reference_equality_aliases.lm", "both", None),
    ("tests/regressions/gc_loop_list_lifetime.lm", "both", None),
    ("tests/regressions/vm_try_catch_errors.lm", "both", None),
    ("tests/regressions/static_globals.lm", "both", None),
    ("tests/regressions/print_args_then_output.lm", "both", None),
    ("tests/regressions/vm_catchable_loop_errors.lm", "both", None),
    ("tests/regressions/field_on_non_struct.lm", "both", None),
    ("tests/regressions/field_and_method_reuse.lm", "both", None),  # VM field and method caches (PERF-18)
    ("tests/regressions/c_argument_kinds.lm", "both", None),  # a list is no C argument, whatever its type
    ("tests/regressions/c_argument_widths.lm", "both", None),  # a number that loses bits is refused
    ("tests/regressions/argument_counts.lm", "both", None),  # a wrong count or receiver raises the same text
    ("tests/regressions/method_of_another_type.lm", "both", None),
    ("tests/regressions/call_of_no_function.lm", "both", None),
    ("tests/regressions/variables_named_like_modules.lm", "both", None),
    ("tests/regressions/c_function_names.lm", "both", None),
    ("tests/regressions/unix_socket_paths.lm", "both", None),
    ("tests/regressions/int_where_float_is_expected.lm", "both", None),
    ("tests/regressions/wrong_text_with_odd_bytes.lm", "both", None),
    ("tests/regressions/function_text.lm", "both", None),
    ("tests/regressions/generic_calls_with_any_value.lm", "both", None),
    ("tests/regressions/pointer_item_fields.lm", "both", None),
    ("tests/regressions/raise_value.lm", "both", None),  # `catch` binds the raised value
    ("tests/regressions/async_try_in_for.lm", "both", None),
    ("tests/regressions/cast_rules.lm", "both", None),  # `v as T` has one rule on every engine
    ("tests/regressions/cast_rules_nogc.lm", "both_llvm", None),
    ("tests/regressions/casts_refuse_objects.lm", "both", None),  # a list has no number for a cast or a C field
    ("tests/regressions/cipher_buffers.lm", "both", None),  # a caught error releases each copy of a key once
    ("tests/regressions/container_handles.lm", "both", None),  # wrong and freed handles of deque, heap and buffers
    ("tests/regressions/archives.lm", "both", None),  # tar and zip of other programs, and damaged ones
    ("tests/regressions/atomic_operations.lm", "both", None),  # every function of `atomic`
    ("tests/regressions/container_threads.lm", "native", None),  # threads that each use containers of their own
    ("tests/regressions/thread_objects.lm", "native", None),  # objects that go from one thread to another
    ("tests/regressions/thread_memory.lm", "native", None),  # shared objects are freed, also at the end of a thread
    ("tests/regressions/thread_waits.lm", "native", None),  # a collection while other threads wait
    ("tests/regressions/thread_statics.lm", "native", None),  # threads that write a static
    ("tests/regressions/ws_unreachable.lm", "both", None),
    ("tests/regressions/struct_key_methods.lm", "both", None),  # keys whose methods change the map, raise or have no hash
    ("tests/regressions/thread_races.lm", "native", None),  # threads that change one list, map or set
    ("tests/regressions/nogc_number_arguments.lm", "both_llvm", None),  # nor for a parameter of a @nogc function
    ("tests/regressions/nogc_builtin_names.lm", "both_llvm", None),  # `@nogc fn ord` is not the builtin
    ("tests/regressions/string_class_methods.lm", "both", None),  # isalpha and the like, and a condition that is no bool
    ("tests/regressions/async_return_in_for.lm", "both", None),  # return and defer in a loop that never waits
    ("tests/regressions/const_in_a_function.lm", "both", None),
    ("tests/regressions/variant_payload_values.lm", "both", None),
    ("tests/regressions/int_with_base.lm", "both", None),
    ("tests/regressions/strip_characters.lm", "both", None),
    ("tests/regressions/typed_long_lists.lm", "both", None),
    ("tests/regressions/const_of_any_value.lm", "both", None),
    ("tests/regressions/typed_lambdas.lm", "both", None),
    ("tests/regressions/math_constants.lm", "both", None),
    ("tests/regressions/names_in_parentheses.lm", "both", None),
    ("tests/regressions/peer_addresses_and_sha1.lm", "both", None),
    ("tests/regressions/list_patterns.lm", "both", None),
    ("tests/regressions/await_of_every_form.lm", "both", None),
    ("tests/regressions/spread_of_an_expression.lm", "both", None),
    ("tests/regressions/functions_with_defaults_in_finally.lm", "both", None),
    ("tests/regressions/match_constants.lm", "both", None),  # `case NAME:` compares with a constant
    ("tests/regressions/index_and_fstring_text.lm", "both", None),  # the index and the length in the error, f"{n=}"
    ("tests/regressions/function_in_a_field.lm", "both", None),  # button.on_click(e)
    ("tests/regressions/sync_handles.lm", "both", None),  # each lock and channel: made, used, freed, refused
    ("tests/regressions/cube_root.lm", "both", None),  # the nearest float, whatever the C library rounds to
    ("tests/regressions/nogc_cube_root.lm", "both_llvm", None),  # and the same in @nogc code
    ("tests/regressions/low_level_struct_copies.lm", "both_llvm", None),
    ("tests/regressions/math_of_large_numbers.lm", "both_llvm", None),
    ("tests/regressions/cast_error_line.lm", "error_line", 6),
    ("tests/regressions/calls_inside_casts.lm", "both", None),  # they count when a parameter gets a machine type
    ("tests/regressions/casts_to_float.lm", "both", None),
    ("tests/regressions/half_float_casts.lm", "build", None),
    ("tests/regressions/closure_callbacks.lm", "both", None),  # C calls closures with captures, and reads strings by address
    ("tests/regressions/unicode_paths_env.lm", "both", None),  # environment variables and file paths are UTF-8 on every engine
    # One runtime error format on every engine (LANG-25)
    ("tests/regressions/fault_entry.lm", "error_exact", None),
    ("tests/regressions/fault_import.lm", "error_exact", None),
    ("tests/regressions/fault_after_catch.lm", "error_exact", None),
    ("tests/regressions/fault_null_pointer.lm", "error_exact", None),
    ("tests/regressions/null_pointer_caught.lm", "both_llvm", None),
    ("tests/regressions/fault_key.lm", "error_exact", None),
    ("tests/regressions/fault_tab_indent.lm", "error_exact", None),
    ("tests/regressions/fault_lambda.lm", "error_exact", None),
    ("tests/regressions/fault_through_cleanup.lm", "error_exact", None),
    ("tests/regressions/fault_in_own_cleanup.lm", "error_exact", None),
    ("tests/regressions/fault_top_level_cleanup.lm", "error_exact", None),
    ("tests/regressions/map_filter_callback_gc.lm", "both", None),
    ("tests/regressions/annotated_repr_c_values.lm", "both", None),
    ("tests/regressions/extern_c_library.lm", "both", None),
    ("tests/regressions/embed_files/main.lm", "both", None),
    ("tests/regressions/user_function_builtin_names.lm", "both", None),
    ("tests/regressions/shadow_names/main.lm", "both", None),
    ("tests/regressions/shadow_names_in_scopes.lm", "both", None),
    ("tests/regressions/shadow_module_names.lm", "both", None),
    ("tests/regressions/imported_struct_names.lm", "both", None),
    ("tests/regressions/operand_types_in_errors.lm", "both", None),
    ("tests/regressions/durable_files.lm", "both", None),
    ("tests/regressions/string_bytes.lm", "both", None),
    ("tests/regressions/functions_in_statics.lm", "both", None),
    ("tests/regressions/http_incomplete_requests.lm", "both", None),
    ("tests/regressions/http_chunked_requests.lm", "both", None),
    ("tests/regressions/file_locks.lm", "both", None),
    ("tests/regressions/json_wrong_texts.lm", "both", None),
    ("tests/regressions/broken_input.lm", "both", None),
    ("tests/regressions/toml_files.lm", "both", None),
    ("tests/regressions/regex_search.lm", "both", None),
    ("tests/regressions/regex_classes.lm", "both", None),
    ("tests/regressions/unpack_limits.lm", "both", None),
    ("tests/regressions/builtin_values.lm", "both", None),
    ("tests/regressions/unset_variables.lm", "both", None),
    ("tests/regressions/scope_reads.lm", "both", None),  # functions read top-level variables
    ("tests/regressions/scope_locals.lm", "both", None),  # an assignment in a function is local
    ("tests/regressions/scope_unset.lm", "both", None),
    ("tests/regressions/type_annotations.lm", "both", None),  # what fits, and what is found when it runs
    ("tests/regressions/fault_annotation.lm", "error_exact", None),
    ("tests/regressions/assert_message.lm", "both", None),
    ("tests/regressions/map_types.lm", "both", None),
    ("tests/regressions/fault_assert_message.lm", "error_exact", None),
    ("tests/regressions/scope_modules/main.lm", "both", None),  # each file has its own top level
    ("tests/regressions/format_specs.lm", "both", None),
    ("tests/regressions/round_digits.lm", "both", None),
    ("tests/regressions/sorted_any_all.lm", "both", None),
    ("tests/regressions/sort_order.lm", "both", None),
    ("tests/regressions/enum_values.lm", "both", None),
    ("tests/regressions/container_keys.lm", "both", None),
    ("tests/regressions/container_key_threads.lm", "native", None),
    ("tests/regressions/method_argument_errors.lm", "both", None),
    ("tests/regressions/library_argument_errors.lm", "both", None),
    ("tests/regressions/enum_value_uncaught.lm", "error_exact", None),
    ("tests/regressions/sort_lists_and_structs.lm", "both", None),
    ("tests/regressions/struct_keys.lm", "both", None),  # maps find struct keys by their hash
    ("tests/regressions/struct_keys_without_hash.lm", "both", None),
    ("tests/regressions/struct_sets.lm", "both", None),
    ("tests/regressions/python_forms.lm", "both", None),
    ("tests/regressions/comparison_chains.lm", "both", None),
    ("tests/regressions/one_line_blocks.lm", "both", None),
    ("tests/regressions/continued_lines.lm", "both", None),
    ("tests/regressions/block_functions_in_calls.lm", "both", None),
    ("tests/regressions/several_values.lm", "both", None),
    ("tests/regressions/named_arguments.lm", "both", None),
    ("tests/regressions/methods_of_one_name.lm", "both", None),
    ("tests/regressions/operands_without_meaning.lm", "both", None),
    ("tests/regressions/wrong_kinds_of_values.lm", "both", None),
    ("tests/regressions/type_parameters_in_brackets.lm", "both", None),
    ("tests/regressions/struct_names_as_functions.lm", "both", None),
    ("tests/regressions/struct_fields_not_given.lm", "both", None),
    ("tests/regressions/compound_with_checked_fields.lm", "both", None),
    ("tests/regressions/defaults_inside_await.lm", "both", None),
    ("tests/regressions/names_of_builtins_stay_apart.lm", "both", None),
    ("tests/regressions/module_variables_use_every_form.lm", "both", None),
    ("tests/regressions/words_as_names.lm", "both", None),
    ("tests/regressions/nested_function_defaults.lm", "both", None),
    ("tests/regressions/nan_values.lm", "both", None),
    ("tests/regressions/index_type_errors.lm", "both", None),
    ("tests/regressions/read_after_write.lm", "both", None),
    ("tests/regressions/process_output_bytes.lm", "both", None),
    ("tests/regressions/assignment_order.lm", "both", None),
    ("tests/regressions/assignment_order_faults.lm", "both", None),
    ("tests/regressions/assignment_order_pointer.lm", "both", None),
    ("tests/regressions/assignment_order_static.lm", "both", None),
    ("tests/regressions/lib_factorial_range.lm", "both", None),
    ("tests/regressions/lib_io_modes.lm", "both", None),
    ("tests/regressions/lib_url_query.lm", "both", None),
    ("tests/regressions/lib_big_numbers.lm", "both", None),
    ("tests/regressions/lib_bytes_args.lm", "both", None),
    ("tests/regressions/lib_toml_old.lm", "both", None),
    ("tests/regressions/lib_no_crash.lm", "both", None),
    ("tests/regressions/tensor_f32_values.lm", "both", None),
    ("tests/regressions/tensor_bad_operands.lm", "both", None),
    ("tests/regressions/lib_same_values.lm", "both", None),
    ("tests/regressions/lib_same_errors.lm", "both", None),
    ("tests/regressions/lib_sqlite_step.lm", "both", None),
    ("tests/regressions/lib_level_and_pattern.lm", "both", None),
    ("tests/regressions/lib_handles_and_sizes.lm", "both", None),
    ("tests/regressions/math_digits.lm", "both", None),
    ("tests/regressions/shell_and_file_facts.lm", "both", None),
    ("tests/regressions/loop_changes_through_aliases.lm", "both", None),
    ("tests/regressions/tensor_nd_limits.lm", "both", None),
    ("tests/regressions/bigint_division.lm", "both", None),
    ("tests/regressions/wrong_kinds_of_arguments.lm", "both", None),
    ("tests/regressions/nested_steps.lm", "both", None),
    ("tests/regressions/loop_changes_in_methods.lm", "both", None),
    ("tests/regressions/generator_arguments.lm", "both", None),
    ("tests/regressions/list_order.lm", "both", None),
    ("tests/regressions/loop_changes.lm", "both", None),
    ("tests/regressions/json_depth.lm", "both", None),
    ("tests/regressions/wrong_text_raises.lm", "both", None),
    ("tests/regressions/integer_overflow.lm", "both", None),
    ("tests/regressions/byte_literals_are_pointers.lm", "both", None),
    ("tests/regressions/characters_and_bytes.lm", "both", None),
    ("tests/regressions/list_and_text_operators.lm", "both", None),
    ("tests/regressions/operator_keeps_its_operand.lm", "both", None),
    ("tests/regressions/equality_by_content.lm", "both", None),
    # --- multi-file showcases (kept) ---
    ("project/main.lm",    "both",       None),
    ("relimports/main.lm", "both",       None),   # relative imports (.mod / ..mod)
    ("stocksim/main.lm",   "both",       None),
    ("dodge/replay_fixture.lm", "both", None),
]

def case_path(fname):
    # "tests/..." entries resolve against the repo root (edge-case goldens that
    # live beside this runner); everything else is an examples/ tour file.
    if fname.startswith("tests/"):
        return os.path.join(ROOT, fname)
    return os.path.join(EXAMPLES, fname)

def golden_path(fname):
    return os.path.join(EXPECTED_DIR, fname.replace("/", "__") + ".txt")

def stderr_golden_path(fname):
    return os.path.join(EXPECTED_DIR, fname.replace("/", "__") + ".stderr")

# Programs print UTF-8; a byte string cut inside a character does not decode,
# and must survive the comparison and the golden file unchanged.
UTF8 = {"encoding": "utf-8", "errors": "surrogateescape"}
# Seconds for one build or one run of a case. A program that hangs is ended and
# named, instead of holding up the suite until the gate gives up on all of it.
TIME_LIMIT = int(os.environ.get("LUMEN_TEST_TIMEOUT", "300"))


def load_expected(fname, path=None):
    p = path or golden_path(fname)
    if not os.path.exists(p):
        return None
    with open(p, newline="", **UTF8) as fh:
        return norm(fh.read())

# Every native build gets its own executable in a per-run directory. One
# shared %TEMP%\lumen_test.exe broke concurrent runs and failed with
# "Permission denied" whenever the previous executable was still locked
# (for example while a virus scanner held it).
_EXE_DIR = tempfile.mkdtemp(prefix="lumen_tests_")
_exe_count = [0]

# Cases whose cost grows quadratically when the collector runs at every safe
# point. Under LUMEN_GC_STRESS / LUMEN_CYCLE_STRESS they run without those
# variables, and their result line says so.
STRESS_VARS = ("LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS")
STRESS_EXEMPT = {
    "tests/regressions/deep_value_gc.lm":
        "each collection walks the 60000-deep list, so stress mode is quadratic",
    "tests/regressions/static_globals.lm":
        "each collection walks the 15000-entry cache, so stress mode is quadratic "
        "(interpreter: 0.5 s, 1.5 s, 6.3 s at 1000, 2000, 4000 keys)",
}
_local = threading.local()   # per-thread list of stress variables to drop
_count_lock = threading.Lock()
# Cases that open sockets run one at a time after the parallel batch.
SERIAL = {"19_net.lm", "tests/regressions/recvfrom_clamp.lm"}


def case_env():
    env = dict(os.environ)
    for k in getattr(_local, "drop", ()):
        env.pop(k, None)
    return env


def fresh_exe():
    with _count_lock:
        _exe_count[0] += 1
        n = _exe_count[0]
    return os.path.join(_EXE_DIR, f"t{n}{EXE_EXT}")

def norm(s):
    return s.replace("\r\n", "\n")

# ---- explicit engine matrix (TEST-08) ----
# `lumen run` alone picks the VM, may fall back or route to native code, so
# every hosted run names its engine and pins the routing variables.
OPT_SETTINGS = (True, False)   # Lumen optimizer on, then LUMEN_NO_OPT=1


def engines_for(mode):
    only = os.environ.get("LUMEN_TEST_ENGINE")
    if only:
        return (only,)
    if mode == "both_llvm":
        return ("vm", "interp", "llvm")
    if mode == "native_llvm":
        return ("llvm",)
    if mode == "native":
        return ("llvm", "asm") if IS_WIN else ("llvm",)
    return ("vm", "interp", "llvm", "asm") if IS_WIN else ("vm", "interp", "llvm")


def run_limited_case(cmd, env, cwd, stdin=None):
    """Returns (exit code, stdout, stderr); the code is None after TIME_LIMIT
    and for a program that the system does not start (a virus scanner)."""
    try:
        code, out, err = run_limited(cmd, timeout=TIME_LIMIT, env=env, cwd=cwd, stdin=stdin, errors=UTF8["errors"])
    except OSError as e:
        return None, "", f"cannot start {os.path.basename(cmd[0])}: {e}"
    if code is None:
        err = f"no end after {TIME_LIMIT} s. {norm(out)[-200:]} {norm(err)[-200:]}"
    return code, norm(out), norm(err)


def run_engine(path, engine, optimize=True, stdin=None, in_dir=False):
    """Run `path` on one engine. Returns (exit code or None if the build
    failed or the program did not start or end, stdout, stderr). With in_dir, the build and the
    run happen in the file's directory and the compiler gets the bare file name."""
    cwd = None
    if in_dir:
        cwd, path = os.path.split(path)
    env = case_env()
    env.pop("LUMEN_NO_OPT", None)
    if not optimize:
        env["LUMEN_NO_OPT"] = "1"
    if engine in ("vm", "interp"):
        env["LUMEN_RUN_NATIVE"] = "0"
        if engine == "vm":
            env["LUMEN_VM_STRICT"] = "1"
        else:
            env.pop("LUMEN_VM_STRICT", None)
        return run_limited_case([LUMEN, "run", "--" + engine, path], env, cwd, stdin)
    exe = fresh_exe()
    debug = ["-g"] if engine == "llvm" and os.environ.get("LUMEN_TEST_DEBUG_BUILDS") else []
    code, _, err = run_limited_case([LUMEN, "build", path, "-o", exe, "--backend", engine, *debug], env, cwd)
    if code != 0:
        return None, "", "BUILD FAILED:\n" + err
    return run_limited_case([exe], case_env(), cwd, stdin)


def combo_name(engine, optimize):
    return engine if optimize else engine + " no-opt"


def reports_line(stderr, n):
    """Every engine prints "--> path:N:col"; the CLI adds a source snippet."""
    return (("(line %d)" % n) in stderr or ("--> line %d" % n) in stderr
            or re.search(r"(^|\n)\s*%d \|" % n, stderr) is not None
            or re.search(r"--> .*:%d:\d+\n" % n, stderr) is not None)


def split_trace(stderr):
    """(everything before `stack trace:`, frame names, innermost first)."""
    head, _, tail = stderr.partition("stack trace:\n")
    return head, [re.sub(r"^  #\d+ ", "", line) for line in tail.splitlines()]


def check_error_exact(eng, opt, rc, err, golden):
    """What is wrong with one engine's fatal error, or None.

    stderr must equal the golden byte for byte. Two rules relax the trace:
    optimized LLVM may inline a function away, so its frames must be an ordered
    subsequence of the golden's that ends in the same outermost frame; and
    native traces outside Windows have no function names, so only the text
    before the trace counts there."""
    if rc != 1:
        return f"exit {rc}, expected 1: {err.strip()[:300]!r}"
    native = eng in ("llvm", "asm")
    head, frames = split_trace(err)
    want_head, want_frames = split_trace(golden)
    if native and not IS_WIN:
        same = head == want_head
    elif eng == "llvm" and opt:
        rest = iter(want_frames)
        same = (head == want_head and frames[-1:] == want_frames[-1:]
                and all(f in rest for f in frames))
    else:
        same = err == golden
    return None if same else f"stderr {err!r}, expected {golden!r}"


def check_case(fname, mode, expected, runner=None):
    """Run one case over its engine matrix. Returns (ok, label, problems,
    records); records has one entry per engine and optimizer setting."""
    runner = runner or run_engine
    path = case_path(fname)
    stdin = STDIN.get(fname) if mode == "both_stdin" else None
    if mode in ("both", "both_llvm", "both_stdin", "error_line", "error_exact", "native", "native_llvm"):
        engines = engines_for(mode)
    elif mode == "build":
        engines = ("llvm",)
    else:
        engines = ("vm", "interp")
    want = want_err = None
    run_args = {}
    if mode == "error_exact":
        want = load_expected(fname)
        want_err = load_expected(fname, stderr_golden_path(fname))
        run_args = {"in_dir": True}
    elif mode in ("both", "both_llvm", "native", "native_llvm"):
        want = load_expected("17_ffi_float.lm" if fname == "17_ffi_linux.lm" else fname)
    elif mode not in ("both_stdin", "build", "error_line"):
        want = expected
    records, problems = [], []
    if mode == "error_exact" and want_err is None:
        problems.append(f"MISSING golden: {stderr_golden_path(fname)} (write it by hand)")
    for opt in OPT_SETTINGS:
        for eng in engines:
            rc, out, err = runner(path, eng, opt, stdin, **run_args)
            records.append({"case": fname, "engine": eng, "optimize": opt, "exit": rc,
                            "stdout": out})
            name = combo_name(eng, opt)
            if rc is None:
                problems.append(f"{name}: {err.strip()[:300]}")
            elif mode == "error_line":
                if rc == 0:
                    problems.append(f"{name}: exit 0, expected a runtime error")
                elif not reports_line(err, expected):
                    problems.append(f"{name}: error does not report line {expected}: {err!r}")
            elif mode == "error_exact":
                wrong = check_error_exact(eng, opt, rc, err, want_err or "")
                if wrong:
                    problems.append(f"{name}: {wrong}")
            elif rc != 0:
                problems.append(f"{name}: exit {rc}: {err.strip()[:300]!r}")
    required = {(e, o) for e in engines for o in OPT_SETTINGS}
    seen = {(r["engine"], r["optimize"]) for r in records}
    if seen != required:
        problems.append(f"omitted combinations: {sorted(required - seen)}")
    outs = {combo_name(r["engine"], r["optimize"]): r["stdout"] for r in records}
    if want is not None:
        for name, out in outs.items():
            if out != want:
                problems.append(f"{name}: got {out!r}, expected {want!r}")
    elif mode in ("both", "both_llvm", "native", "native_llvm", "error_exact"):
        problems.append(f"MISSING golden: {golden_path(fname)} (run: python run_tests.py "
                        "--update-golden)")
    else:
        ref_name, ref = next(iter(outs.items()))
        for name, out in outs.items():
            if out != ref:
                problems.append(f"{name}: stdout {out!r} differs from {ref_name}: {ref!r}")
    what = {"error_exact": "report the golden runtime error", "build": "builds and exits 0", "both_stdin": "agree with piped stdin",
            "error_line": f"report a runtime error at line {expected}"}.get(mode, "== expected")
    label = f"{', '.join(engines)} x opt on/off {what}"
    return not problems, label, problems, records


def main():
    if not os.path.exists(LUMEN):
        print("ERROR: build the compiler first: cd compiler && cargo build")
        sys.exit(2)

    update = "--update-golden" in sys.argv
    if update:
        os.makedirs(EXPECTED_DIR, exist_ok=True)
        n = 0
        for fname, mode, _ in CASES:
            if mode not in ("both", "native", "native_llvm"):
                continue
            _, io, _ = run_engine(case_path(fname), "vm" if mode == "both" else "llvm")
            with open(golden_path(fname), "w", newline="", **UTF8) as fh:
                fh.write(io)
            n += 1
        print(f"updated {n} golden files in {EXPECTED_DIR}")
        return

    passed = 0
    failed = 0
    all_records = []

    def run_case(case):
        fname, mode, expected = case
        exempt = STRESS_EXEMPT.get(fname)
        _local.drop = [k for k in STRESS_VARS if exempt and os.environ.get(k)]
        note = f"       note: {fname} runs without {', '.join(_local.drop)}: {exempt}" \
            if _local.drop else None
        return (fname, note) + check_case(fname, mode, expected)

    # Cases are independent: each engine run builds into its own file. They
    # run in parallel and report in CASES order.
    workers = int(os.environ.get("LUMEN_TEST_JOBS", min(8, os.cpu_count() or 1)))
    parallel = [c for c in CASES if c[0] not in SERIAL]
    serial = [c for c in CASES if c[0] in SERIAL]
    with ThreadPoolExecutor(max_workers=max(1, workers)) as pool:
        results = list(pool.map(run_case, parallel)) + [run_case(c) for c in serial]
    for fname, note, ok, label, problems, records in results:
        if note:
            print(note)
        all_records.extend(records)
        print(f"[{'PASS' if ok else 'FAIL'}] {fname}  ({label})")
        for line in problems:
            print(f"       {line}")
        passed += ok; failed += (not ok)

    print("=" * 50)
    if "--records" in sys.argv:
        with open(sys.argv[sys.argv.index("--records") + 1], "w", **UTF8) as fh:
            json.dump(all_records, fh, indent=1)
    print(f"RESULT: {passed} passed, {failed} failed ({len(all_records)} engine runs)")
    sys.exit(0 if failed == 0 else 1)

if __name__ == "__main__":
    sys.stdout.reconfigure(errors="backslashreplace")
    try:
        main()
    finally:
        import shutil
        shutil.rmtree(_EXE_DIR, ignore_errors=True)
