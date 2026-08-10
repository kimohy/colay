#requires -Version 5.1

[CmdletBinding()]
param(
    [Parameter()]
    [ValidateScript({
        $candidate = [string]$_
        $root = [IO.Path]::GetPathRoot($candidate)
        if (-not [IO.Path]::IsPathRooted($candidate) -or
            [string]::IsNullOrEmpty($root) -or
            $root -eq [IO.Path]::DirectorySeparatorChar.ToString() -or
            $root -eq [IO.Path]::AltDirectorySeparatorChar.ToString() -or
            $root.EndsWith(':')) {
            throw 'ProductBinary must be an absolute path'
        }
        if (-not (Test-Path -LiteralPath $candidate -PathType Leaf)) {
            throw 'ProductBinary must name an existing file'
        }
        return $true
    })]
    [string]$ProductBinary
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    throw 'windows-conpty-scenario-harness self-test requires Windows'
}

if (-not [string]::IsNullOrEmpty($ProductBinary)) {
    $ProductBinary = [IO.Path]::GetFullPath((Get-Item -LiteralPath $ProductBinary).FullName)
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

function Get-ExactExecutableProcesses {
    param([Parameter(Mandatory = $true)][string]$Executable)

    return @(Get-Process -Name ([IO.Path]::GetFileNameWithoutExtension($Executable)) -ErrorAction SilentlyContinue |
        Where-Object {
            try { [string]::Equals($_.Path, $Executable, [StringComparison]::OrdinalIgnoreCase) }
            catch { $false }
        })
}

function Assert-TestFixtureProductBinary {
    param([Parameter(Mandatory = $true)][string]$Executable)

    $bytes = [IO.File]::ReadAllBytes($Executable)
    $ascii = [Text.Encoding]::ASCII.GetString($bytes)
    foreach ($token in @(
        'COLAY_TEST_FAKE_PROVIDERS_ONLY',
        'COLAY_TEST_TUI_TRANSPORT_CONTROL_DIR',
        'COLAY_TEST_TUI_TRANSPORT_SCENARIO'
    )) {
        if (-not $ascii.Contains($token)) {
            throw "ProductBinary is not the test-fixtures colay binary; missing sentinel: $token"
        }
    }

    return (Get-Sha256Hex $bytes)
}

function Assert-TerminalCleanupState {
    param([Parameter(Mandatory = $true)][byte[]]$CaptureBytes)

    $escape = [string][char]27
    $enterAlternateScreen = $escape + '[?1049h'
    $leaveAlternateScreen = $escape + '[?1049l'
    $enableBracketedPaste = $escape + '[?2004h'
    $disableBracketedPaste = $escape + '[?2004l'
    $hideCursor = $escape + '[?25l'
    $showCursor = $escape + '[?25h'
    $pattern = [regex]::Escape($escape) + '\[\?(?:1049|2004|25)[hl]'
    $captureText = [Text.Encoding]::UTF8.GetString($CaptureBytes)
    $matches = [regex]::Matches($captureText, $pattern)

    $alternateScreen = $false
    $bracketedPaste = $false
    $cursorVisible = $true
    $enterCount = 0
    $enableCount = 0
    $disableCount = 0
    $leaveCount = 0
    $showAfterLeaveCount = 0
    $leaveOffset = -1
    $lastCursorCommand = $null
    $lastCursorOffset = -1

    foreach ($match in $matches) {
        $sequence = $match.Value
        if ($sequence -eq $enterAlternateScreen) {
            $alternateScreen = $true
            $enterCount++
        }
        elseif ($sequence -eq $enableBracketedPaste) {
            $bracketedPaste = $true
            $enableCount++
        }
        elseif ($sequence -eq $hideCursor) {
            $cursorVisible = $false
            $lastCursorCommand = $hideCursor
            $lastCursorOffset = $match.Index
        }
        elseif ($sequence -eq $showCursor) {
            $cursorVisible = $true
            $lastCursorCommand = $showCursor
            $lastCursorOffset = $match.Index
            if ($leaveCount -gt 0) {
                $showAfterLeaveCount++
            }
        }
        elseif ($sequence -eq $disableBracketedPaste) {
            $bracketedPaste = $false
            $disableCount++
        }
        elseif ($sequence -eq $leaveAlternateScreen) {
            if (-not $alternateScreen) {
                throw 'terminal cleanup left alternate screen without entering it'
            }
            if ($bracketedPaste) {
                throw 'terminal cleanup left alternate screen while bracketed paste was enabled'
            }
            if ($cursorVisible -or $lastCursorCommand -ne $hideCursor) {
                throw 'terminal cleanup did not keep the cursor hidden through alternate-screen leave'
            }
            $alternateScreen = $false
            $leaveCount++
            $leaveOffset = $match.Index
        }
    }

    Assert-Equal $enterCount 1 'product terminal enter count'
    Assert-Equal $enableCount 1 'product bracketed-paste enable count'
    Assert-Equal $disableCount 1 'product bracketed-paste disable count'
    Assert-Equal $leaveCount 1 'product terminal leave count'
    Assert-Equal $showAfterLeaveCount 1 'product terminal final-show count'
    if ($alternateScreen -or $bracketedPaste -or -not $cursorVisible) {
        throw 'product terminal modes were not fully restored'
    }
    if ($lastCursorCommand -ne $showCursor -or $lastCursorOffset -le $leaveOffset) {
        throw 'product terminal did not emit its final cursor show after leaving alternate screen'
    }

    return [pscustomobject]@{
        EnterCount = $enterCount
        DisableCount = $disableCount
        LeaveCount = $leaveCount
        FinalShowCount = $showAfterLeaveCount
    }
}

function Assert-NoSecretValue {
    param(
        [AllowNull()]$Value,
        [Parameter(Mandatory = $true)][string[]]$Secrets,
        [Parameter(Mandatory = $true)][string]$JsonPath
    )

    if ($null -eq $Value) {
        return
    }
    if ($Value -is [string]) {
        foreach ($secret in $Secrets) {
            if (-not [string]::IsNullOrEmpty($secret) -and $Value.Contains($secret)) {
                throw "evidence leaked a secret value at $JsonPath"
            }
        }
        return
    }
    if ($Value -is [Collections.IDictionary]) {
        foreach ($key in $Value.Keys) {
            Assert-NoSecretValue -Value $Value[$key] -Secrets $Secrets -JsonPath ($JsonPath + '.' + [string]$key)
        }
        return
    }
    if ($Value -is [Collections.IEnumerable]) {
        $itemIndex = 0
        foreach ($item in $Value) {
            Assert-NoSecretValue -Value $item -Secrets $Secrets -JsonPath ($JsonPath + '[' + $itemIndex + ']')
            $itemIndex++
        }
        return
    }
    if ($Value -is [pscustomobject]) {
        foreach ($property in $Value.PSObject.Properties) {
            Assert-NoSecretValue `
                -Value $property.Value `
                -Secrets $Secrets `
                -JsonPath ($JsonPath + '.' + $property.Name)
        }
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
    $systemRootValue = [Environment]::GetEnvironmentVariable('SystemRoot', [EnvironmentVariableTarget]::Process)
    if ([string]::IsNullOrWhiteSpace($systemRootValue) -or
        -not [IO.Path]::IsPathRooted($systemRootValue) -or
        -not (Test-Path -LiteralPath $systemRootValue -PathType Container)) {
        throw 'Windows bootstrap environment is missing a valid SystemRoot directory'
    }
    $readyToken = 'READY-' + [char]0xd55c + [char]0xae00
    $inputPrefix = ([string][char]0xc785) + [char]0xb825 + ' '
    $inputSuffix = 'base64-ok "quoted" trail\'
    $inputText = $inputPrefix + $inputSuffix
    $inputOkToken = 'INPUT_OK=' + (Get-Sha256Hex ([Text.Encoding]::UTF8.GetBytes($inputText)))
    $releaseBytes = [byte[]](0, 1, 2, 27, 91, 65, 255)
    $releaseBase64 = [Convert]::ToBase64String($releaseBytes)

    $environmentLines = @(
        'COLAY_CONPTY_ENV_V1',
        ('COLAY_CONPTY_SELF_TEST' + "`t" + (ConvertTo-Base64Utf8 $environmentValue)),
        ('SystemRoot' + "`t" + (ConvertTo-Base64Utf8 $systemRootValue))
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
        '--allow-environment', 'SystemRoot',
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
    foreach ($token in @($readyToken, 'CLEAR_ENV_OK', $inputOkToken, 'RELEASE_OK=')) {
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
    $expectedEnvironmentNames = @('COLAY_CONPTY_SELF_TEST', 'SystemRoot')
    Assert-Equal $evidence.environment_override_names.Count $expectedEnvironmentNames.Count 'environment override count'
    for ($index = 0; $index -lt $expectedEnvironmentNames.Count; $index++) {
        Assert-Equal `
            $evidence.environment_override_names[$index] `
            $expectedEnvironmentNames[$index] `
            "environment override[$index]"
    }
    Assert-NoSecretValue `
        -Value $evidence `
        -Secrets @($environmentValue, $forbiddenEnvironmentValue, $inputText, $releaseBase64, $barrierPath, $releasePath) `
        -JsonPath '$'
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
    $previousCaptureExit = 0
    for ($index = 0; $index -lt $expectedKinds.Count; $index++) {
        Assert-Equal $evidence.events[$index].index $index "event[$index] index"
        Assert-Equal $evidence.events[$index].kind $expectedKinds[$index] "event[$index] kind"
        Assert-Equal $evidence.events[$index].status 'success' "event[$index] status"
        if ([string]::IsNullOrWhiteSpace([string]$evidence.events[$index].started_at_utc) -or
            [string]::IsNullOrWhiteSpace([string]$evidence.events[$index].finished_at_utc)) {
            throw "event[$index] is missing timestamps"
        }
        if ($null -eq $evidence.events[$index].capture_entry -or
            $null -eq $evidence.events[$index].capture_exit -or
            $evidence.events[$index].capture_entry -lt $previousCaptureExit -or
            $evidence.events[$index].capture_exit -lt $evidence.events[$index].capture_entry) {
            throw "event[$index] has missing or non-monotonic capture entry/exit offsets"
        }
        $previousCaptureExit = $evidence.events[$index].capture_exit
    }

    Assert-Equal $evidence.events[3].columns 100 'resize columns'
    Assert-Equal $evidence.events[3].rows 35 'resize rows'

    $staleReleaseWork = Join-Path $temporaryRoot 'stale release work'
    New-Item -ItemType Directory -Path $staleReleaseWork | Out-Null
    $staleReleaseBarrier = Join-Path $staleReleaseWork 'stale-written.barrier'
    $staleReleaseSignal = Join-Path $staleReleaseWork 'release.signal'
    $staleReleaseScenario = Join-Path $temporaryRoot 'stale-release-scenario.tsv'
    $staleReleaseCapture = Join-Path $temporaryRoot 'stale-release-capture.vt'
    $staleReleaseEvidence = Join-Path $temporaryRoot 'stale-release-evidence.json'
    $staleReleaseToken = 'STALE_RELEASE_TOKEN'
    [IO.File]::WriteAllLines(
        $staleReleaseScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_PATH' + "`t2000`t" + (ConvertTo-Base64Utf8 $staleReleaseBarrier)),
            ('CREATE_RELEASE_FILE' + "`t" + (ConvertTo-Base64Utf8 $staleReleaseSignal) + "`t" + (ConvertTo-Base64Utf8 'release')),
            ('WAIT_OUTPUT_UTF8' + "`t2000`t" + (ConvertTo-Base64Utf8 $staleReleaseToken)),
            ('WAIT_EXIT' + "`t2000`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $staleReleaseArguments = @(
        '--executable', $child,
        '--working-directory', $staleReleaseWork,
        '--scenario', $staleReleaseScenario,
        '--capture', $staleReleaseCapture,
        '--evidence', $staleReleaseEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
    )
    foreach ($argument in @($staleReleaseBarrier, $staleReleaseSignal, 'unused', (ConvertTo-Base64Utf8 'release'), 'stale-release')) {
        $staleReleaseArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    & $harness @staleReleaseArguments
    Assert-Equal $LASTEXITCODE 0 'stale-before-release scenario exit code'
    $staleReleaseEvidenceObject = Get-Content -Raw -LiteralPath $staleReleaseEvidence | ConvertFrom-Json
    $previousCaptureExit = 0
    foreach ($actionEvent in $staleReleaseEvidenceObject.events) {
        if ($null -eq $actionEvent.capture_entry -or $null -eq $actionEvent.capture_exit) {
            throw "action $($actionEvent.index) is missing capture entry/exit offsets"
        }
        if ($actionEvent.capture_entry -lt $previousCaptureExit -or $actionEvent.capture_exit -lt $actionEvent.capture_entry) {
            throw "action $($actionEvent.index) violates monotonic capture ordering"
        }
        $previousCaptureExit = $actionEvent.capture_exit
    }
    $releaseEvent = $staleReleaseEvidenceObject.events[1]
    $freshWaitEvent = $staleReleaseEvidenceObject.events[2]
    if ($null -eq $releaseEvent.trigger_capture_offset -or
        $freshWaitEvent.search_start -lt $releaseEvent.trigger_capture_offset -or
        $freshWaitEvent.match_start -lt $releaseEvent.trigger_capture_offset) {
        throw 'WAIT_OUTPUT_UTF8 consumed output captured before CREATE_RELEASE_FILE'
    }
    $staleReleaseText = [Text.Encoding]::UTF8.GetString([IO.File]::ReadAllBytes($staleReleaseCapture))
    Assert-Equal ([regex]::Matches($staleReleaseText, [regex]::Escape($staleReleaseToken)).Count) 2 'stale/fresh release token count'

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
        '--allow-environment', 'SystemRoot',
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
        '--allow-environment', 'SystemRoot',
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
    if (($eofOutput -join "`n") -notmatch 'child exited before token while the output pipe remained open') {
        throw 'root exit with an open output pipe was misreported as EOF or a generic timeout'
    }
    $eofEvidence = Get-Content -Raw -LiteralPath $eofEvidencePath | ConvertFrom-Json
    Assert-Equal $eofEvidence.events[0].wait_outcome 'child_exit' 'root-exit wait outcome'
    Assert-Equal $eofEvidence.child_exit_code 0 'root-exit observed child exit code'
    if (($eofOutput -join "`n") -notmatch 'exit code 0') {
        throw 'root-exit diagnostic omitted the observed child exit code'
    }
    if ($null -ne (Get-Process -Id ([int]$eofEvidence.process_id) -ErrorAction SilentlyContinue)) {
        throw "EOF cleanup left child process $($eofEvidence.process_id) alive"
    }

    $nonzeroExitCapturePath = Join-Path $temporaryRoot 'nonzero-exit-capture.vt'
    $nonzeroExitEvidencePath = Join-Path $temporaryRoot 'nonzero-exit-evidence.json'
    $nonzeroExitArguments = @(
        '--executable', $child,
        '--working-directory', $workDirectory,
        '--scenario', $eofScenarioPath,
        '--capture', $nonzeroExitCapturePath,
        '--evidence', $nonzeroExitEvidencePath,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot',
        '--initial-columns', '80',
        '--initial-rows', '24'
    )
    foreach ($argument in @($barrierPath, $releasePath, $inputText, $releaseBase64, 'intentional-nonzero-exit')) {
        $nonzeroExitArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    $previousErrorActionPreference = $ErrorActionPreference
    try {
        $ErrorActionPreference = 'Continue'
        $nonzeroExitOutput = & $harness @nonzeroExitArguments 2>&1
        $nonzeroExitCode = $LASTEXITCODE
    }
    finally {
        $ErrorActionPreference = $previousErrorActionPreference
    }
    Assert-Equal $nonzeroExitCode 125 'nonzero child observer exit code'
    if (($nonzeroExitOutput -join "`n") -notmatch 'exit code 64') {
        throw 'nonzero child diagnostic omitted the observed exit code'
    }
    $nonzeroExitEvidence = Get-Content -Raw -LiteralPath $nonzeroExitEvidencePath | ConvertFrom-Json
    Assert-Equal $nonzeroExitEvidence.status 'failed' 'nonzero child evidence status'
    Assert-Equal $nonzeroExitEvidence.events[0].wait_outcome 'child_exit' 'nonzero child wait outcome'
    Assert-Equal $nonzeroExitEvidence.child_exit_code 64 'nonzero observed child exit code'
    if ($null -ne (Get-Process -Id ([int]$nonzeroExitEvidence.process_id) -ErrorAction SilentlyContinue)) {
        throw "nonzero observer cleanup left child process $($nonzeroExitEvidence.process_id) alive"
    }

    $delayedOutputWork = Join-Path $temporaryRoot 'delayed descendant output work'
    New-Item -ItemType Directory -Path $delayedOutputWork | Out-Null
    $delayedOutputScenario = Join-Path $temporaryRoot 'delayed-descendant-output-scenario.tsv'
    $delayedOutputCapture = Join-Path $temporaryRoot 'delayed-descendant-output-capture.vt'
    $delayedOutputEvidence = Join-Path $temporaryRoot 'delayed-descendant-output-evidence.json'
    [IO.File]::WriteAllLines(
        $delayedOutputScenario,
        @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_OUTPUT_UTF8' + "`t2500`t" + (ConvertTo-Base64Utf8 'DELAYED_FINAL_TOKEN')),
            ('WAIT_EXIT' + "`t500`t0")
        ),
        [Text.UTF8Encoding]::new($false))
    $delayedOutputArguments = @(
        '--executable', $child,
        '--working-directory', $delayedOutputWork,
        '--scenario', $delayedOutputScenario,
        '--capture', $delayedOutputCapture,
        '--evidence', $delayedOutputEvidence,
        '--environment', 'clear',
        '--environment-file', $environmentPath,
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
    )
    foreach ($argument in @((Join-Path $delayedOutputWork 'unused.barrier'), (Join-Path $delayedOutputWork 'unused.signal'), 'unused', $releaseBase64, 'delayed-descendant-output')) {
        $delayedOutputArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
    }
    & $harness @delayedOutputArguments
    Assert-Equal $LASTEXITCODE 0 'delayed descendant output exit code'
    $delayedOutputEvidenceObject = Get-Content -Raw -LiteralPath $delayedOutputEvidence | ConvertFrom-Json
    Assert-Equal $delayedOutputEvidenceObject.events[0].wait_outcome 'match' 'delayed descendant output wait outcome'
    Assert-Equal $delayedOutputEvidenceObject.child_exit_code 0 'delayed descendant root exit code'

    $launchFailureScenario = Join-Path $temporaryRoot 'launch-failure-scenario.tsv'
    [IO.File]::WriteAllLines(
        $launchFailureScenario,
        @('COLAY_CONPTY_SCENARIO_V1', ('WAIT_EXIT' + "`t500`t0")),
        [Text.UTF8Encoding]::new($false))
    foreach ($launchFailureStage in @('post-create', 'detach-dispose', 'pre-assign', 'assign', 'resume')) {
        $launchFailureCapture = Join-Path $temporaryRoot ("launch-$launchFailureStage-capture.vt")
        $launchFailureEvidence = Join-Path $temporaryRoot ("launch-$launchFailureStage-evidence.json")
        $launchFailureArguments = @(
            '--executable', $child,
            '--working-directory', $workDirectory,
            '--scenario', $launchFailureScenario,
            '--capture', $launchFailureCapture,
            '--evidence', $launchFailureEvidence,
            '--environment', 'clear',
            '--environment-file', $environmentPath,
            '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
            '--allow-environment', 'SystemRoot',
            '--test-launch-failure-stage', $launchFailureStage
        )
        foreach ($argument in @($barrierPath, $releasePath, $inputText, $releaseBase64, 'normal')) {
            $launchFailureArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
        }
        $previousErrorActionPreference = $ErrorActionPreference
        try {
            $ErrorActionPreference = 'Continue'
            $launchFailureOutput = & $harness @launchFailureArguments 2>&1
            $launchFailureExitCode = $LASTEXITCODE
        }
        finally {
            $ErrorActionPreference = $previousErrorActionPreference
        }
        Assert-Equal $launchFailureExitCode 125 "launch failure $launchFailureStage exit code"
        if (($launchFailureOutput -join "`n") -notmatch "injected launch failure at $launchFailureStage") {
            throw "launch failure stage $launchFailureStage was not injected at the requested boundary"
        }
        if (-not (Test-Path -LiteralPath $launchFailureEvidence -PathType Leaf)) {
            throw "launch failure stage $launchFailureStage did not preserve evidence"
        }
        $launchFailureEvidenceObject = Get-Content -Raw -LiteralPath $launchFailureEvidence | ConvertFrom-Json
        if ($null -eq $launchFailureEvidenceObject.process_id) {
            throw "launch failure stage $launchFailureStage did not record child ownership"
        }
        if ($null -ne (Get-Process -Id ([int]$launchFailureEvidenceObject.process_id) -ErrorAction SilentlyContinue)) {
            throw "launch failure stage $launchFailureStage leaked child process $($launchFailureEvidenceObject.process_id)"
        }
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
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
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
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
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

    foreach ($raceScope in @('parent', 'ancestor')) {
        $raceWork = Join-Path $temporaryRoot ("release-race-$raceScope-work")
        $raceAncestor = Join-Path $raceWork 'guarded-ancestor'
        $raceParent = Join-Path $raceAncestor 'guarded-parent'
        $raceOutside = Join-Path $temporaryRoot ("release-race-$raceScope-outside")
        New-Item -ItemType Directory -Path $raceParent | Out-Null
        New-Item -ItemType Directory -Path $raceOutside | Out-Null

        $raceRelease = Join-Path $raceParent 'release.signal'
        $raceMarker = Join-Path $raceParent 'pin.marker'
        $raceResult = Join-Path $temporaryRoot ("release-race-$raceScope-result.txt")
        if ($raceScope -eq 'parent') {
            $raceTarget = $raceParent
            $raceBackup = Join-Path $raceAncestor 'guarded-parent-moved'
        }
        else {
            $raceTarget = $raceAncestor
            $raceBackup = Join-Path $raceWork 'guarded-ancestor-moved'
        }

        $raceScenario = Join-Path $temporaryRoot ("release-race-$raceScope-scenario.tsv")
        $raceCapture = Join-Path $temporaryRoot ("release-race-$raceScope-capture.vt")
        $raceEvidence = Join-Path $temporaryRoot ("release-race-$raceScope-evidence.json")
        [IO.File]::WriteAllLines(
            $raceScenario,
            @(
                'COLAY_CONPTY_SCENARIO_V1',
                ('CREATE_RELEASE_FILE' + "`t" + (ConvertTo-Base64Utf8 $raceRelease) + "`t" + (ConvertTo-Base64Utf8 'race-safe')),
                ('WAIT_EXIT' + "`t2000`t0")
            ),
            [Text.UTF8Encoding]::new($false))

        $raceJob = Start-Job -ArgumentList $raceMarker, $raceTarget, $raceBackup, $raceOutside, $raceResult -ScriptBlock {
            param($Marker, $Target, $Backup, $Outside, $Result)
            $watch = [Diagnostics.Stopwatch]::StartNew()
            while (-not [IO.File]::Exists($Marker) -and $watch.ElapsedMilliseconds -lt 5000) {
                Start-Sleep -Milliseconds 10
            }
            if (-not [IO.File]::Exists($Marker)) {
                [IO.File]::WriteAllText($Result, 'marker-timeout')
                return
            }

            try {
                Move-Item -LiteralPath $Target -Destination $Backup -ErrorAction Stop
                New-Item -ItemType Junction -Path $Target -Target $Outside -ErrorAction Stop | Out-Null
                [IO.File]::WriteAllText($Result, 'swapped')
            }
            catch {
                [IO.File]::WriteAllText($Result, 'blocked')
            }
        }
        try {
            $raceArguments = @(
                '--executable', $child,
                '--working-directory', $raceWork,
                '--scenario', $raceScenario,
                '--capture', $raceCapture,
                '--evidence', $raceEvidence,
                '--environment', 'clear',
                '--environment-file', $environmentPath,
                '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
                '--allow-environment', 'SystemRoot',
                '--test-release-pin-marker', $raceMarker,
                '--test-release-hold-ms', '750'
            )
            foreach ($argument in @($raceMarker, $raceRelease, 'unused', (ConvertTo-Base64Utf8 'race-safe'), 'eof')) {
                $raceArguments += @('--argument-base64', (ConvertTo-Base64Utf8 $argument))
            }

            $raceInvocation = Invoke-NativeBounded `
                -Executable $harness `
                -Arguments $raceArguments `
                -WatchdogMs 8000 `
                -CleanupChildExecutable $child
            if ($null -eq (Wait-Job -Job $raceJob -Timeout 5)) {
                throw "$raceScope release swap attacker did not finish"
            }
            Receive-Job -Job $raceJob | Out-Null
        }
        finally {
            Stop-Job -Job $raceJob -ErrorAction SilentlyContinue
            Remove-Job -Job $raceJob -Force -ErrorAction SilentlyContinue
        }

        if ($raceInvocation.ExitCode -ne 0) {
            throw "$raceScope release swap harness failed: stdout=$($raceInvocation.StandardOutput) stderr=$($raceInvocation.StandardError)"
        }
        Assert-Equal ([IO.File]::ReadAllText($raceResult)) 'blocked' "$raceScope release swap result"
        if (-not (Test-Path -LiteralPath $raceRelease -PathType Leaf)) {
            throw "$raceScope release swap lost the release file"
        }
        if (Test-Path -LiteralPath (Join-Path $raceOutside 'release.signal')) {
            throw "$raceScope release swap created a release file outside the working directory"
        }
        if (((Get-Item -LiteralPath $raceTarget -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            throw "$raceScope release swap left a reparse point in the guarded path"
        }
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
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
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
        '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
        '--allow-environment', 'SystemRoot'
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
        '--allow-environment', 'SystemRoot',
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
        '--allow-environment', 'SystemRoot',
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
        '--allow-environment', 'SystemRoot',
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

    $invalidUtf8Scenario = Join-Path $temporaryRoot 'invalid-utf8-scenario.tsv'
    $invalidUtf8Prefix = [Text.Encoding]::UTF8.GetBytes("COLAY_CONPTY_SCENARIO_V1`nWAIT_EXIT`t250`t0`n")
    $invalidUtf8Bytes = [byte[]]::new($invalidUtf8Prefix.Length + 1)
    [Array]::Copy($invalidUtf8Prefix, $invalidUtf8Bytes, $invalidUtf8Prefix.Length)
    $invalidUtf8Bytes[$invalidUtf8Bytes.Length - 1] = 0xff
    [IO.File]::WriteAllBytes($invalidUtf8Scenario, $invalidUtf8Bytes)

    $invalidHeaderScenario = Join-Path $temporaryRoot 'invalid-header-scenario.tsv'
    [IO.File]::WriteAllLines(
        $invalidHeaderScenario,
        @('COLAY_CONPTY_SCENARIO_V0', ('WAIT_EXIT' + "`t250`t0")),
        [Text.UTF8Encoding]::new($false))

    $invalidFieldCountScenario = Join-Path $temporaryRoot 'invalid-field-count-scenario.tsv'
    [IO.File]::WriteAllLines(
        $invalidFieldCountScenario,
        @('COLAY_CONPTY_SCENARIO_V1', ('WAIT_EXIT' + "`t250")),
        [Text.UTF8Encoding]::new($false))

    $nulScenario = Join-Path $temporaryRoot 'nul-scenario.tsv'
    [IO.File]::WriteAllText(
        $nulScenario,
        "COLAY_CONPTY_SCENARIO_V1`nASSERT_ALIVE$([char]0)`nWAIT_EXIT`t250`t0`n",
        [Text.UTF8Encoding]::new($false))

    $bareCarriageReturnScenario = Join-Path $temporaryRoot 'bare-carriage-return-scenario.tsv'
    [IO.File]::WriteAllText(
        $bareCarriageReturnScenario,
        "COLAY_CONPTY_SCENARIO_V1`rASSERT_ALIVE`nWAIT_EXIT`t250`t0`n",
        [Text.UTF8Encoding]::new($false))

    $missingWaitExitScenario = Join-Path $temporaryRoot 'missing-wait-exit-scenario.tsv'
    [IO.File]::WriteAllLines(
        $missingWaitExitScenario,
        @('COLAY_CONPTY_SCENARIO_V1', 'ASSERT_ALIVE'),
        [Text.UTF8Encoding]::new($false))

    $duplicateWaitExitScenario = Join-Path $temporaryRoot 'duplicate-wait-exit-scenario.tsv'
    [IO.File]::WriteAllLines(
        $duplicateWaitExitScenario,
        @('COLAY_CONPTY_SCENARIO_V1', ('WAIT_EXIT' + "`t250`t0"), ('WAIT_EXIT' + "`t250`t0")),
        [Text.UTF8Encoding]::new($false))

    $nonFinalWaitExitScenario = Join-Path $temporaryRoot 'non-final-wait-exit-scenario.tsv'
    [IO.File]::WriteAllLines(
        $nonFinalWaitExitScenario,
        @('COLAY_CONPTY_SCENARIO_V1', ('WAIT_EXIT' + "`t250`t0"), 'ASSERT_ALIVE'),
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
            Label = 'invalid scenario UTF-8'
            Scenario = $invalidUtf8Scenario
            Capture = (Join-Path $temporaryRoot 'invalid-utf8-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'invalid-utf8-evidence.json')
            Extra = @()
            Pattern = 'not strict UTF-8'
        },
        [pscustomobject]@{
            Label = 'invalid scenario header'
            Scenario = $invalidHeaderScenario
            Capture = (Join-Path $temporaryRoot 'invalid-header-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'invalid-header-evidence.json')
            Extra = @()
            Pattern = 'invalid header'
        },
        [pscustomobject]@{
            Label = 'invalid scenario field count'
            Scenario = $invalidFieldCountScenario
            Capture = (Join-Path $temporaryRoot 'invalid-field-count-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'invalid-field-count-evidence.json')
            Extra = @()
            Pattern = 'exactly 3 tab-separated fields'
        },
        [pscustomobject]@{
            Label = 'scenario NUL'
            Scenario = $nulScenario
            Capture = (Join-Path $temporaryRoot 'nul-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'nul-evidence.json')
            Extra = @()
            Pattern = 'NUL or bare carriage return'
        },
        [pscustomobject]@{
            Label = 'scenario bare carriage return'
            Scenario = $bareCarriageReturnScenario
            Capture = (Join-Path $temporaryRoot 'bare-cr-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'bare-cr-evidence.json')
            Extra = @()
            Pattern = 'NUL or bare carriage return'
        },
        [pscustomobject]@{
            Label = 'scenario missing WAIT_EXIT'
            Scenario = $missingWaitExitScenario
            Capture = (Join-Path $temporaryRoot 'missing-wait-exit-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'missing-wait-exit-evidence.json')
            Extra = @()
            Pattern = 'end with exactly one WAIT_EXIT action'
        },
        [pscustomobject]@{
            Label = 'scenario duplicate WAIT_EXIT'
            Scenario = $duplicateWaitExitScenario
            Capture = (Join-Path $temporaryRoot 'duplicate-wait-exit-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'duplicate-wait-exit-evidence.json')
            Extra = @()
            Pattern = 'end with exactly one WAIT_EXIT action'
        },
        [pscustomobject]@{
            Label = 'scenario non-final WAIT_EXIT'
            Scenario = $nonFinalWaitExitScenario
            Capture = (Join-Path $temporaryRoot 'non-final-wait-exit-capture.vt')
            Evidence = (Join-Path $temporaryRoot 'non-final-wait-exit-evidence.json')
            Extra = @()
            Pattern = 'end with exactly one WAIT_EXIT action'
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
            '--allow-environment', 'COLAY_CONPTY_SELF_TEST',
            '--allow-environment', 'SystemRoot'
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

    $escape = [string][char]27
    $duplicateFinalShowCapture = [Text.Encoding]::UTF8.GetBytes(
        $escape + '[?1049h' +
        $escape + '[?2004h' +
        $escape + '[?25l' +
        $escape + '[?2004l' +
        $escape + '[?1049l' +
        $escape + '[?25h' +
        $escape + '[?25h')
    $duplicateFinalShowRejected = $false
    try {
        Assert-TerminalCleanupState -CaptureBytes $duplicateFinalShowCapture | Out-Null
    }
    catch {
        if ($_.Exception.Message -notmatch 'final-show count') {
            throw
        }
        $duplicateFinalShowRejected = $true
    }
    if (-not $duplicateFinalShowRejected) {
        throw 'terminal cleanup validator accepted a duplicate final cursor show'
    }

    if (-not [string]::IsNullOrEmpty($ProductBinary)) {
        $existingProductProcesses = @(Get-ExactExecutableProcesses -Executable $ProductBinary)
        Assert-Equal $existingProductProcesses.Count 0 'pre-existing exact product process count'
        $productSha256 = Assert-TestFixtureProductBinary -Executable $ProductBinary

        $productRoot = Join-Path $temporaryRoot 'product smoke with spaces'
        $productWorkingDirectory = Join-Path $productRoot 'working directory'
        $productHome = Join-Path $productRoot 'colay home'
        $productControlDirectory = Join-Path $productWorkingDirectory 'transport control'
        foreach ($directory in @($productRoot, $productWorkingDirectory, $productHome, $productControlDirectory)) {
            New-Item -ItemType Directory -Path $directory | Out-Null
        }
        $productWorkingDirectory = [IO.Path]::GetFullPath($productWorkingDirectory)
        $productHome = [IO.Path]::GetFullPath($productHome)
        $productControlDirectory = [IO.Path]::GetFullPath($productControlDirectory)
        Assert-Equal @(Get-ChildItem -LiteralPath $productControlDirectory -Force).Count 0 'initial product control item count'

        $productEnvironmentPath = Join-Path $productRoot 'environment.tsv'
        $productScenarioPath = Join-Path $productRoot 'scenario.tsv'
        $productCapturePath = Join-Path $productRoot 'capture.vt'
        $productEvidencePath = Join-Path $productRoot 'evidence.json'
        $productMarkerPath = Join-Path $productControlDirectory 'refresh-1.entered.json'
        $productEnvironmentNames = @(
            'COLAY_HOME',
            'COLAY_TEST_FAKE_PROVIDERS_ONLY',
            'COLAY_TEST_TUI_TRANSPORT_CONTROL_DIR',
            'COLAY_TEST_TUI_TRANSPORT_SCENARIO',
            'SystemRoot'
        )
        $productEnvironmentValues = @{
            COLAY_HOME = $productHome
            COLAY_TEST_FAKE_PROVIDERS_ONLY = '1'
            COLAY_TEST_TUI_TRANSPORT_CONTROL_DIR = $productControlDirectory
            COLAY_TEST_TUI_TRANSPORT_SCENARIO = 'initial-delay'
            SystemRoot = $systemRootValue
        }
        $productEnvironmentLines = @('COLAY_CONPTY_ENV_V1')
        foreach ($name in $productEnvironmentNames) {
            $productEnvironmentLines += $name + "`t" + (ConvertTo-Base64Utf8 ([string]$productEnvironmentValues[$name]))
        }
        [IO.File]::WriteAllLines(
            $productEnvironmentPath,
            $productEnvironmentLines,
            [Text.UTF8Encoding]::new($false))

        $productScenarioLines = @(
            'COLAY_CONPTY_SCENARIO_V1',
            ('WAIT_PATH' + "`t10000`t" + (ConvertTo-Base64Utf8 $productMarkerPath)),
            ('WAIT_OUTPUT_UTF8' + "`t10000`t" + (ConvertTo-Base64Utf8 'Loading workspace')),
            'ASSERT_ALIVE',
            ('WRITE_BASE64' + "`tAw=="),
            ('WAIT_EXIT' + "`t10000`t0")
        )
        [IO.File]::WriteAllLines(
            $productScenarioPath,
            $productScenarioLines,
            [Text.UTF8Encoding]::new($false))

        $productHarnessArguments = @(
            '--executable', $ProductBinary,
            '--working-directory', $productWorkingDirectory,
            '--scenario', $productScenarioPath,
            '--capture', $productCapturePath,
            '--evidence', $productEvidencePath,
            '--environment', 'clear',
            '--environment-file', $productEnvironmentPath,
            '--initial-columns', '110',
            '--initial-rows', '30',
            '--maximum-watchdog-ms', '12000'
        )
        foreach ($name in $productEnvironmentNames) {
            $productHarnessArguments += @('--allow-environment', $name)
        }
        $productHarnessArguments += @('--argument-base64', (ConvertTo-Base64Utf8 'tui'))

        $productResult = Invoke-NativeBounded `
            -Executable $harness `
            -Arguments $productHarnessArguments `
            -WatchdogMs 30000 `
            -CleanupChildExecutable $ProductBinary
        if ($productResult.ExitCode -ne 0) {
            throw "product ConPTY smoke failed with exit $($productResult.ExitCode): $($productResult.StandardError)$($productResult.StandardOutput)"
        }
        if (-not [string]::IsNullOrWhiteSpace($productResult.StandardOutput) -or
            -not [string]::IsNullOrWhiteSpace($productResult.StandardError)) {
            throw 'successful product ConPTY smoke produced unexpected harness output'
        }

        foreach ($artifact in @($productCapturePath, $productEvidencePath, $productMarkerPath)) {
            if (-not (Test-Path -LiteralPath $artifact -PathType Leaf)) {
                throw "product ConPTY smoke artifact is missing: $artifact"
            }
        }

        $expectedMarkerBytes = [Text.Encoding]::UTF8.GetBytes(
            '{"operation_kind":"refresh","ordinal":1,"phase":"entered"}' + "`n")
        $actualMarkerBytes = [IO.File]::ReadAllBytes($productMarkerPath)
        Assert-Equal `
            ([Convert]::ToBase64String($actualMarkerBytes)) `
            ([Convert]::ToBase64String($expectedMarkerBytes)) `
            'product entered marker bytes'

        $productControlItems = @(Get-ChildItem -LiteralPath $productControlDirectory -Force)
        Assert-Equal $productControlItems.Count 1 'final product control item count'
        Assert-Equal $productControlItems[0].Name 'refresh-1.entered.json' 'product control item name'
        if ($productControlItems[0].PSIsContainer -or
            ($productControlItems[0].Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'product control marker is not a regular non-reparse file'
        }

        $productHomeItems = @(Get-ChildItem -LiteralPath $productHome -Force -Recurse)
        $productWorkingResidue = @(Get-ChildItem -LiteralPath $productWorkingDirectory -Force -Recurse |
            Where-Object {
                -not [string]::Equals($_.FullName, $productControlDirectory, [StringComparison]::OrdinalIgnoreCase) -and
                -not [string]::Equals($_.FullName, $productMarkerPath, [StringComparison]::OrdinalIgnoreCase)
            })
        Assert-Equal $productHomeItems.Count 0 'product COLAY_HOME residue count'
        Assert-Equal $productWorkingResidue.Count 0 'product working-directory mutation residue count'

        $productCaptureBytes = [IO.File]::ReadAllBytes($productCapturePath)
        $productCaptureText = [Text.Encoding]::UTF8.GetString($productCaptureBytes)
        if (-not $productCaptureText.Contains('Loading workspace')) {
            throw 'product ConPTY capture is missing the stable loading token'
        }
        $terminalState = Assert-TerminalCleanupState -CaptureBytes $productCaptureBytes

        $productEvidence = Get-Content -Raw -LiteralPath $productEvidencePath | ConvertFrom-Json
        Assert-Equal $productEvidence.schema_version 1 'product evidence schema version'
        Assert-Equal $productEvidence.status 'success' 'product evidence status'
        Assert-Equal $productEvidence.executable $ProductBinary 'product evidence executable'
        Assert-Equal $productEvidence.argument_count 1 'product argument count'
        Assert-Equal $productEvidence.environment_mode 'clear' 'product environment mode'
        Assert-Equal $productEvidence.maximum_watchdog_ms 12000 'product maximum watchdog'
        Assert-Equal $productEvidence.child_exit_code 0 'product child exit code'
        Assert-Equal $productEvidence.capture_bytes $productCaptureBytes.Length 'product capture byte count'
        Assert-Equal $productEvidence.capture_sha256 (Get-Sha256Hex $productCaptureBytes) 'product capture SHA-256'
        Assert-Equal $productEvidence.environment_override_names.Count $productEnvironmentNames.Count 'product environment override count'
        for ($index = 0; $index -lt $productEnvironmentNames.Count; $index++) {
            Assert-Equal `
                $productEvidence.environment_override_names[$index] `
                $productEnvironmentNames[$index] `
                "product environment override[$index]"
        }

        $productEventKinds = @('wait_path', 'wait_output_utf8', 'assert_alive', 'write_base64', 'wait_exit')
        Assert-Equal $productEvidence.events.Count $productEventKinds.Count 'product event count'
        for ($index = 0; $index -lt $productEventKinds.Count; $index++) {
            Assert-Equal $productEvidence.events[$index].index $index "product event[$index] index"
            Assert-Equal $productEvidence.events[$index].kind $productEventKinds[$index] "product event[$index] kind"
            Assert-Equal $productEvidence.events[$index].status 'success' "product event[$index] status"
        }
        Assert-Equal $productEvidence.events[3].byte_count 1 'product Ctrl+C byte count'

        $remainingProductProcesses = @(Get-ExactExecutableProcesses -Executable $ProductBinary)
        Assert-Equal $remainingProductProcesses.Count 0 'remaining exact product process count'
        Write-Output (
            'windows-conpty product smoke passed: ' +
            "product_sha256=$productSha256 " +
            "capture_sha256=$($productEvidence.capture_sha256) " +
            "events=$($productEvidence.events.Count) control_items=$($productControlItems.Count) " +
            "home_items=$($productHomeItems.Count) work_residue=$($productWorkingResidue.Count) " +
            "terminal=$($terminalState.EnterCount)/$($terminalState.DisableCount)/$($terminalState.LeaveCount)/$($terminalState.FinalShowCount) " +
            "elapsed_ms=$($productResult.ElapsedMilliseconds)")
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
catch {
    foreach ($childDiagnostic in @(Get-ChildItem -LiteralPath $temporaryRoot -Recurse -File -Filter 'child-error.txt' -ErrorAction SilentlyContinue)) {
        try {
            $childDiagnosticText = [IO.File]::ReadAllText($childDiagnostic.FullName, [Text.Encoding]::UTF8)
            Write-Warning `
                ('ConPTY child diagnostic: ' + ($childDiagnosticText -replace "`r?`n", ': ')) `
                -WarningAction Continue
        }
        catch {
            Write-Warning `
                ('ConPTY child diagnostic could not be read: ' + $_.Exception.GetType().FullName) `
                -WarningAction Continue
        }
    }
    throw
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
