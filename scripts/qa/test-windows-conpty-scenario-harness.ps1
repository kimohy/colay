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
$forbiddenEnvironmentName = 'COLAY_CONPTY_FORBIDDEN_SENTINEL'
$previousForbiddenEnvironment = [Environment]::GetEnvironmentVariable($forbiddenEnvironmentName)
$forbiddenEnvironmentValue = 'must-not-cross-clear-environment-' + [Guid]::NewGuid().ToString('N')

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

function Invoke-NativeBounded {
    param(
        [Parameter(Mandatory = $true)][string]$Executable,
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [Parameter(Mandatory = $true)][int]$WatchdogMs,
        [Parameter(Mandatory = $true)][string]$CleanupChildExecutable
    )

    $quotedArguments = foreach ($argument in $Arguments) {
        if ($argument.Contains('"')) {
            throw 'bounded native test helper does not accept quote characters in arguments'
        }
        '"' + $argument + '"'
    }
    $start = [Diagnostics.ProcessStartInfo]::new()
    $start.FileName = $Executable
    $start.Arguments = $quotedArguments -join ' '
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $process = [Diagnostics.Process]::new()
    $process.StartInfo = $start
    $watch = [Diagnostics.Stopwatch]::StartNew()
    try {
        if (-not $process.Start()) {
            throw 'failed to start bounded native test process'
        }
        if (-not $process.WaitForExit($WatchdogMs)) {
            try { $process.Kill() } catch {}
            try { $process.WaitForExit(2000) | Out-Null } catch {}
            Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($CleanupChildExecutable)) -ErrorAction SilentlyContinue |
                Where-Object {
                    try { [string]::Equals($_.Path, $CleanupChildExecutable, [StringComparison]::OrdinalIgnoreCase) }
                    catch { $false }
                } |
                Stop-Process -Force -ErrorAction SilentlyContinue
            throw "native process exceeded external self-test watchdog of $WatchdogMs ms"
        }

        return [pscustomobject]@{
            ExitCode = $process.ExitCode
            StandardOutput = $process.StandardOutput.ReadToEnd()
            StandardError = $process.StandardError.ReadToEnd()
            ElapsedMilliseconds = $watch.ElapsedMilliseconds
        }
    }
    finally {
        $watch.Stop()
        $process.Dispose()
    }
}

New-Item -ItemType Directory -Path $temporaryRoot | Out-Null
try {
    [Environment]::SetEnvironmentVariable($forbiddenEnvironmentName, $forbiddenEnvironmentValue)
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

    $harnessSourceText = [IO.File]::ReadAllText(
        (Join-Path $scriptRoot 'windows-conpty-scenario-harness.cs'),
        [Text.Encoding]::UTF8)
    if ($harnessSourceText.Contains('StartfUseStdHandles')) {
        throw 'ConPTY startup must not enable STARTF_USESTDHANDLES with null standard handles'
    }
    foreach ($requiredJobToken in @('CreateJobObject', 'JobObjectLimitKillOnJobClose', 'AssignProcessToJobObject', 'CreateSuspended')) {
        if (-not $harnessSourceText.Contains($requiredJobToken)) {
            throw "ConPTY harness is missing descendant containment token: $requiredJobToken"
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
        ('WAIT_OUTPUT_UTF8' + "`t250`t" + (ConvertTo-Base64Utf8 $readyToken)),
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

    $childArguments = @($barrierPath, $releasePath, $inputText, $releaseBase64, 'normal')
    $harnessArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $scenarioPath,
        '--capture', $capturePath,
        '--evidence', $evidencePath,
        '--environment', 'clear',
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
    foreach ($token in @($readyToken, 'CLEAR_ENV_OK', 'INPUT_OK=', 'RELEASE_OK=')) {
        if (-not $captureText.Contains($token)) {
            throw "raw ConPTY capture is missing token: $token"
        }
    }

    $evidence = Get-Content -Raw -LiteralPath $evidencePath | ConvertFrom-Json
    Assert-Equal $evidence.schema_version 1 'evidence schema version'
    Assert-Equal $evidence.status 'success' 'evidence status'
    Assert-Equal $evidence.child_exit_code 0 'child exit code'
    Assert-Equal $evidence.argument_count 5 'argument count'
    Assert-Equal $evidence.capture_sha256 (Get-Sha256Hex $captureBytes) 'capture SHA-256'
    Assert-Equal $evidence.capture_bytes $captureBytes.Length 'capture byte count'
    Assert-Equal $evidence.environment_override_names.Count 1 'environment override count'
    Assert-Equal $evidence.environment_override_names[0] 'COLAY_CONPTY_SELF_TEST' 'environment override name'
    $evidenceJson = Get-Content -Raw -LiteralPath $evidencePath
    foreach ($secret in @($environmentValue, $forbiddenEnvironmentValue, $inputText, $releaseBase64, $barrierPath, $releasePath)) {
        if ($evidenceJson.Contains($secret)) {
            throw 'evidence leaked an environment value, child argument, or payload'
        }
    }
    if ($null -eq $evidence.events[0].match_start -or $null -eq $evidence.events[0].match_end) {
        throw 'first WAIT_OUTPUT_UTF8 event is missing match offsets'
    }
    if ($evidence.events[1].match_start -lt $evidence.events[0].match_end) {
        throw 'second identical WAIT_OUTPUT_UTF8 reused stale capture bytes'
    }
    Assert-Equal $evidence.events[1].search_start $evidence.events[0].match_end 'monotonic WAIT_OUTPUT_UTF8 cursor'
    foreach ($waitIndex in @(0, 1, 8)) {
        $waitEvent = $evidence.events[$waitIndex]
        if ($null -eq $waitEvent.capture_before -or $null -eq $waitEvent.capture_after -or
            $waitEvent.capture_before -gt $waitEvent.capture_after -or
            $waitEvent.match_start -lt $waitEvent.search_start -or
            $waitEvent.match_end -gt $waitEvent.capture_after) {
            throw "WAIT_OUTPUT_UTF8 event[$waitIndex] has inconsistent capture/match offsets"
        }
    }

    $expectedKinds = @(
        'wait_output_utf8',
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

    Assert-Equal $evidence.events[3].columns 100 'resize columns'
    Assert-Equal $evidence.events[3].rows 35 'resize rows'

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
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--initial-columns', '80',
        '--initial-rows', '24'
    )
    foreach ($argument in @($failureBarrierPath, $failureReleasePath, $inputText, $releaseBase64, 'normal')) {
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

    $eofScenarioPath = Join-Path $temporaryRoot 'eof-scenario.tsv'
    $eofCapturePath = Join-Path $temporaryRoot 'eof-capture.vt'
    $eofEvidencePath = Join-Path $temporaryRoot 'eof-evidence.json'
    [IO.File]::WriteAllLines(
        $eofScenarioPath,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t2000`t" + (ConvertTo-Base64Utf8 'MISSING-AFTER-EOF')),
            ('WAIT_EXIT' + "`t2000`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $eofArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $eofScenarioPath,
        '--capture', $eofCapturePath,
        '--evidence', $eofEvidencePath,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--initial-columns', '80',
        '--initial-rows', '24'
    )
    foreach ($argument in @($barrierPath, $releasePath, $inputText, $releaseBase64, 'eof')) {
        $eofArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $eofOutput = & $harness @eofArguments 2>&1
        $eofExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $eofExitCode 125 'EOF failure exit code'
    if (($eofOutput -join "`n") -notmatch 'WAIT_OUTPUT_UTF8 reached EOF before token') {
        throw 'EOF before a missing output token was misreported as a watchdog timeout'
    }
    $eofEvidence = Get-Content -Raw -LiteralPath $eofEvidencePath | ConvertFrom-Json
    Assert-Equal $eofEvidence.events[0].wait_outcome 'eof' 'EOF wait outcome'
    if ($null -ne (Get-Process -Id ([int]$eofEvidence.process_id) -ErrorAction SilentlyContinue)) {
        throw "EOF cleanup left child process $($eofEvidence.process_id) alive"
    }

    $outsideDirectory = Join-Path $temporaryRoot 'outside-release-root'
    $junctionPath = Join-Path $workDirectory 'junction-out'
    New-Item -ItemType Directory -Path $outsideDirectory | Out-Null
    New-Item -ItemType Junction -Path $junctionPath -Target $outsideDirectory | Out-Null
    $escapedReleasePath = Join-Path $junctionPath 'must-not-be-created.signal'
    $junctionScenarioPath = Join-Path $temporaryRoot 'junction-release-scenario.tsv'
    [IO.File]::WriteAllLines(
        $junctionScenarioPath,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('CREATE_RELEASE_FILE' + "`t" + (ConvertTo-Base64Utf8 $escapedReleasePath) + "`t" + (ConvertTo-Base64Utf8 'blocked')),
            ('WAIT_EXIT' + "`t250`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $junctionArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $junctionScenarioPath,
        '--capture', (Join-Path $temporaryRoot 'junction-release-capture.vt'),
        '--evidence', (Join-Path $temporaryRoot 'junction-release-evidence.json'),
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST'
    )
    foreach ($argument in @($barrierPath, $releasePath, $inputText, $releaseBase64, 'normal')) {
        $junctionArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $junctionOutput = & $harness @junctionArguments 2>&1
        $junctionExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $junctionExitCode 125 'junction release rejection exit code'
    if (($junctionOutput -join "`n") -notmatch 'reparse') {
        throw 'release path through a junction was not rejected as a reparse-point escape'
    }
    if (Test-Path -LiteralPath (Join-Path $outsideDirectory 'must-not-be-created.signal')) {
        throw 'release path through a junction created a file outside the working directory'
    }

    $escapedWaitPath = Join-Path $junctionPath 'outside-ready.marker'
    [IO.File]::WriteAllText((Join-Path $outsideDirectory 'outside-ready.marker'), 'outside', [Text.UTF8Encoding]::new($false))
    $junctionWaitScenario = Join-Path $temporaryRoot 'junction-wait-scenario.tsv'
    [IO.File]::WriteAllLines(
        $junctionWaitScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_PATH' + "`t250`t" + (ConvertTo-Base64Utf8 $escapedWaitPath)),
            ('WAIT_EXIT' + "`t250`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $junctionWaitArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $junctionWaitScenario,
        '--capture', (Join-Path $temporaryRoot 'junction-wait-capture.vt'),
        '--evidence', (Join-Path $temporaryRoot 'junction-wait-evidence.json'),
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST'
    )
    foreach ($argument in @($barrierPath, $releasePath, $inputText, $releaseBase64, 'normal')) {
        $junctionWaitArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $junctionWaitOutput = & $harness @junctionWaitArguments 2>&1
        $junctionWaitExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $junctionWaitExitCode 125 'junction WAIT_PATH rejection exit code'
    if (($junctionWaitOutput -join "`n") -notmatch 'reparse') {
        throw 'WAIT_PATH through a junction was not rejected as a reparse-point escape'
    }

    $existingReleasePath = Join-Path $workDirectory 'existing-release.signal'
    [IO.File]::WriteAllText($existingReleasePath, 'original', [Text.UTF8Encoding]::new($false))
    $existingReleaseScenario = Join-Path $temporaryRoot 'existing-release-scenario.tsv'
    [IO.File]::WriteAllLines(
        $existingReleaseScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('CREATE_RELEASE_FILE' + "`t" + (ConvertTo-Base64Utf8 $existingReleasePath) + "`t" + (ConvertTo-Base64Utf8 'replacement')),
            ('WAIT_EXIT' + "`t250`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $existingReleaseArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $existingReleaseScenario,
        '--capture', (Join-Path $temporaryRoot 'existing-release-capture.vt'),
        '--evidence', (Join-Path $temporaryRoot 'existing-release-evidence.json'),
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST'
    )
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $existingReleaseOutput = & $harness @existingReleaseArguments 2>&1
        $existingReleaseExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $existingReleaseExitCode 125 'existing release rejection exit code'
    if (($existingReleaseOutput -join "`n") -notmatch 'refusing to overwrite') {
        throw 'existing release target was not rejected before child launch'
    }
    Assert-Equal ([IO.File]::ReadAllText($existingReleasePath, [Text.Encoding]::UTF8)) 'original' 'existing release target content'

    $descendantWork = Join-Path $temporaryRoot 'descendant work'
    New-Item -ItemType Directory -Path $descendantWork | Out-Null
    $descendantPidPath = Join-Path $descendantWork 'grandchild.pid'
    $descendantScenario = Join-Path $temporaryRoot 'descendant-scenario.tsv'
    $descendantCapture = Join-Path $temporaryRoot 'descendant-capture.vt'
    $descendantEvidence = Join-Path $temporaryRoot 'descendant-evidence.json'
    [IO.File]::WriteAllLines(
        $descendantScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t2000`t" + (ConvertTo-Base64Utf8 'DESCENDANT_READY=')),
            ('WAIT_PATH' + "`t2000`t" + (ConvertTo-Base64Utf8 $descendantPidPath)),
            ('WAIT_OUTPUT_UTF8' + "`t250`t" + (ConvertTo-Base64Utf8 'INTENTIONAL-MISSING-TOKEN')),
            ('WAIT_EXIT' + "`t2000`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $descendantArguments = @(
        '--executable', $child,
        '--working-directory', $descendantWork,
        '--scenario', $descendantScenario,
        '--capture', $descendantCapture,
        '--evidence', $descendantEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST'
    )
    foreach ($argument in @((Join-Path $descendantWork 'unused.barrier'), $descendantPidPath, 'unused', $releaseBase64, 'spawn-descendant')) {
        $descendantArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $descendantOutput = & $harness @descendantArguments 2>&1
        $descendantExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $descendantExitCode 125 'descendant cleanup scenario exit code'
    if (($descendantOutput -join "`n") -notmatch 'WAIT_OUTPUT_UTF8 watchdog expired') {
        throw 'descendant cleanup scenario failed for an unexpected reason'
    }
    if (-not (Test-Path -LiteralPath $descendantPidPath -PathType Leaf)) {
        throw 'descendant child did not publish its PID marker'
    }
    $descendantPid = [int]([IO.File]::ReadAllText($descendantPidPath, [Text.Encoding]::UTF8))
    if ($null -ne (Get-Process -Id $descendantPid -ErrorAction SilentlyContinue)) {
        throw "KILL_ON_JOB_CLOSE cleanup left descendant process $descendantPid alive"
    }

    $captureFailureWork = Join-Path $temporaryRoot 'capture failure work'
    New-Item -ItemType Directory -Path $captureFailureWork | Out-Null
    $captureFailureScenario = Join-Path $temporaryRoot 'capture-failure-scenario.tsv'
    $captureFailureCapture = Join-Path $temporaryRoot 'capture-failure.vt'
    $captureFailureEvidence = Join-Path $temporaryRoot 'capture-failure-evidence.json'
    [IO.File]::WriteAllLines(
        $captureFailureScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t1500`t" + (ConvertTo-Base64Utf8 'TOKEN-AFTER-DISK-FAILURE')),
            ('WAIT_EXIT' + "`t1500`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $captureFailureArguments = @(
        '--executable', $child,
        '--working-directory', $captureFailureWork,
        '--scenario', $captureFailureScenario,
        '--capture', $captureFailureCapture,
        '--evidence', $captureFailureEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--test-capture-fail-after-bytes', '64'
    )
    foreach ($argument in @((Join-Path $captureFailureWork 'unused.barrier'), (Join-Path $captureFailureWork 'unused.signal'), 'unused', $releaseBase64, 'spam')) {
        $captureFailureArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $captureFailureOutput = & $harness @captureFailureArguments 2>&1
        $captureFailureExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $captureFailureExitCode 125 'capture failure exit code'
    if (($captureFailureOutput -join "`n") -notmatch 'injected capture failure after 64 bytes') {
        throw 'capture disk failure was not surfaced deterministically'
    }
    $captureFailureEvidenceObject = Get-Content -Raw -LiteralPath $captureFailureEvidence | ConvertFrom-Json
    Assert-Equal $captureFailureEvidenceObject.status 'failed' 'capture failure evidence status'
    $captureFailureBytes = [IO.File]::ReadAllBytes($captureFailureCapture)
    Assert-Equal $captureFailureEvidenceObject.capture_bytes $captureFailureBytes.Length 'capture failure byte count'
    Assert-Equal $captureFailureEvidenceObject.capture_sha256 (Get-Sha256Hex $captureFailureBytes) 'capture failure SHA-256'
    if ($null -ne (Get-Process -Id ([int]$captureFailureEvidenceObject.process_id) -ErrorAction SilentlyContinue)) {
        throw "capture failure cleanup left child process $($captureFailureEvidenceObject.process_id) alive"
    }

    $closeDelayWork = Join-Path $temporaryRoot 'close delay work'
    New-Item -ItemType Directory -Path $closeDelayWork | Out-Null
    $closeDelayScenario = Join-Path $temporaryRoot 'close-delay-scenario.tsv'
    $closeDelayCapture = Join-Path $temporaryRoot 'close-delay-capture.vt'
    $closeDelayEvidence = Join-Path $temporaryRoot 'close-delay-evidence.json'
    [IO.File]::WriteAllLines(
        $closeDelayScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t1500`t" + (ConvertTo-Base64Utf8 'EOF_READY')),
            ('WAIT_EXIT' + "`t1500`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $closeDelayArguments = @(
        '--executable', $child,
        '--working-directory', $closeDelayWork,
        '--scenario', $closeDelayScenario,
        '--capture', $closeDelayCapture,
        '--evidence', $closeDelayEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--maximum-watchdog-ms', '1500',
        '--test-close-delay-ms', '5000'
    )
    foreach ($argument in @((Join-Path $closeDelayWork 'unused.barrier'), (Join-Path $closeDelayWork 'unused.signal'), 'unused', $releaseBase64, 'eof')) {
        $closeDelayArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $closeDelayResult = Invoke-NativeBounded `
        -Executable $harness `
        -Arguments $closeDelayArguments `
        -WatchdogMs 6000 `
        -CleanupChildExecutable $child
    Assert-Equal $closeDelayResult.ExitCode 125 'bounded ClosePseudoConsole failure exit code'
    if (($closeDelayResult.StandardError + $closeDelayResult.StandardOutput) -notmatch 'ClosePseudoConsole watchdog expired') {
        throw 'delayed ClosePseudoConsole did not fail through the bounded teardown wrapper'
    }
    if ($closeDelayResult.ElapsedMilliseconds -ge 6000) {
        throw 'delayed ClosePseudoConsole exceeded the external watchdog'
    }
    $closeDelayEvidenceObject = Get-Content -Raw -LiteralPath $closeDelayEvidence | ConvertFrom-Json
    Assert-Equal $closeDelayEvidenceObject.status 'failed' 'ClosePseudoConsole delay evidence status'
    if ($null -ne (Get-Process -Id ([int]$closeDelayEvidenceObject.process_id) -ErrorAction SilentlyContinue)) {
        throw "ClosePseudoConsole delay cleanup left child process $($closeDelayEvidenceObject.process_id) alive"
    }

    $nonReaderWork = Join-Path $temporaryRoot 'nonreader work'
    New-Item -ItemType Directory -Path $nonReaderWork | Out-Null
    $nonReaderBarrier = Join-Path $nonReaderWork 'ready.barrier'
    $nonReaderRelease = Join-Path $nonReaderWork 'unused.signal'
    $nonReaderScenario = Join-Path $temporaryRoot 'nonreader-scenario.tsv'
    $nonReaderCapture = Join-Path $temporaryRoot 'nonreader-capture.vt'
    $nonReaderEvidence = Join-Path $temporaryRoot 'nonreader-evidence.json'
    $largeInput = [Text.Encoding]::ASCII.GetBytes(('A' * (1024 * 1024)))
    [IO.File]::WriteAllLines(
        $nonReaderScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t1500`t" + (ConvertTo-Base64Utf8 'NONREADER_READY')),
            ('WRITE_BASE64' + "`t" + [Convert]::ToBase64String($largeInput)),
            ('WAIT_EXIT' + "`t1500`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $nonReaderArguments = @(
        '--executable', $child,
        '--working-directory', $nonReaderWork,
        '--scenario', $nonReaderScenario,
        '--capture', $nonReaderCapture,
        '--evidence', $nonReaderEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--maximum-watchdog-ms', '1500',
        '--test-input-write-delay-ms', '5000'
    )
    foreach ($argument in @($nonReaderBarrier, $nonReaderRelease, 'unused-input', $releaseBase64, 'nonreader')) {
        $nonReaderArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $nonReaderResult = Invoke-NativeBounded `
        -Executable $harness `
        -Arguments $nonReaderArguments `
        -WatchdogMs 6000 `
        -CleanupChildExecutable $child
    Assert-Equal $nonReaderResult.ExitCode 125 'non-reading child exit code'
    if (($nonReaderResult.StandardError + $nonReaderResult.StandardOutput) -notmatch 'ConPTY input write watchdog expired') {
        throw 'non-reading child did not produce a bounded input-write watchdog failure'
    }
    if ($nonReaderResult.ElapsedMilliseconds -ge 6000) {
        throw 'non-reading child exceeded the external watchdog'
    }
    $nonReaderEvidenceObject = Get-Content -Raw -LiteralPath $nonReaderEvidence | ConvertFrom-Json
    Assert-Equal $nonReaderEvidenceObject.events[1].kind 'write_base64' 'nonreader failed event kind'
    Assert-Equal $nonReaderEvidenceObject.events[1].status 'failed' 'nonreader failed event status'
    if ($null -ne (Get-Process -Id ([int]$nonReaderEvidenceObject.process_id) -ErrorAction SilentlyContinue)) {
        throw "nonreader cleanup left child process $($nonReaderEvidenceObject.process_id) alive"
    }

    $invalidScenario = Join-Path $temporaryRoot 'invalid-base64-scenario.tsv'
    [IO.File]::WriteAllLines(
        $invalidScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WRITE_BASE64' + "`t%%%"),
            ('WAIT_EXIT' + "`t250`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $parserCases = @(
        [pscustomobject]@{
            Label = 'invalid scenario base64'
            Scenario = $invalidScenario
            Capture = (Join-Path $temporaryRoot 'invalid-base64-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'invalid-base64-evidence.json')
            Extra = @()
            Pattern = 'not valid base64'
        },
        [pscustomobject]@{
            Label = 'duplicate environment allowlist'
            Scenario = $eofScenarioPath
            Capture = (Join-Path $temporaryRoot 'duplicate-env-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'duplicate-env-evidence.json')
            Extra = @('--allow-environment', 'COLAY_CONPTY_SELF_TEST')
            Pattern = 'duplicate --allow-environment'
        }
    )
    foreach ($parserCase in $parserCases) {
        $parserArguments = @(
            '--executable', $child,
            '--working-directory', $workDirectory,
            '--scenario', $parserCase.Scenario,
            '--capture', $parserCase.Capture,
            '--evidence', $parserCase.Evidence,
            '--environment', 'clear',
            '--environment-file', $environmentPath,
            '--allow-environment', 'COLAY_CONPTY_SELF_TEST'
        ) + $parserCase.Extra
        $previousErrorActionPreference = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $parserOutput = & $harness @parserArguments 2>&1
            $parserExitCode = $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $previousErrorActionPreference
        }
        Assert-Equal $parserExitCode 125 "$($parserCase.Label) exit code"
        if (($parserOutput -join "`n") -notmatch $parserCase.Pattern) {
            throw "$($parserCase.Label) did not report its parser rejection"
        }
        if ((Test-Path -LiteralPath $parserCase.Capture) -or (Test-Path -LiteralPath $parserCase.Evidence)) {
            throw "$($parserCase.Label) created output artifacts before parsing completed"
        }
    }

    $newChildProcesses = @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($child)) -ErrorAction SilentlyContinue |
        Where-Object {
            try { [string]::Equals($_.Path, $child, [StringComparison]::OrdinalIgnoreCase) }
            catch { $false }
        })
    if ($newChildProcesses.Count -ne 0) {
        throw "self-test left $($newChildProcesses.Count) process(es) from its unique test-child executable alive"
    }

    Write-Output "windows-conpty-scenario-harness self-test passed: capture_sha256=$($evidence.capture_sha256)"
    $global:LASTEXITCODE = 0
}
finally {
    [Environment]::SetEnvironmentVariable($forbiddenEnvironmentName, $previousForbiddenEnvironment)
    if ($env:COLAY_KEEP_CONPTY_SELF_TEST -eq '1') {
        Write-Warning "preserving ConPTY self-test artifacts for diagnosis: $temporaryRoot"
    }
    elseif (Test-Path -LiteralPath $temporaryRoot) {
        Remove-Item -LiteralPath $temporaryRoot -Recurse -Force
    }
}
