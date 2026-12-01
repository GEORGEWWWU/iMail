param(
    [string]$Sdk = $env:ANDROID_SDK_ROOT,
    [string]$Ndk = $env:ANDROID_NDK_HOME,
    [string]$Jdk = $env:JAVA_HOME,
    [string]$Keystore,
    [string]$KeyAlias = "imail-android"
)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root "dist"
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "I:/RustCache/cargo-target" }

Push-Location $root
try {
    $target = [IO.Path]::GetFullPath($target)
    $env:CARGO_TARGET_DIR = $target
    $stage = Join-Path $target ("imail-dist-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Force -Path $stage, $dist | Out-Null

    try {
        & "$PSScriptRoot/with-env.cmd" cargo build --release --locked -p imail
        $windowsName = "iMail-Windows-amd64.exe"
        Copy-Item -LiteralPath (Join-Path $target "release/iMail.exe") -Destination (Join-Path $stage $windowsName)

        & "$PSScriptRoot/build-android.ps1" -Sdk $Sdk -Ndk $Ndk -Jdk $Jdk -Keystore $Keystore -KeyAlias $KeyAlias -OutputDirectory $stage
        $names = @($windowsName, "iMail-Android-universal.apk")
        foreach ($name in $names) {
            $source = Join-Path $stage $name
            $destination = Join-Path $dist $name
            try {
                Copy-Item -LiteralPath $source -Destination $destination -Force
            } catch [IO.IOException] {
                # A running Windows executable may deny writes while still permitting a rename.
                if ($name -ne $windowsName -or !(Test-Path -LiteralPath $destination)) { throw }
                $previous = Join-Path $stage "previous-$windowsName"
                Move-Item -LiteralPath $destination -Destination $previous
                try {
                    Copy-Item -LiteralPath $source -Destination $destination
                } catch {
                    Move-Item -LiteralPath $previous -Destination $destination
                    throw
                }
            }
        }

        $checksums = foreach ($name in $names) {
            $hash = (Get-FileHash -LiteralPath (Join-Path $dist $name) -Algorithm SHA256).Hash.ToLowerInvariant()
            "$hash  $name"
        }
        Set-Content -Encoding ascii -LiteralPath (Join-Path $dist "SHA256SUMS.txt") -Value $checksums
        foreach ($name in $names) { Get-Item -LiteralPath (Join-Path $dist $name) }
    } finally {
        foreach ($name in @("iMail-Windows-amd64.exe", "iMail-Android-universal.apk", "SHA256SUMS.txt", "previous-iMail-Windows-amd64.exe")) {
            Remove-Item -LiteralPath (Join-Path $stage $name) -Force -ErrorAction SilentlyContinue
        }
        if (!(Get-ChildItem -LiteralPath $stage -Force)) { Remove-Item -LiteralPath $stage }
    }
} finally { Pop-Location }
