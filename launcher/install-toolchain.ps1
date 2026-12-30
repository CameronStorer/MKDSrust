param(
    [Parameter(Mandatory=$true)][string]$Destination,
    [Parameter(Mandatory=$true)][string]$Version,
    [Parameter(Mandatory=$true)][string]$LlvmMingw,
    [Parameter(Mandatory=$true)][string]$LlvmMingwSha256
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$target = 'x86_64-pc-windows-gnu'
$downloads = Join-Path $Destination 'downloads'
New-Item -ItemType Directory -Force $downloads | Out-Null
$marker = Join-Path $Destination 'complete'
$rustMarker = Join-Path $Destination 'rust.complete'
# An older install (marker "<Version>" or "<Version> llvm-mingw-<release>") already has this Rust; only llvm-mingw
# is (re)extracted then, from the cached archive when present.
if ((Test-Path -LiteralPath $marker) -and ((Get-Content -LiteralPath $marker -TotalCount 1) -split ' ')[0] -eq $Version) {
    Set-Content -LiteralPath $rustMarker -Value $Version
}
Remove-Item -LiteralPath $marker -ErrorAction SilentlyContinue
$rustReady = (Test-Path -LiteralPath $rustMarker) -and (Get-Content -LiteralPath $rustMarker -TotalCount 1) -eq $Version -and
    (Test-Path -LiteralPath (Join-Path $Destination 'bin/rustc.exe')) -and (Test-Path -LiteralPath (Join-Path $Destination 'bin/cargo.exe'))

# Removes a folder even when paths inside it pass Windows' 260-character limit (Remove-Item fails there):
# robocopy, which handles long paths, empties it first.
function Remove-Tree([string]$dir) {
    if (!(Test-Path -LiteralPath $dir)) { return }
    $empty = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory $empty | Out-Null
    & "$env:SystemRoot\System32\robocopy.exe" $empty $dir /MIR /NFL /NDL /NJH /NJS /NP | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Could not remove $dir" }
    $global:LASTEXITCODE = 0  # robocopy's 1-7 mean success
    Remove-Item -LiteralPath $empty, $dir -Recurse -Force
}

$curl = "$env:SystemRoot\System32\curl.exe"
function Get-Size([string]$file) { if (Test-Path -LiteralPath $file) { (Get-Item -LiteralPath $file).Length } else { 0 } }
# Downloads $url to $file, resuming a partial file. A connection that goes quiet for 30 seconds is dropped and
# resumed: without that limit curl waits for ever (issue #26). Gives up after 4 tries in a row that bring nothing new.
function Get-Resumed([string]$label, [string]$url, [string]$file) {
    $useless = 0
    while ($true) {
        $before = Get-Size $file
        & $curl --fail --location --connect-timeout 30 --speed-limit 1000 --speed-time 30 --continue-at - --output $file $url
        $code = $LASTEXITCODE
        if ($code -eq 0) { return }
        # The server refuses this range (33/36, or the same HTTP error, 22, twice): only a fresh start can help.
        if (@(33, 36) -contains $code -or ($code -eq 22 -and $useless -gt 0)) { Remove-Item -LiteralPath $file -ErrorAction SilentlyContinue }
        if ((Get-Size $file) -gt $before) { $useless = 0 } else { $useless++ }
        if ($useless -ge 4) { throw "Download failed (curl error $code). Check your internet connection and retry to resume $label." }
        Write-Output "The download stopped (curl error $code). Going on from $(Get-Size $file) bytes."
        Start-Sleep -Seconds 3
    }
}

# Downloads $url to $archive (resuming a partial file) unless it already has SHA-256 $expected.
function Get-Verified([string]$label, [string]$url, [string]$archive, [string]$expected) {
    if ($expected -notmatch '^[0-9a-fA-F]{64}$') { throw "Invalid SHA-256 for $label" }
    $valid = (Test-Path -LiteralPath $archive) -and ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -eq $expected)
    if (!$valid) {
        Write-Output "Downloading $label. Progress below: transferred bytes / total bytes. Retry resumes partial files."
        Get-Resumed $label $url $archive
        if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $expected) {
            Remove-Item -LiteralPath $archive
            throw "SHA-256 mismatch for $label. Corrupt archive removed; retry to download again."
        }
    }
    Write-Output "Verified SHA-256: $label ($((Get-Item -LiteralPath $archive).Length) bytes). Extracting..."
}

if ($rustReady) { Write-Output "Rust $Version already installed; updating llvm-mingw only." }
$noXz = $false
foreach ($component in @('rustc','cargo','rust-std','rust-mingw') | Where-Object { !$rustReady }) {
    $name = "$component-$Version-$target"
    # .tar.xz is the smaller download, but the tar.exe of some Windows 10 versions cannot read xz (it looks for an
    # xz program Windows does not have: issue #5). Every part is published as .tar.gz too, which any tar.exe reads,
    # so that one is used where xz fails (for the other parts too, and on a retry that finds it downloaded).
    $exts = if ($noXz -or (Test-Path -LiteralPath (Join-Path $downloads "$name.tar.gz"))) { @('tar.gz') } else { @('tar.xz', 'tar.gz') }
    foreach ($ext in $exts) {
        $archive = Join-Path $downloads "$name.$ext"
        $url = "https://static.rust-lang.org/dist/$name.$ext"
        $checksum = (Invoke-WebRequest -UseBasicParsing -TimeoutSec 60 -Uri "$url.sha256").Content
        if ($checksum -is [byte[]]) { $checksum = [Text.Encoding]::UTF8.GetString($checksum) }
        Get-Verified "$component $Version" $url $archive ($checksum.Trim() -split '\s+')[0]
        # Each part is extracted by tar straight into the toolchain folder. (Copy-Item from an extracted copy failed
        # with "Could not find a part of the path" once the install folder was long: Windows' 260-character limit.)
        & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $downloads "$name/components"
        if ($LASTEXITCODE -eq 0) { break }
        if ($ext -eq 'tar.gz') { throw "Could not extract $name" }
        Write-Output "This Windows tar.exe cannot read .tar.xz; downloading the .tar.gz of $component instead."
        Remove-Item -LiteralPath $archive
        $noXz = $true
        $global:LASTEXITCODE = 0
    }
    $package = Join-Path $downloads $name
    foreach ($part in Get-Content -LiteralPath (Join-Path $package 'components')) {
        & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $Destination --strip-components 2 --include "$name/$part/*" --exclude "$name/$part/manifest.in" --exclude "$name/$part/etc"
        if ($LASTEXITCODE -ne 0) { throw "Could not extract $name ($part)" }
    }
    Remove-Tree $package
}
Set-Content -LiteralPath $rustMarker -Value $Version

# llvm-mingw: its llvm-dlltool makes the import libraries for raw-dylib crates (Rust's own dlltool needs as.exe,
# which isn't shipped), and its clang is the C/C++ compiler for crates with build scripts using cc (see
# Toolchain::portable_gnu). Pinned release, SHA-256 checked against the pinned value. Extracted: the host tools,
# the shared headers, the x86_64 sysroot and clang's own headers/builtins; other architectures, docs, python and
# lldb support are skipped.
$llvmName = "llvm-mingw-$LlvmMingw-ucrt-x86_64"
$llvmArchive = Join-Path $downloads "$llvmName.zip"
Get-Verified "llvm-mingw $LlvmMingw" "https://github.com/mstorsjo/llvm-mingw/releases/download/$LlvmMingw/$llvmName.zip" $llvmArchive $LlvmMingwSha256
$llvmDir = Join-Path $Destination 'llvm-mingw'
Remove-Tree $llvmDir
Remove-Tree (Join-Path $downloads $llvmName)
& "$env:SystemRoot\System32\tar.exe" -xf $llvmArchive -C $downloads "$llvmName/bin" "$llvmName/include" "$llvmName/x86_64-w64-mingw32" "$llvmName/lib/clang/*/include" "$llvmName/lib/clang/*/lib/windows/libclang_rt.builtins-x86_64.a"
if ($LASTEXITCODE -ne 0) { throw "Could not extract $llvmName" }
Move-Item -LiteralPath (Join-Path $downloads $llvmName) -Destination $llvmDir
$dlltool = Join-Path $llvmDir 'bin/x86_64-w64-mingw32-dlltool.exe'

& (Join-Path $Destination 'bin/rustc.exe') --version
if ($LASTEXITCODE -ne 0) { throw 'Portable rustc validation failed' }
& (Join-Path $Destination 'bin/cargo.exe') --version
if ($LASTEXITCODE -ne 0) { throw 'Portable Cargo validation failed' }
$rustlib = Join-Path $Destination "lib/rustlib/$target/bin"
$env:PATH = "$(Join-Path $Destination 'bin');$rustlib;$(Join-Path $rustlib 'self-contained');$(Join-Path $llvmDir 'bin');$env:PATH"
# Probe the exact link setup the builder uses (see Toolchain::portable_gnu): a raw-dylib import made by llvm-dlltool,
# linked by rust-lld, then run. (With GNU ld the full game links its many raw-dylib imports wrongly and crashes
# before main.)
$probe = Join-Path $Destination 'toolchain-check.rs'
$probeExe = Join-Path $Destination 'toolchain-check.exe'
Set-Content -LiteralPath $probe -Encoding ASCII -Value @'
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" { fn GetCurrentThreadId() -> u32; }
fn main() { assert!(unsafe { GetCurrentThreadId() } != 0); }
'@
& (Join-Path $Destination 'bin/rustc.exe') --edition 2024 --crate-name toolchain_check $probe -o $probeExe "-Cdlltool=$dlltool" "-Clinker=$(Join-Path $rustlib 'rust-lld.exe')" '-Clinker-flavor=ld.lld' '-Clink-self-contained=yes'
if ($LASTEXITCODE -ne 0) { throw 'Portable GNU linker validation failed. See the compiler error above; retry installation.' }
& $probeExe
if ($LASTEXITCODE -ne 0) { throw 'Portable GNU toolchain check program failed to run; retry installation.' }
# C probe: a crate whose build script compiles C with the cc crate, using the same compiler settings as the builder
# (CC/CXX/AR from llvm-mingw, see Toolchain::portable_gnu), linked and run. Needs crates.io access like any build.
$clang = Join-Path $llvmDir 'bin/x86_64-w64-mingw32-clang.exe'
foreach ($name in @('CC', 'CC_x86_64_pc_windows_gnu')) { Set-Item "env:$name" $clang }
foreach ($name in @('CXX', 'CXX_x86_64_pc_windows_gnu')) { Set-Item "env:$name" (Join-Path $llvmDir 'bin/x86_64-w64-mingw32-clang++.exe') }
foreach ($name in @('AR', 'AR_x86_64_pc_windows_gnu')) { Set-Item "env:$name" (Join-Path $llvmDir 'bin/llvm-ar.exe') }
Remove-Item env:RUSTFLAGS, env:CFLAGS, env:CXXFLAGS -ErrorAction SilentlyContinue
# Same isolation as the builder (user_build_setting in build.rs): the toolchain's own CARGO_HOME, and none of the
# user's own Rust build settings (an sccache rustc-wrapper in ~/.cargo broke builds: issue #2).
Get-ChildItem env: | Where-Object {
    $_.Name -in @('RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','RUSTDOCFLAGS','CARGO_ENCODED_RUSTDOCFLAGS','CARGO_INCREMENTAL','CARGO_TARGET_DIR','RUSTUP_TOOLCHAIN') -or
    $_.Name -match '^CARGO_(BUILD|TARGET|PROFILE|UNSTABLE)_'
} | ForEach-Object { Remove-Item "env:$($_.Name)" }
$env:CARGO_HOME = Join-Path $Destination 'cargo-home'
$env:RUSTC = Join-Path $Destination 'bin/rustc.exe'
$env:CARGO_ENCODED_RUSTFLAGS = @("-Cdlltool=$dlltool", "-Clinker=$(Join-Path $rustlib 'rust-lld.exe')", '-Clinker-flavor=ld.lld', '-Clink-self-contained=yes') -join [char]0x1f
$cprobe = Join-Path $Destination 'toolchain-check-c'
Remove-Tree $cprobe
New-Item -ItemType Directory -Force (Join-Path $cprobe 'src') | Out-Null
Set-Content -LiteralPath (Join-Path $cprobe 'Cargo.toml') -Encoding ASCII -Value @'
[package]
name = "toolchain_check_c"
version = "0.1.0"
edition = "2024"

[build-dependencies]
cc = "=1.8.0"
'@
Set-Content -LiteralPath (Join-Path $cprobe 'build.rs') -Encoding ASCII -Value 'fn main() { cc::Build::new().file("src/probe.c").compile("probe"); }'
Set-Content -LiteralPath (Join-Path $cprobe 'src/probe.c') -Encoding ASCII -Value @'
#include <assert.h>
#include <stdlib.h>
int probe(int x) { assert(x > 0); return abs(-x) + (int)strtol("1", NULL, 10); }
'@
Set-Content -LiteralPath (Join-Path $cprobe 'src/main.rs') -Encoding ASCII -Value @'
unsafe extern "C" { fn probe(x: i32) -> i32; }
fn main() { assert_eq!(unsafe { probe(41) }, 42); }
'@
& (Join-Path $Destination 'bin/cargo.exe') run --release --quiet --manifest-path (Join-Path $cprobe 'Cargo.toml') --target-dir (Join-Path $cprobe 'target')
if ($LASTEXITCODE -ne 0) { throw 'Portable C compiler validation failed. See the error above; check internet access and retry installation.' }
Remove-Tree $cprobe
Set-Content -LiteralPath (Join-Path $Destination 'complete') -Value "$Version llvm-mingw-$LlvmMingw cc"
Write-Output 'Portable toolchain ready. No system settings were changed.'
