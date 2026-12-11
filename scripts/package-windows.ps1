# Compila, firma y empaqueta Super Stream para Windows:
#
#   dist\SuperStream-X.Y.Z-windows-x64-setup.exe         el instalador (Inno Setup)
#   dist\SuperStream-X.Y.Z-windows-x64.zip               la versión portable
#   y sus .sha256
#
# Lo usan las GitHub Actions (.github/workflows/windows.yml y release.yml) y
# se puede lanzar a mano en Windows:
#
#   pwsh scripts\package-windows.ps1                     la versión de Cargo.toml
#   pwsh scripts\package-windows.ps1 -Version 0.2.0-dev  otra etiqueta
#   pwsh scripts\package-windows.ps1 -NoBuild            con el .exe ya compilado
#
# Firma (opcional): con un certificado de firma de código en
# SUPERSTREAM_SIGN_PFX (el .pfx en base64) y su contraseña en
# SUPERSTREAM_SIGN_PASSWORD se firman el .exe, el instalador y el
# desinstalador con signtool (SHA-256 y sello de tiempo). Sin ellos todo queda
# sin firmar y Windows SmartScreen avisa al abrir el instalador la primera vez.
#
# Necesita Inno Setup 6 (ya está en los runners de GitHub; si no, se instala
# con winget o Chocolatey).

param(
    [string]$Version,
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')

if (-not $Version) {
    $Version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value
}
# Inno Setup y los recursos de Windows sólo admiten números: 0.2.0-beta.1 → 0.2.0.0.
if ($Version -notmatch '^(\d+)\.(\d+)\.(\d+)') { throw "Versión no válida: $Version" }
$Numeric = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"

if (-not $NoBuild) {
    cargo build --release -p superstream-windows
    if ($LASTEXITCODE -ne 0) { throw 'cargo build falló' }
}

$dist = Join-Path (Get-Location) 'dist'
$stage = Join-Path $dist 'windows'
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item target/release/superstream.exe (Join-Path $stage 'SuperStream.exe')
Copy-Item LICENSE, NOTICE.md, THIRD_PARTY_LICENSES.md, docs/WINDOWS.md $stage

# ---------- Firma ----------

$signtool = $null
$pfx = $null
if ($env:SUPERSTREAM_SIGN_PFX) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $signtool = Get-ChildItem $kits -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
    if (-not $signtool) { throw 'Hay certificado pero no se encuentra signtool.exe (Windows SDK)' }
    $pfx = Join-Path ([System.IO.Path]::GetTempPath()) 'superstream-sign.pfx'
    [System.IO.File]::WriteAllBytes($pfx, [System.Convert]::FromBase64String($env:SUPERSTREAM_SIGN_PFX))
}
$timestamp = 'http://timestamp.digicert.com'

function Sign-File([string]$path) {
    if (-not $signtool) { return }
    & $signtool sign /fd sha256 /tr $timestamp /td sha256 /d 'Super Stream' /f $pfx /p $env:SUPERSTREAM_SIGN_PASSWORD $path
    if ($LASTEXITCODE -ne 0) { throw "No se pudo firmar $path" }
}

try {
    Sign-File (Join-Path $stage 'SuperStream.exe')

    # ---------- Zip portable ----------

    $zip = Join-Path $dist "SuperStream-$Version-windows-x64.zip"
    Remove-Item $zip -ErrorAction SilentlyContinue
    Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip

    # ---------- Instalador ----------

    $iscc = (Get-Command iscc.exe -ErrorAction SilentlyContinue).Source
    $candidates = @(${env:ProgramFiles(x86)}, $env:ProgramFiles, $(if ($env:LOCALAPPDATA) { Join-Path $env:LOCALAPPDATA 'Programs' })) |
        Where-Object { $_ } | ForEach-Object { Join-Path $_ 'Inno Setup 6\ISCC.exe' }
    if (-not $iscc) { $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1 }
    if (-not $iscc) {
        Write-Host 'Instalando Inno Setup…'
        if (Get-Command winget -ErrorAction SilentlyContinue) {
            winget install --id JRSoftware.InnoSetup -e --silent --accept-package-agreements --accept-source-agreements | Out-Host
        } elseif (Get-Command choco -ErrorAction SilentlyContinue) {
            choco install innosetup -y --no-progress | Out-Host
        }
        $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
        if (-not $iscc) { throw 'No se encuentra Inno Setup 6 (ISCC.exe): instálalo desde https://jrsoftware.org/isdl.php' }
    }

    $isccArgs = @(
        "/DAppVersion=$Version",
        "/DAppVersionNumeric=$Numeric",
        "/DSourceDir=$stage",
        "/DOutputDir=$dist",
        '/Q'
    )
    if ($signtool) {
        # Inno Setup firma con esto el instalador y el desinstalador ($f es el archivo).
        $isccArgs += '/DSign'
        $isccArgs += "/Ssigntool=`$q$signtool`$q sign /fd sha256 /tr $timestamp /td sha256 /d `$qSuper Stream`$q /f `$q$pfx`$q /p `$q$($env:SUPERSTREAM_SIGN_PASSWORD)`$q `$f"
    }
    & $iscc @isccArgs 'resources/windows/SuperStream.iss'
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup falló' }
    $setup = Join-Path $dist "SuperStream-$Version-windows-x64-setup.exe"

    foreach ($file in @($setup, $zip)) {
        $name = Split-Path $file -Leaf
        (Get-FileHash $file -Algorithm SHA256).Hash.ToLower() + "  $name" | Set-Content -Encoding ascii "$file.sha256"
    }
    Write-Host "Listo:"
    Write-Host "  $setup"
    Write-Host "  $zip"
} finally {
    if ($pfx) { Remove-Item $pfx -ErrorAction SilentlyContinue }
}
