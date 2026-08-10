#requires -Version 5.1

[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    throw 'windows-conpty-scenario-harness self-test requires Windows'
}

$scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$buildScript = Join-Path $scriptRoot 'build-windows-conpty-scenario-harness.ps1'
$temporaryRoot = Join-Path ([System.IO.Path]::GetTempPath()) ('colay-conpty-self-test-' + [Guid]::NewGuid().ToString('N'))

function ConvertTo-Base64Utf8 {
    param([Parameter(Mandatory = $true)][AllowEmptyString()][string]$Value)

    return [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Value))
}

function Get-Sha256Hex {
    param([Parameter(Mandatory = $true)][byte[]]$Bytes)

    $sha256 = [Security.Cryptography.SHA256]::Create()
    try {
        return ([BitConverter]::ToString($sha256.ComputeHash($Bytes))).Replace('-', '').ToLowerInvariant()
    }
    finally {
        $sha256.Dispose()
    }
}

function Assert-Equal {
    param(
        [Parameter(Mandatory = $true)]$Actual,
        [Parameter(Mandatory = $true)]$Expected,
        [Parameter(Mandatory = $true)][string]$Label
    )

    if ($Actual -ne $Expected) {
        throw "$Label mismatch: expected '$Expected', got '$Actual'"
    }
}

New-Item -ItemType Directory -Path $temporaryRoot | Out-Null
try {
    $binDirectory = Join-Path $temporaryRoot 'bin with spaces'
    $built = & $buildScript -OutputDirectory $binDirectory -IncludeTestChild
    if ($LASTEXITCODE -ne 0) {
        throw "harness build exited with code $LASTEXITCODE"
    }

    $harness = [System.IO.Path]::GetFullPath([string]($built | Select-Object -Last 1))
    $child = Join-Path $binDirectory 'windows-conpty-scenario-test-child.exe'
    foreach ($required in @($harness, $child)) {
        if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
            throw "build did not produce required executable: $required"
        }
    }

    $workDirectory = Join-Path $temporaryRoot 'work with spaces'
    New-Item -ItemType Directory -Path $workDirectory | Out-Null
    $barrierPath = Join-Path $workDirectory 'child-ready.barrier'
    $releasePath = Join-Path $workDirectory 'release.signal'
    $environmentPath = Join-Path $temporaryRoot 'environment.tsv'
    $scenarioPath = Join-Path $temporaryRoot 'scenario.tsv'
    $capturePath = Join-Path $temporaryRoot 'capture.vt'
    $evidencePath = Join-Path $temporaryRoot 'evidence.json'
    $environmentValue = ([string][char]0xd658) + [char]0xacbd
    $readyToken = 'READY-' + [char]0xd55c + [char]0xae00
    $inputPrefix = ([string][char]0xc785) + [char]0xb825 + ' '
    $inputSuffix = 'base64-ok "quoted" trail\'
    $inputText = $inputPrefix + $inputSuffix
    $releaseBytes = [byte[]](0, 1, 2, 27, 91, 65, 255)
    $releaseBase64 = [Convert]::ToBase64String($releaseBytes)

    $environmentLines = @(
        'COLAY_CONPTY_ENV_V1',
        ('COLAY_CONPTY_SELF_TEST' + "`t" + (ConvertTo-Base64Utf8 $environmentValue))
    )
    [IO.File]::WriteAllLines($environmentPath, $environmentLines, [Text.UTF8Encoding]::new($false))

    $scenarioLines = @(
        'COLAY_CONPTY_SCENARIO_V1',
        ('WAIT_OUTPUT_UTF8' + "`t5000`t" + (ConvertTo-Base64Utf8 $readyToken)),
        ('WAIT_PATH' + "`t5000`t" + (ConvertTo-Base64Utf8 $barrierPath)),
        ('RESIZE' + "`t100`t35"),
        'ASSERT_ALIVE',
        ('WRITE_UTF8' + "`t" + (ConvertTo-Base64Utf8 $inputPrefix)),
        ('WRITE_BASE64' + "`t" + [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($inputSuffix + "`r`n"))),
        ('CREATE_RELEASE_FILE' + "`t" + (ConvertTo-Base64Utf8 $releasePath) + "`t" + $releaseBase64),
        ('WAIT_OUTPUT_UTF8' + "`t5000`t" + (ConvertTo-Base64Utf8 'RELEASE_OK=')),
        ('WAIT_EXIT' + "`t5000`t0")
    )
    [IO.File]::WriteAllLines($scenarioPath, $scenarioLines, [Text.UTF8Encoding]::new($false))

    $childArguments = @($barrierPath, $releasePath, $inputText, $releaseBase64)
    $harnessArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $scenarioPath,
        '--capture', $capturePath,
        '--evidence', $evidencePath,
        '--environment', 'inherit',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--initial-columns', '80',
        '--initial-rows', '24'
    )
    foreach ($argument in $childArguments) {
        $harnessArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }

    & $harness @harnessArguments
    Assert-Equal $LASTEXITCODE 0 'harness exit code'

    foreach ($artifact in @($capturePath, $evidencePath, $barrierPath, $releasePath)) {
        if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) {
            throw "expected artifact is missing: $artifact"
        }
    }

    Assert-Equal ([IO.File]::ReadAllText($barrierPath, [Text.Encoding]::UTF8)) 'barrier-ready' 'barrier content'
    $actualRelease = [IO.File]::ReadAllBytes($releasePath)
    Assert-Equal ([Convert]::ToBase64String($actualRelease)) $releaseBase64 'release bytes'

    $captureBytes = [IO.File]::ReadAllBytes($capturePath)
    $captureText = [Text.Encoding]::UTF8.GetString($captureBytes)
    foreach ($token in @($readyToken, 'INPUT_OK=', 'RELEASE_OK=')) {
        if (-not $captureText.Contains($token)) {
            throw "raw ConPTY capture is missing token: $token"
        }
    }

    $evidence = Get-Content -Raw -LiteralPath $evidencePath | ConvertFrom-Json
    Assert-Equal $evidence.schema_version 1 'evidence schema version'
    Assert-Equal $evidence.status 'success' 'evidence status'
    Assert-Equal $evidence.child_exit_code 0 'child exit code'
    Assert-Equal $evidence.argument_count 4 'argument count'
    Assert-Equal $evidence.capture_sha256 (Get-Sha256Hex $captureBytes) 'capture SHA-256'
    Assert-Equal $evidence.capture_bytes $captureBytes.Length 'capture byte count'
    Assert-Equal $evidence.environment_override_names.Count 1 'environment override count'
    Assert-Equal $evidence.environment_override_names[0] 'COLAY_CONPTY_SELF_TEST' 'environment override name'

    $expectedKinds = @(
        'wait_output_utf8',
        'wait_path',
        'resize',
        'assert_alive',
        'write_utf8',
        'write_base64',
        'create_release_file',
        'wait_output_utf8',
        'wait_exit'
    )
    Assert-Equal $evidence.events.Count $expectedKinds.Count 'event count'
    for ($index = 0; $index -lt $expectedKinds.Count; $index++) {
        Assert-Equal $evidence.events[$index].index $index "event[$index] index"
        Assert-Equal $evidence.events[$index].kind $expectedKinds[$index] "event[$index] kind"
        Assert-Equal $evidence.events[$index].status 'success' "event[$index] status"
        if ([string]::IsNullOrWhiteSpace([string]$evidence.events[$index].started_at_utc) -or
            [string]::IsNullOrWhiteSpace([string]$evidence.events[$index].finished_at_utc)) {
            throw "event[$index] is missing timestamps"
        }
    }

    Assert-Equal $evidence.events[2].columns 100 'resize columns'
    Assert-Equal $evidence.events[2].rows 35 'resize rows'

    $failureWorkDirectory = Join-Path $temporaryRoot 'failure work'
    New-Item -ItemType Directory -Path $failureWorkDirectory | Out-Null
    $failureBarrierPath = Join-Path $failureWorkDirectory 'child-ready.barrier'
    $failureReleasePath = Join-Path $failureWorkDirectory 'release.signal'
    $failureScenarioPath = Join-Path $temporaryRoot 'failure-scenario.tsv'
    $failureCapturePath = Join-Path $temporaryRoot 'failure-capture.vt'
    $failureEvidencePath = Join-Path $temporaryRoot 'failure-evidence.json'
    $failureScenarioLines = @(
        'COLAY_CONPTY_SCENARIO_V1',
        ('WAIT_OUTPUT_UTF8' + "`t250`t" + (ConvertTo-Base64Utf8 'TOKEN-THAT-WILL-NOT-APPEAR')),
        ('WAIT_EXIT' + "`t5000`t0")
    )
    [IO.File]::WriteAllLines($failureScenarioPath, $failureScenarioLines, [Text.UTF8Encoding]::new($false))

    $failureArguments = @(
        '--executable', $child,
        '--working-directory', $failureWorkDirectory,
        '--scenario', $failureScenarioPath,
        '--capture', $failureCapturePath,
        '--evidence', $failureEvidencePath,
        '--environment', 'inherit',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--initial-columns', '80',
        '--initial-rows', '24'
    )
    foreach ($argument in @($failureBarrierPath, $failureReleasePath, $inputText, $releaseBase64)) {
        $failureArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }

    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $failureOutput = & $harness @failureArguments 2>&1
        $failureExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }

    Assert-Equal $failureExitCode 125 'watchdog failure exit code'
    if (($failureOutput -join "`n") -notmatch 'WAIT_OUTPUT_UTF8 watchdog expired') {
        throw 'watchdog failure did not report the bounded wait that expired'
    }
    if (-not (Test-Path -LiteralPath $failureEvidencePath -PathType Leaf) -or
        -not (Test-Path -LiteralPath $failureCapturePath -PathType Leaf)) {
        throw 'watchdog failure did not preserve evidence and raw capture'
    }

    $failureEvidence = Get-Content -Raw -LiteralPath $failureEvidencePath | ConvertFrom-Json
    Assert-Equal $failureEvidence.status 'failed' 'watchdog evidence status'
    Assert-Equal $failureEvidence.events.Count 1 'watchdog event count'
    Assert-Equal $failureEvidence.events[0].kind 'wait_output_utf8' 'watchdog event kind'
    Assert-Equal $failureEvidence.events[0].status 'failed' 'watchdog event status'
    $failureCaptureBytes = [IO.File]::ReadAllBytes($failureCapturePath)
    Assert-Equal $failureEvidence.capture_bytes $failureCaptureBytes.Length 'watchdog capture byte count'
    Assert-Equal $failureEvidence.capture_sha256 (Get-Sha256Hex $failureCaptureBytes) 'watchdog capture SHA-256'
    $leakedChild = Get-Process -Id ([int]$failureEvidence.process_id) -ErrorAction SilentlyContinue
    if ($null -ne $leakedChild) {
        throw "watchdog cleanup left child process $($failureEvidence.process_id) alive"
    }

    Write-Output "windows-conpty-scenario-harness self-test passed: capture_sha256=$($evidence.capture_sha256)"
    $global:LASTEXITCODE = 0
}
finally {
    if ($env:COLAY_KEEP_CONPTY_SELF_TEST -eq '1') {
        Write-Warning "preserving ConPTY self-test artifacts for diagnosis: $temporaryRoot"
    }
    elseif (Test-Path -LiteralPath $temporaryRoot) {
        Remove-Item -LiteralPath $temporaryRoot -Recurse -Force
    }
}
