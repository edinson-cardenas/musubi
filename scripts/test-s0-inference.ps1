#Requires -Version 7.4
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'La prueba S0.4 requiere PowerShell 7 y Windows x64.'
}

$repo = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $repo
try {
    cargo run --locked --quiet -p musubi-cli -- init-models
    $runtime = Join-Path $repo 'models\downloads\onnxruntime.dll'
    $model = Join-Path $repo 'models\downloads\s0-inference-identity'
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
