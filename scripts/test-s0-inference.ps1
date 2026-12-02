#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'La prueba S0.4 requiere PowerShell 7 y Windows x64.'
}

# Paquete CPU publicado por Microsoft. Solo se extraen las DLL y sus avisos.
$runtimeUri = 'https://files.pythonhosted.org/packages/c4/86/05ed2056f43b27aaf12ebc592ebd9037a26bed315958cf882f43425fd469/onnxruntime-1.31.0-cp313-cp313-win_amd64.whl'
$runtimeSha256 = '73e0165d58ece068c2a8a1c477c90b38e5a8adbbd399fdfdfd4bd79cbc28ff8d'
$artifactEntries = @{
    'onnxruntime/capi/onnxruntime.dll'                  = 'onnxruntime.dll'
    'onnxruntime/capi/onnxruntime_providers_shared.dll' = 'onnxruntime_providers_shared.dll'
    'onnxruntime/LICENSE'                             = 'LICENSE'
    'onnxruntime/ThirdPartyNotices.txt'                = 'ThirdPartyNotices.txt'
    'onnxruntime/Privacy.md'                          = 'Privacy.md'
}
$scratch = [System.IO.Directory]::CreateTempSubdirectory('musubi-s0-inference-')
$archive = Join-Path $scratch.FullName 'onnxruntime.whl'
$repo = Split-Path -Parent $PSScriptRoot

try {
    Invoke-WebRequest -Uri $runtimeUri -OutFile $archive -TimeoutSec 120
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $runtimeSha256) {
        throw 'El SHA-256 del paquete ONNX Runtime 1.31.0 no coincide.'
    }

    $zip = [System.IO.Compression.ZipFile]::OpenRead($archive)
    try {
        foreach ($entryPath in $artifactEntries.Keys) {
            $entry = $zip.GetEntry($entryPath)
            if (!$entry) { throw "Falta $entryPath en el paquete ONNX Runtime 1.31.0." }
            $destination = Join-Path $scratch.FullName $artifactEntries[$entryPath]
            [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destination)
        }
    } finally {
        $zip.Dispose()
    }

    Push-Location -LiteralPath $repo
    try {
        $runtime = Join-Path $scratch.FullName 'onnxruntime.dll'
        $model = Join-Path $repo 'models\downloads\s0-inference-identity'
        cargo run --locked --quiet -p musubi-cli -- init-models
        $cpuResult = @(cargo run --locked --quiet -p musubi-vision --example onnx_smoke -- --runtime $runtime --model $model)
        $cpuResult | ForEach-Object { Write-Output $_ }
        if ('proveedor_solicitado=cpu' -notin $cpuResult -or 'proveedor_activo=cpu' -notin $cpuResult -or 'salida=[-2.0, 0.5, 3.0, 8.0]' -notin $cpuResult) {
            throw 'La prueba CPU no produjo el proveedor y los valores esperados.'
        }

        $fallbackResult = @(cargo run --locked --quiet -p musubi-vision --example onnx_smoke --features cuda -- --runtime $runtime --model $model --provider cuda)
        $fallbackResult | ForEach-Object { Write-Output $_ }
        if ('proveedor_solicitado=cuda' -notin $fallbackResult -or 'proveedor_activo=cpu' -notin $fallbackResult -or 'fallback_cpu=El runtime ONNX cargado no incluye el proveedor cuda' -notin $fallbackResult -or 'salida=[-2.0, 0.5, 3.0, 8.0]' -notin $fallbackResult) {
            throw 'La prueba de respaldo no informó la ausencia de CUDA y el resultado CPU esperado.'
        }
    } finally {
        Pop-Location
    }
} finally {
    # El destino se crea con nombre único en el directorio temporal del proceso.
    $scratch.Refresh()
    if ($scratch.Exists -and !($scratch.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
        $scratch.Delete($true)
    }
}
