#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$repo_root"
lumen_exe=${LUMEN_EXE:-lumen}
cc -std=c11 -Wall -Wextra -Werror -pthread -fPIC -shared \
  examples/ffi/fixture.c -o examples/ffi/liblumen_ffi_fixture.so
cc -std=c11 -Wall -Wextra -Werror -fPIC -shared \
  examples/ffi/pin_fixture.c -o examples/ffi/liblumen_ffi_pin_fixture.so
expected=$(printf '%s\n' \
  42 14 18 17 3.0 'hello from C' 37 37 -128 255 \
  -32768 65535 -2147483648 4294967295 false true -5 255 \
  -28766 61234 -1999999877 4000000123 \
  -9223372036854775808 140737488355327 140737488355328 281474976710656 \
  -9223372036854775807 140737488355327 \
  123456 4000000000 123456 123456 10 55.0 136.0 1.25 2.5 1 10.0 \
  16 1234567 3.25 60 1 'AΩ🙂' 42 true true true true true false true true)
for engine in --interp --vm; do
  actual=$("$lumen_exe" run "$engine" examples/ffi/linux.lm)
  printf '%s\n' "$actual"
  if [ "$actual" != "$expected" ]; then
    echo "FFI fixture output mismatch for $engine" >&2
    exit 1
  fi
  variadic=$("$lumen_exe" run "$engine" examples/ffi/linux_variadic.lm)
  if [ "$variadic" != "$(printf '%s\n' 60 'value: 2.500, 9000000000' \
    'value: 10000000000.000, 9000000000' 'value: -0.125, 9000000000')" ]; then
    echo "variadic FFI fixture output mismatch for $engine: $variadic" >&2
    exit 1
  fi
  # C gets the whole text, and its strlen stops at the first NUL.
  interior_nul=$("$lumen_exe" run "$engine" examples/ffi/linux_interior_nul.lm)
  if [ "$interior_nul" != 1 ]; then
    echo "interior NUL FFI fixture output mismatch for $engine: $interior_nul" >&2
    exit 1
  fi
  for negative in \
    linux_wrong_arity.lm linux_range_error.lm linux_missing_symbol.lm \
    linux_invalid_utf8.lm linux_stale_handle.lm \
    linux_u64_max_return.lm linux_u64_negative_arg.lm linux_wrong_type.lm \
    linux_by_value_struct.lm linux_call_raw_float.lm; do
    if output=$("$lumen_exe" run "$engine" "examples/ffi/$negative" 2>&1); then
      echo "negative FFI fixture unexpectedly succeeded for $engine: $negative" >&2
      exit 1
    fi
    printf '%s\n' "$output"
    case "$negative:$output" in
      linux_wrong_arity.lm:*expected*2*got*1*) ;;
      linux_range_error.lm:*"expected an integer from -128 to 255, got 300"*) ;;
      linux_missing_symbol.lm:*"symbol 'lumen_ffi_missing'"*) ;;
      linux_invalid_utf8.lm:*"returned invalid UTF-8 for str"*) ;;
      linux_stale_handle.lm:*"invalid, closed, or stale symbol handle"*) ;;
      linux_u64_max_return.lm:*"outside Lumen's signed 64-bit range"*) ;;
      linux_u64_negative_arg.lm:*"outside Lumen's signed 64-bit range"*) ;;
      linux_wrong_type.lm:*"expected 'i32', found 'str'"*) ;;
      linux_by_value_struct.lm:*"by-value struct parameters are unsupported"*) ;;
      linux_call_raw_float.lm:*"floating-point arguments are unsupported"*) ;;
      *) echo "unexpected diagnostic for $negative under $engine" >&2; exit 1 ;;
    esac
  done
done
callback_program=$(mktemp "${TMPDIR:-/tmp}/lumen-ffi-callbacks.XXXXXX.lm")
trap 'rm -f "$callback_program"' EXIT HUP INT TERM
library_path="$(pwd)/examples/ffi/liblumen_ffi_fixture.so"
pin_library_path="$(pwd)/examples/ffi/liblumen_ffi_pin_fixture.so"
sed -e "s|@LIBRARY@|$library_path|g" \
  -e "s|@PIN_LIBRARY@|$pin_library_path|g" \
  examples/ffi/callbacks.lm.in > "$callback_program"
for engine in --interp --vm; do
  output=$("$lumen_exe" run "$engine" "$callback_program")
  printf '%s\n' "$output"
  case "$output" in
    *"callback fixture passed"*"post-engine callback: 0"*"post-engine pin loaded: 0"*) ;;
    *) echo "callback fixture output mismatch for $engine" >&2; exit 1 ;;
  esac
  for negative in linux_callback_float_signature.lm linux_callback_arity_mismatch.lm linux_callback_nine_args.lm linux_callback_unsupported_shape.lm; do
    if output=$("$lumen_exe" run "$engine" "examples/ffi/$negative" 2>&1); then
      echo "invalid callback registration unexpectedly succeeded: $negative under $engine" >&2
      exit 1
    fi
    case "$negative:$output" in
      linux_callback_float_signature.lm:*"floating-point callback signatures are unsupported"*) ;;
      linux_callback_arity_mismatch.lm:*"signature has 2 arguments but function accepts 1"*) ;;
      linux_callback_nine_args.lm:*"at most 8 arguments"*) ;;
      linux_callback_unsupported_shape.lm:*"unsupported signature type 'void'"*) ;;
      *) printf '%s\n' "$output" >&2; echo "unexpected callback diagnostic for $negative under $engine" >&2; exit 1 ;;
    esac
  done
done
