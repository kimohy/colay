#requires -Version 5.1

[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$OutputDirectory,

    [switch]$IncludeTestChild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ($env:OS -ne 'Windows_NT') {
    throw 'windows-conpty-scenario-harness can only be compiled on Windows'
}

$scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$helperSource = Join-Path $scriptRoot 'windows-conpty-scenario-harness.cs'
$testChildSource = Join-Path $scriptRoot 'windows-conpty-scenario-test-child.cs'
if (-not (Test-Path -LiteralPath $helperSource -PathType Leaf)) {
    throw "required source file is missing: $helperSource"
}

$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path -LiteralPath $compiler -PathType Leaf)) {
    throw "64-bit inbox .NET Framework C# compiler not found: $compiler"
}

$resolvedOutput = [System.IO.Path]::GetFullPath($OutputDirectory)
New-Item -ItemType Directory -Path $resolvedOutput -Force | Out-Null

function Invoke-CSharpCompiler {
    param(
        [Parameter(Mandatory = $true)][string]$Source,
        [Parameter(Mandatory = $true)][string]$Output
    )

    $compilerArguments = @(
        '/nologo',
        '/target:exe',
        '/platform:x64',
        '/codepage:65001',
        '/checked+',
        '/warnaserror+',
        '/optimize+',
        "/out:$Output",
        $Source
    )
    & $compiler @compilerArguments
    if ($LASTEXITCODE -ne 0) {
        throw "C# compiler failed with exit code $LASTEXITCODE for $Source"
    }
    if (-not (Test-Path -LiteralPath $Output -PathType Leaf)) {
        throw "C# compiler reported success without producing $Output"
    }
}

$helperOutput = Join-Path $resolvedOutput 'windows-conpty-scenario-harness.exe'
Invoke-CSharpCompiler -Source $helperSource -Output $helperOutput

if ($IncludeTestChild) {
    if (-not (Test-Path -LiteralPath $testChildSource -PathType Leaf)) {
        throw "required test source file is missing: $testChildSource"
    }

    $testChildOutput = Join-Path $resolvedOutput 'windows-conpty-scenario-test-child.exe'
    Invoke-CSharpCompiler -Source $testChildSource -Output $testChildOutput
}

Write-Output $helperOutput
