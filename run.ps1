# Direct Cast: builds and runs it, in release unless told otherwise. Linux and macOS: run.sh.
#
#   ./run.ps1                    build, then open it
#   ./run.ps1 -Debug --lang en   the debug build, in English
#   ./run.ps1 -Test -Jobs 1      the tests, one at a time
#
# Options, the same in every Joko Games project:
#   -Release       the release build (the default)
#   -Debug         the debug build: quicker to rebuild, and it keeps its console
#   -Test          run the tests and stop (debug build unless -Release is given); the rest of the
#                  line goes to cargo test: ./run.ps1 -Test some_name
#   -Check         run the checks of the CI, format and clippy, and stop
#   -Build         build and stop
#   -SkipBuild     use what is already built
#   -Jobs N        build and test with N jobs at most, to spare the machine
#   -Help          this text
#
# Anything else goes to the program.

# No param() block on purpose: PowerShell would try to bind options such as `--lang` as its own
# parameters and fail. Everything arrives in $args, and the script's own options are picked out.
$ErrorActionPreference = 'Stop'

$release = $true
$profileGiven = $false
$test = $false
$check = $false
$buildOnly = $false
$skipBuild = $false
$jobs = 0
$rest = @()

function Read-Number($name, $value) {
    if ("$value" -notmatch '^[1-9][0-9]*$') { throw "$name needs a number" }
    return [int]$value
}

for ($i = 0; $i -lt $args.Count; $i++) {
    $arg = $args[$i]
    # -SkipBuild and --skip-build are the same option.
    $name = if ("$arg" -match '^--?([A-Za-z][A-Za-z-]*)$') { $Matches[1].Replace('-', '').ToLower() } else { '' }
    switch -Exact ($name) {
        'release'    { $release = $true; $profileGiven = $true }
        'debug'      { $release = $false; $profileGiven = $true }
        'test'       { $test = $true }
        'check'      { $check = $true }
        'build'      { $buildOnly = $true }
        'skipbuild'  { $skipBuild = $true }
        'jobs'       { $i++; $jobs = Read-Number $arg $args[$i] }
        { $_ -in 'help', 'h' } {
            foreach ($line in Get-Content $PSCommandPath) {
                if ($line -notmatch '^#') { break }
                $line -replace '^# ?', ''
            }
            exit 0
        }
        default {
            # The programs take --options: a lone dash is a mistyped option of this script.
            if ("$arg" -match '^-[A-Za-z]{2}') { throw "unknown option $arg (-Help lists them)" }
            $rest += $arg
        }
    }
}

function Say($text) { Write-Host "==> $text" -ForegroundColor Cyan }

function Invoke-Cargo {
    Say "cargo $args"
    & cargo @args
    if ($LASTEXITCODE -ne 0) { throw "cargo $($args[0]) failed" }
}

$profileDir = if ($release) { 'release' } else { 'debug' }
$releaseArg = @(if ($release) { '--release' })
$exe = "target/$profileDir/direct-cast.exe"

$oldJobs = $env:CARGO_BUILD_JOBS
$oldThreads = $env:RUST_TEST_THREADS
Push-Location $PSScriptRoot
try {
    if ($jobs) {
        $env:CARGO_BUILD_JOBS = $jobs
        $env:RUST_TEST_THREADS = $jobs
    }

    if ($check -or $test) {
        if ($check) {
            Invoke-Cargo fmt --check
            Invoke-Cargo clippy --all-targets '--' -D warnings
        }
        if ($test) {
            $testRelease = @(if ($profileGiven) { $releaseArg })
            Invoke-Cargo test @testRelease @rest
        }
        return
    }

    if (-not $skipBuild) {
        Invoke-Cargo build @releaseArg
    }
    if ($buildOnly) { return }

    if (-not (Test-Path $exe)) { throw "$exe is missing: run without -SkipBuild" }

    Say "running $exe"
    # Piped, so PowerShell waits: a release build can be a Windows program without a console, which
    # `&` alone starts and leaves at once.
    & $exe @rest | Out-Default
    exit $LASTEXITCODE
}
finally {
    $env:CARGO_BUILD_JOBS = $oldJobs
    $env:RUST_TEST_THREADS = $oldThreads
    Pop-Location
}
