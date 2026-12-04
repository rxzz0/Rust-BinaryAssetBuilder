param(
    [Parameter(Mandatory = $true)][string]$SdkRoot,
    [Parameter(Mandatory = $true)][string]$OutputDirectory
)

$ErrorActionPreference = 'Stop'
$sdk = (Resolve-Path -LiteralPath $SdkRoot).ProviderPath
$out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$insideSdk = $out.StartsWith($sdk.TrimEnd('\') + '\', [StringComparison]::OrdinalIgnoreCase)
if ($insideSdk -or (Test-Path -LiteralPath $out)) {
    throw 'Choose a new output directory outside the source SDK.'
}

$tools = Join-Path $sdk 'Tools'
$textureDll = 'BinaryAssetBuilder.TextureCompiler.dll'
$configName = 'BinaryAssetBuilder.exe.config'
$dependencies = @(
    'antlr.astframe.dll', 'antlr.runtime.dll', 'BinaryAssetBuilder.exe',
    'BinaryAssetBuilder.AudioCompiler.dll',
    'BinaryAssetBuilder.Core.dll', 'BinaryAssetBuilder.ExpressionEval.dll',
    'BinaryAssetBuilder.GameDataVerifier.dll', 'BinaryAssetBuilder.Remote.dll',
    'BinaryAssetBuilder.Tokenizer.dll', 'BinaryAssetBuilder.Utility.dll',
    'BinaryAssetBuilder.W3XCompiler.dll', 'BinaryAssetBuilder.XmlCompiler.dll',
    'EALA.Hash.dll', 'EALA.Metrics.dll', 'Mvp.Xml.dll'
)
$paths = $dependencies | ForEach-Object { (Get-Item -LiteralPath (Join-Path $tools $_)).FullName }
$config = [xml]::new()
$config.PreserveWhitespace = $true
$config.Load((Join-Path $tools $configName))
$settings = $config.SelectSingleNode('/configuration/assetbuilder')
$schema = $settings.GetAttribute('schema')
if (-not [IO.Path]::IsPathRooted($schema)) { $schema = Join-Path $tools $schema }
$schema = (Resolve-Path -LiteralPath $schema).ProviderPath
$settings.SetAttribute('schema', $schema)
$settings.SetAttribute('dataRoot', $sdk)
$image = [IO.File]::ReadAllBytes((Join-Path $tools $textureDll))
$sha = [Security.Cryptography.SHA256]::Create()
try {
    $stockHash = '4F559428E11A5CF8B914792E0ECCF3B94397B8851233EC658D4C02C4633E9D9E'
    $fixedHash = 'E588079FD15415D4AC69A51E70BE8D786DF4AE81679D06756C8929427C467708'
    if ([BitConverter]::ToString($sha.ComputeHash($image)).Replace('-', '') -ne $stockHash) {
        throw 'This TextureCompiler DLL does not match the verified EA RA3 build.'
    }

    # Extend the code section to include the new branch and redirect palette fitting to it.
    [byte[]]$sectionSize = 0x27, 0x57, 0x09, 0x00
    [byte[]]$branch = 0xe9, 0xd1, 0x98, 0x03, 0x00, 0x90, 0x90
    # For opaque DXT1 with unrestricted fitting, set selector 3 (mixed). Then resume the fit.
    [byte[]]$initializeSelector = @(
        0x85, 0xdb, 0x75, 0x17, 0x8b, 0x4f, 0x18, 0x80, 0xb9, 0x60,
        0x06, 0x00, 0x00, 0x00, 0x75, 0x0b, 0xc7, 0x84, 0x24, 0x84,
        0x08, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x8b, 0x8c, 0x24,
        0x88, 0x08, 0x00, 0x00, 0xe9, 0x0a, 0x67, 0xfc, 0xff
    )
    $sectionSize.CopyTo($image, 0x1f8)
    $branch.CopyTo($image, 0x5ce2a)
    $initializeSelector.CopyTo($image, 0x96700)
    if ([BitConverter]::ToString($sha.ComputeHash($image)).Replace('-', '') -ne $fixedHash) {
        throw 'The updated TextureCompiler DLL differs from the verified reference.'
    }
} finally {
    $sha.Dispose()
}

[IO.Directory]::CreateDirectory($out) | Out-Null
foreach ($path in $paths) {
    [IO.File]::Copy($path, (Join-Path $out ([IO.Path]::GetFileName($path))))
}
$config.Save((Join-Path $out $configName))
$destination = Join-Path $out $textureDll
[IO.File]::WriteAllBytes($destination, $image)
if ((Get-FileHash -LiteralPath $destination).Hash -ne $fixedHash) {
    throw 'The saved reference DLL failed verification.'
}
Write-Output (Join-Path $out 'BinaryAssetBuilder.exe')
