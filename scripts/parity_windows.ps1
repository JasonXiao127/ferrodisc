# Compare ferrodisc bench avg_mb_s against diskspd.exe within +/-5%.
# Parity target: diskspd.exe -Su -d10 -W1 -L
# Usage: powershell -File scripts\parity_windows.ps1 [-TargetDir DIR] [-Size 1G] [-RuntimeSeconds 10] [-WriteRounds 2]

param(
    [string]$TargetDir = "target\parity-windows",
    [string]$Size = "1G",
    [int]$RuntimeSeconds = 10,
    [int]$CooldownSeconds = 12,
    [double]$TolerancePct = 5.0,
    [int]$WriteRounds = 2
)

$ErrorActionPreference = "Stop"

if ($WriteRounds -lt 1) {
    Write-Host "parity_windows: WriteRounds must be a positive integer (got $WriteRounds)."
    exit 2
}

$diskspd = Get-Command diskspd.exe -ErrorAction SilentlyContinue
if ($null -eq $diskspd) {
    Write-Host "parity_windows: diskspd.exe not found in PATH; skipping parity comparison (NOT RUN)."
    exit 0
}

$scriptDir = $PSScriptRoot
$repoRoot = Split-Path -Parent $scriptDir
$bin = $env:FERRODISC_BIN
if (-not $bin) {
    $candidates = @(
        (Join-Path $repoRoot "target\release\ferrodisc.exe"),
        (Join-Path $repoRoot "target\debug\ferrodisc.exe")
    )
    foreach ($candidate in $candidates) {
        if (Test-Path $candidate) {
            $bin = $candidate
            break
        }
    }
}
if (-not $bin) {
    $cmd = Get-Command ferrodisc.exe -ErrorAction SilentlyContinue
    if ($null -ne $cmd) {
        $bin = $cmd.Source
    }
}
if (-not $bin) {
    Write-Host "parity_windows: ferrodisc.exe not found (build target\release or set FERRODISC_BIN)."
    exit 1
}

New-Item -ItemType Directory -Path $TargetDir -Force | Out-Null
$workDir = Join-Path ([System.IO.Path]::GetTempPath()) ("ferrodisc-parity-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $workDir -Force | Out-Null
$diskFile = Join-Path $TargetDir ("diskspd_parity_" + [guid]::NewGuid().ToString("N") + ".tmp")

function Wait-Cooldown {
    Write-Host "[cooldown] sleeping $CooldownSeconds s..."
    Start-Sleep -Seconds $CooldownSeconds
}

function Invoke-Ferrodisc {
    param([string]$JsonPath)
    Write-Host "[ferrodisc] bench $TargetDir (preset=default, size=$Size, passes=1, duration=${RuntimeSeconds}s, warmup=0s)"
    & $bin bench $TargetDir `
        --preset default `
        --size $Size `
        --passes 1 `
        --duration-s $RuntimeSeconds `
        --warmup-s 0 `
        --json $JsonPath | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "ferrodisc bench failed with exit code $LASTEXITCODE"
    }
}

function Get-FerrodiscAvgMbS {
    param([string]$JsonPath, [int]$PhaseIndex)
    $report = Get-Content -Raw -Path $JsonPath | ConvertFrom-Json
    return [double]$report.phases[$PhaseIndex].avg_mb_s
}

function Invoke-Diskspd {
    param([string]$Mode, [string]$OutputPath)
    $writePct = 0
    if ($Mode -eq "write") {
        $writePct = 100
    }
    Write-Host "[diskspd] $Mode -Su -d$RuntimeSeconds -W1 -L bs=1M iodepth=8 threads=1 size=$Size"
    $diskArgs = @(
        "-Su",
        "-d$RuntimeSeconds",
        "-W1",
        "-L",
        "-b1M",
        "-o8",
        "-t1",
        "-w$writePct",
        "-c$Size",
        $diskFile
    )
    $output = & $diskspd.Source @diskArgs 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        throw "diskspd failed with exit code $LASTEXITCODE`n$output"
    }
    Set-Content -Path $OutputPath -Value $output
}

function Get-DiskspdMbS {
    param([string]$OutputPath)
    $text = Get-Content -Raw -Path $OutputPath
    # diskspd may print MiB/s (binary) while ferrodisc avg_mb_s is decimal MB/s.
    $scale = 1.0
    if ($text -match "MiB/s") {
        $scale = 1.048576
    }
    # diskspd summary format is pipe-delimited; field 2 (third field) is throughput:
    #   total:   21557882880 |     350877 |    342.66 |    342.66 |   0.02 |   0.01
    #            bytes           I/Os      MiB/s      I/O per s     AvgLat   LatStdDev
    $parseTotalLine = {
        param([string]$line)
        if ($line -match "^\s*total:\s*(.*)$") {
            $fields = $Matches[1] -split '\|'
            if ($fields.Count -ge 3) {
                $throughput = $fields[2].Trim()
                if ($throughput -match '^([0-9]+(?:\.[0-9]+)?)$') {
                    return [double]$Matches[1]
                }
            }
        }
        return $null
    }
    $value = $null
    $inTotalSection = $false
    foreach ($line in ($text -split "`r?`n")) {
        if ($line -match "^\s*Total IO") {
            $inTotalSection = $true
            continue
        }
        if ($inTotalSection -and $line -match "^\s*(Read|Write) IO") {
            break
        }
        if ($inTotalSection -and $line -match "^\s*total:") {
            $value = & $parseTotalLine $line
            if ($null -ne $value) {
                break
            }
        }
    }
    if ($null -eq $value) {
        foreach ($line in ($text -split "`r?`n")) {
            if ($line -match "^\s*total:") {
                $value = & $parseTotalLine $line
                if ($null -ne $value) {
                    break
                }
            }
        }
    }
    if ($null -eq $value) {
        throw "could not parse MB/s from diskspd output: $OutputPath"
    }
    return $value * $scale
}

function Compare-Values {
    param([string]$Label, [double]$Ferro, [double]$Diskspd)
    $denom = [Math]::Max([Math]::Abs($Diskspd), 1e-9)
    $diffPct = [Math]::Abs($Ferro - $Diskspd) / $denom * 100.0
    if ($diffPct -le $TolerancePct) {
        Write-Host ("{0}: ferrodisc={1:F2} MB/s diskspd={2:F2} MB/s diff={3:F2}% (tolerance +/-{4:F1}%) -> PASS" -f $Label, $Ferro, $Diskspd, $diffPct, $TolerancePct)
        return $true
    }
    Write-Host ("{0}: ferrodisc={1:F2} MB/s diskspd={2:F2} MB/s diff={3:F2}% (tolerance +/-{4:F1}%) -> FAIL" -f $Label, $Ferro, $Diskspd, $diffPct, $TolerancePct)
    return $false
}

$overallOk = $true
try {
    # Pre-fill the diskspd test file once so read parity does not measure an empty file.
    Write-Host "[diskspd] preparing test file $diskFile"
    & $diskspd.Source -Su -d1 -W0 -L -b1M -o8 -t1 -w100 "-c$Size" $diskFile | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "diskspd pre-fill failed with exit code $LASTEXITCODE"
    }

    # Read parity: default preset phase 0 is SEQ1M Q8T1 Read.
    Wait-Cooldown
    Invoke-Ferrodisc (Join-Path $workDir "read-ferrodisc.json")
    $ferroRead = Get-FerrodiscAvgMbS (Join-Path $workDir "read-ferrodisc.json") 0
    Wait-Cooldown
    Invoke-Diskspd "read" (Join-Path $workDir "read-diskspd.txt")
    $diskspdRead = Get-DiskspdMbS (Join-Path $workDir "read-diskspd.txt")
    if (-not (Compare-Values "seq-read 1M Q8T1" $ferroRead $diskspdRead)) {
        $overallOk = $false
    }

    # Write parity: default preset phase 1 is SEQ1M Q8T1 Write.
    # Alternate run order between rounds and keep a 12 s cooldown between every run.
    for ($round = 0; $round -lt $WriteRounds; $round += 1) {
        $ferroJson = Join-Path $workDir "write-ferrodisc-$round.json"
        $diskspdOut = Join-Path $workDir "write-diskspd-$round.txt"
        if ($round % 2 -eq 0) {
            Write-Host "[write round $($round + 1)] order: ferrodisc -> diskspd"
            Wait-Cooldown
            Invoke-Ferrodisc $ferroJson
            $ferroWrite = Get-FerrodiscAvgMbS $ferroJson 1
            Wait-Cooldown
            Invoke-Diskspd "write" $diskspdOut
            $diskspdWrite = Get-DiskspdMbS $diskspdOut
        } else {
            Write-Host "[write round $($round + 1)] order: diskspd -> ferrodisc"
            Wait-Cooldown
            Invoke-Diskspd "write" $diskspdOut
            $diskspdWrite = Get-DiskspdMbS $diskspdOut
            Wait-Cooldown
            Invoke-Ferrodisc $ferroJson
            $ferroWrite = Get-FerrodiscAvgMbS $ferroJson 1
        }
        if (-not (Compare-Values "seq-write 1M Q8T1 round $($round + 1)" $ferroWrite $diskspdWrite)) {
            $overallOk = $false
        }
    }
} finally {
    Remove-Item -Recurse -Force -Path $workDir -ErrorAction SilentlyContinue
    Remove-Item -Force -Path $diskFile -ErrorAction SilentlyContinue
}

if (-not $overallOk) {
    Write-Host "parity_windows: one or more comparisons exceeded +/-$TolerancePct%."
    exit 1
}
Write-Host "parity_windows: all comparisons within +/-$TolerancePct%."
exit 0
