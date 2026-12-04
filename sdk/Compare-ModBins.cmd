@echo off
setlocal DisableDelayedExpansion
set "MOD_BIN_COMPARE_SCRIPT=%~f0"
set "MOD_BIN_COMPARE_EA=%~1"
set "MOD_BIN_COMPARE_RUST=%~2"
powershell.exe -NoProfile -Command "$source = [IO.File]::ReadAllText($env:MOD_BIN_COMPARE_SCRIPT); Invoke-Expression ($source.Split(@('# POWER' + 'SHELL'), 2, [StringSplitOptions]::None)[1])"
set "MOD_BIN_COMPARE_STATUS=%ERRORLEVEL%"
if "%~1"=="" pause
exit /b %MOD_BIN_COMPARE_STATUS%
# POWERSHELL
$ErrorActionPreference = 'Stop'

function Read-ModBin($inputPath, $compiler) {
    if (-not $inputPath) {
        $inputPath = Read-Host "Drag the extracted $compiler mod.manifest here and press Enter"
    }
    $manifestPath = $inputPath.Trim().Trim('"')
    if (Test-Path -LiteralPath $manifestPath -PathType Container) {
        $manifestPath = Join-Path $manifestPath 'mod.manifest'
    }
    $index = $bin = $hash = $null
    try {
        $index = [IO.BinaryReader]::new([IO.File]::OpenRead($manifestPath))
        $bin = [IO.BinaryReader]::new([IO.File]::OpenRead([IO.Path]::ChangeExtension($manifestPath, '.bin')))
        if ($index.ReadUInt32() -ne 0x00060100) { throw 'Expected a linked version 6 manifest.' }
        $checksum = $index.ReadUInt32()
        if ($bin.ReadUInt32() -ne $checksum) { throw 'The BIN stream checksum does not match its manifest.' }
        $index.BaseStream.Position = 12
        $count = $index.ReadUInt32()
        if (48L + 48L * $count -gt $index.BaseStream.Length) { throw 'Truncated manifest asset table.' }
        $index.BaseStream.Position = 48
        $assets = @{}
        $occurrences = @{}
        $hash = [Security.Cryptography.SHA256]::Create()
        $buffer = [byte[]]::new(1MB)
        $empty = [byte[]]::new(0)
        for ($i = 0; $i -lt $count; $i++) {
            $id = '{0:x8}:{1:x8}' -f $index.ReadUInt32(), $index.ReadUInt32()
            $occurrence = 1 + $occurrences[$id]
            $occurrences[$id] = $occurrence
            $index.BaseStream.Position += 24
            $size = $index.ReadUInt32()
            $index.BaseStream.Position += 12
            $offset = $bin.BaseStream.Position
            if ($size -gt ($bin.BaseStream.Length - $offset)) { throw "Truncated BIN chunk for asset $id." }
            $remaining = $size
            while ($remaining -gt 0) {
                $read = $bin.Read($buffer, 0, [Math]::Min([long]$remaining, [long]$buffer.Length))
                if ($read -eq 0) { throw "Truncated BIN chunk for asset $id." }
                $null = $hash.TransformBlock($buffer, 0, $read, $null, 0)
                $remaining -= $read
            }
            $null = $hash.TransformFinalBlock($empty, 0, 0)
            $digest = [BitConverter]::ToString($hash.Hash).Replace('-', '')
            $hash.Initialize()
            $assets["$id/$occurrence"] = [pscustomobject]@{
                Id = $id; Occurrence = $occurrence; Offset = $offset; Size = $size; SHA256 = $digest
            }
        }
        if ($bin.BaseStream.Position -ne $bin.BaseStream.Length) { throw 'Unexpected trailing BIN data.' }
        [pscustomobject]@{ Assets = $assets; Header = '{0:x8}' -f $checksum }
    } finally {
        if ($hash) { $hash.Dispose() }
        if ($bin) { $bin.Dispose() }
        if ($index) { $index.Dispose() }
    }
}

try {
    Write-Host 'Keep each finished mod.manifest next to its matching mod.bin.'
    $ea = Read-ModBin $env:MOD_BIN_COMPARE_EA 'EA'
    $rust = Read-ModBin $env:MOD_BIN_COMPARE_RUST 'Rust'
    $output = Join-Path (Split-Path -LiteralPath $env:MOD_BIN_COMPARE_SCRIPT) 'ModBin-Differences.tsv'
    $report = [Collections.Generic.List[string]]::new()
    $report.Add("Difference`tAssetID`tOccurrence`tEAOffset`tRustOffset`tEASize`tRustSize`tEASHA256`tRustSHA256`tEAChecksum`tRustChecksum")
    if ($ea.Header -ne $rust.Header) {
        $report.Add("StreamHeader`t`t`t`t`t`t`t`t`t$($ea.Header)`t$($rust.Header)")
    }
    foreach ($key in (($ea.Assets.Keys + $rust.Assets.Keys) | Sort-Object -Unique)) {
        $left = $ea.Assets[$key]
        $right = $rust.Assets[$key]
        if ($null -eq $left) { $difference = 'MissingInEA' }
        elseif ($null -eq $right) { $difference = 'MissingInRust' }
        elseif ($left.SHA256 -ne $right.SHA256 -or $left.Size -ne $right.Size) { $difference = 'Payload' }
        elseif ($left.Size -gt 0 -and $left.Offset -ne $right.Offset) { $difference = 'Offset' }
        else { continue }
        $asset = if ($null -ne $left) { $left } else { $right }
        $report.Add((@($difference, $asset.Id, $asset.Occurrence, $left.Offset, $right.Offset, $left.Size, $right.Size,
            $left.SHA256, $right.SHA256, '', '') -join "`t"))
    }
    [IO.File]::WriteAllLines($output, $report, [Text.Encoding]::ASCII)
    Write-Host "Saved $($report.Count - 1) differences to $output"
    exit 0
} catch {
    Write-Host $_.Exception.Message
    exit 1
}
