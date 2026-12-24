$ErrorActionPreference = "Stop"
# GitHub shows an annotation to everybody, and the log only after a login.
trap {
    if ($env:GITHUB_ACTIONS) { Write-Host "::error file=examples/ffi/run-windows.ps1::$("$_" -replace "\r?\n", "%0A")" }
    break
}
# Lumen writes UTF-8; Windows PowerShell 5 would otherwise decode it with the console code page.
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "../..")).Path
Set-Location $repoRoot
$lumenExe = if ($env:LUMEN_EXE) { $env:LUMEN_EXE } else { "lumen" }
# Run Lumen and capture stdout and stderr as text. A local "Continue" keeps
# Windows PowerShell 5 from turning the expected stderr into a terminating
# NativeCommandError; $LASTEXITCODE still reports the exit status.
function Invoke-LumenCapture {
    $ErrorActionPreference = "Continue"
    & $lumenExe @args 2>&1 | ForEach-Object { "$_" }
}
gcc -std=c11 -Wall -Wextra -Werror -shared examples/ffi/fixture.c -o examples/ffi/lumen_ffi_fixture.dll
if ($LASTEXITCODE -ne 0) { throw "gcc failed with exit code $LASTEXITCODE" }
gcc -std=c11 -Wall -Wextra -Werror -shared examples/ffi/pin_fixture.c -o examples/ffi/lumen_ffi_pin_fixture.dll
if ($LASTEXITCODE -ne 0) { throw "gcc failed with exit code $LASTEXITCODE" }
$expected = @(
    "42", "16", "18", "17", "3.0", "hello from C", "37", "37",
    "-128", "255", "-32768", "65535", "-2147483648", "4294967295", "false", "true",
    "-5", "255", "-28766", "61234", "-1999999877", "4000000123",
    "-9223372036854775808", "140737488355327", "140737488355328", "281474976710656",
    "-9223372036854775807", "140737488355327",
    "123456", "4000000000", "123456", "123456", "10", "55.0", "136.0", "1.25", "2.5",
    "1", "10.0", "16", "1234567", "3.25", "60", "1", ("A" + [char]0x03A9 + [char]::ConvertFromUtf32(0x1F642)), "42",
    "true", "true", "true", "true", "true", "false", "true", "true"
)
foreach ($engine in @("--interp", "--vm")) {
    $actualOutput = @(& $lumenExe run $engine examples/ffi/windows.lm)
    if ($LASTEXITCODE -ne 0) { throw "Lumen FFI fixture failed for $engine with exit code $LASTEXITCODE" }
    $actual = @($actualOutput | ForEach-Object { "$_".TrimEnd() })
    $actual | ForEach-Object { Write-Output $_ }
    if ($actual.Count -ne $expected.Count) { throw "FFI fixture output line count mismatch for $engine" }
    for ($i = 0; $i -lt $expected.Count; $i++) {
        if ($actual[$i] -ne $expected[$i]) { throw "FFI fixture output mismatch for $engine at line $($i + 1): '$($actual[$i])'" }
    }
    $variadic = @(& $lumenExe run $engine examples/ffi/windows_variadic.lm | ForEach-Object { "$_".TrimEnd() }) -join "|"
    if ($variadic -ne "60|value: 2.500, 9000000000|value: 10000000000.000, 9000000000|value: -0.125, 9000000000") {
        throw "Variadic FFI fixture output mismatch for ${engine}: $variadic"
    }
    # C gets the whole text, and its strlen stops at the first NUL.
    $interiorNul = @(& $lumenExe run $engine examples/ffi/windows_interior_nul.lm | ForEach-Object { "$_".TrimEnd() }) -join "|"
    if ($interiorNul -ne "1") { throw "Interior NUL FFI fixture output mismatch for ${engine}: $interiorNul" }
    $staleOutput = @(Invoke-LumenCapture run $engine examples/ffi/windows_stale_handle.lm)
    if ($LASTEXITCODE -eq 0) { throw "Stale symbol handle unexpectedly succeeded for $engine" }
    $staleText = $staleOutput -join "`n"
    if ($staleText -notmatch 'invalid, closed, or stale symbol handle') { throw "Stale symbol handle produced an unexpected error for ${engine}: $staleText" }
    $staleOutput | ForEach-Object { Write-Output $_ }
    $negativeFixtures = @(
        @{ File = "windows_wrong_arity.lm"; Pattern = "expected\s+2(?: arguments)?, got 1" },
        @{ File = "windows_range_error.lm"; Pattern = "expected an integer from -128 to 255, got 300" },
        @{ File = "windows_missing_symbol.lm"; Pattern = "symbol 'lumen_ffi_missing'" },
        @{ File = "windows_invalid_utf8.lm"; Pattern = "returned invalid UTF-8 for str" },
        @{ File = "windows_u64_max_return.lm"; Pattern = "outside Lumen's signed 64-bit range" },
        @{ File = "windows_u64_negative_arg.lm"; Pattern = "outside Lumen's signed 64-bit range" },
        @{ File = "windows_wrong_type.lm"; Pattern = "expected 'i32', found 'str'" },
        @{ File = "windows_by_value_struct.lm"; Pattern = "by-value struct parameters are unsupported" },
        @{ File = "windows_call_raw_float.lm"; Pattern = "floating-point arguments are unsupported" }
    )
    foreach ($fixture in $negativeFixtures) {
        $failureOutput = @(Invoke-LumenCapture run $engine (Join-Path "examples/ffi" $fixture.File))
        if ($LASTEXITCODE -eq 0) { throw "Negative FFI fixture unexpectedly succeeded for ${engine}: $($fixture.File)" }
        $failureText = $failureOutput -join "`n"
        if ($failureText -notmatch $fixture.Pattern) { throw "Unexpected diagnostic for $($fixture.File) under ${engine}: $failureText" }
        $failureOutput | ForEach-Object { Write-Output $_ }
    }
}
$callbackProgram = Join-Path ([IO.Path]::GetTempPath()) ("lumen-ffi-callbacks-$PID.lm")
$libraryPath = (Resolve-Path examples/ffi/lumen_ffi_fixture.dll).Path.Replace('\', '/')
$pinLibraryPath = (Resolve-Path examples/ffi/lumen_ffi_pin_fixture.dll).Path.Replace('\', '/')
$callbackSource = (Get-Content examples/ffi/callbacks.lm.in -Raw).Replace('@LIBRARY@', $libraryPath).Replace('@PIN_LIBRARY@', $pinLibraryPath)
[IO.File]::WriteAllText($callbackProgram, $callbackSource, [Text.UTF8Encoding]::new($false))
try {
    foreach ($engine in @("--interp", "--vm")) {
        $callbackOutput = @(Invoke-LumenCapture run $engine $callbackProgram)
        if ($LASTEXITCODE -ne 0) { throw "Callback fixture failed for $engine with exit code $LASTEXITCODE" }
        $callbackText = $callbackOutput -join "`n"
        $callbackOutput | ForEach-Object { Write-Output $_ }
        if ($callbackText -notmatch 'callback fixture passed' -or $callbackText -notmatch 'post-engine callback: 0' -or $callbackText -notmatch 'post-engine pin loaded: 0') { throw "Callback fixture output mismatch for $engine" }
        $callbackNegativeFixtures = @(
            @{ File = "windows_callback_float_signature.lm"; Pattern = "floating-point callback signatures are unsupported" },
            @{ File = "windows_callback_arity_mismatch.lm"; Pattern = "signature has 2 arguments but function accepts 1" },
            @{ File = "windows_callback_nine_args.lm"; Pattern = "at most 8 arguments" },
            @{ File = "windows_callback_unsupported_shape.lm"; Pattern = "unsupported signature type 'void'" }
        )
        foreach ($fixture in $callbackNegativeFixtures) {
            $negativeOutput = @(Invoke-LumenCapture run $engine (Join-Path "examples/ffi" $fixture.File))
            if ($LASTEXITCODE -eq 0) { throw "Invalid callback registration unexpectedly succeeded: $($fixture.File) under ${engine}" }
            $negativeText = $negativeOutput -join "`n"
            if ($negativeText -notmatch $fixture.Pattern) { throw "Unexpected callback diagnostic for $($fixture.File) under ${engine}: $negativeText" }
        }
    }
} finally {
    Remove-Item -LiteralPath $callbackProgram -Force -ErrorAction SilentlyContinue
}
# The last fixture fails on purpose, and a caller may look at its exit code.
exit 0
