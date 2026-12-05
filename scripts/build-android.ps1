param(
    [string]$Sdk = $env:ANDROID_SDK_ROOT,
    [string]$Ndk = $env:ANDROID_NDK_HOME,
    [string]$Jdk = $env:JAVA_HOME,
    [string]$Keystore,
    [string]$KeyAlias = "imail-android",
    [string]$OutputDirectory,
    [switch]$Arm64Only,
    [switch]$SkipNative
)
$ErrorActionPreference = "Stop"
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path -Parent $PSScriptRoot
if (!$Sdk) { $Sdk = "I:/AndroidDev/sdk" }
if (!$Ndk) { $Ndk = Join-Path $Sdk "ndk/27.2.12479018" }
if (!$Jdk) { $Jdk = (Get-ChildItem "I:/AndroidDev/jdk" -Directory | Select-Object -First 1).FullName }
$env:JAVA_HOME = $Jdk
if (!$env:CARGO_HOME) { $env:CARGO_HOME = "I:/RustCache/cargo-home" }
if (!$env:RUSTUP_HOME) { $env:RUSTUP_HOME = "I:/RustCache/rustup" }
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "I:/RustCache/cargo-target" }
$env:TEMP = "I:/RustCache/temp"
$env:TMP = $env:TEMP
$env:PATH = "$env:CARGO_HOME/bin;$Jdk/bin;$env:PATH"
$previousOpenSslPerl = $env:OPENSSL_SRC_PERL
$toolchain = Join-Path $Ndk "toolchains/llvm/prebuilt/windows-x86_64/bin"
$tools = Join-Path $Sdk "build-tools/36.0.0"
$jar = Join-Path $Sdk "platforms/android-36/android.jar"
$work = Join-Path $env:CARGO_TARGET_DIR "imail-apk"
$dist = if ($OutputDirectory) { [IO.Path]::GetFullPath($OutputDirectory) } else { Join-Path $root "dist" }
$source = Join-Path $root "android"
$classes = Join-Path $work "classes"
$zipRoot = Join-Path $work "package"
$resources = Join-Path $work "res"
$raw = Join-Path $resources "raw"
$version = [regex]::Match((Get-Content "$root/Cargo.toml" -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
$versionParts = $version.Split('.')
$versionCode = 10000 * [int]$versionParts[0] + 100 * [int]$versionParts[1] + [int]$versionParts[2]
New-Item -ItemType Directory -Force $work,$dist,$classes,$zipRoot,$raw,"$resources/drawable-nodpi","$resources/values","$resources/drawable-anydpi-v26" | Out-Null
Get-ChildItem $classes -Filter "*.class" -Recurse | Remove-Item
foreach ($directory in @("$resources/drawable-nodpi", "$resources/drawable-anydpi-v26", "$resources/values", $raw)) {
    Get-ChildItem -LiteralPath $directory -File | Remove-Item
}
Copy-Item "$root/assets/imail-icon-256.png" "$resources/drawable-nodpi/imail.png" -Force
Copy-Item "$source/res/values/*.xml" "$resources/values/" -Force
Copy-Item "$source/res/drawable-nodpi/*.xml" "$resources/drawable-nodpi/" -Force
Copy-Item "$source/res/drawable-anydpi-v26/*.xml" "$resources/drawable-anydpi-v26/" -Force
foreach ($icon in Get-ChildItem "$root/assets/providers/*.svg") {
    [xml]$svg = Get-Content $icon.FullName -Raw
    $path = $svg.SelectSingleNode('//*[local-name()="path"]').GetAttribute("d")
    $viewBox = $svg.DocumentElement.GetAttribute("viewBox") -split '\s+'
    $vector = @"
<vector xmlns:android="http://schemas.android.com/apk/res/android" android:width="24dp"
    android:height="24dp" android:viewportWidth="$($viewBox[2])" android:viewportHeight="$($viewBox[3])">
    <path android:fillColor="#FFFFFFFF" android:pathData="$path"/>
</vector>
"@
    Set-Content -Encoding utf8 "$resources/drawable-nodpi/provider_$($icon.BaseName).xml" $vector
}
Copy-Item "$root/assets/sounds/*.wav" $raw -Force

$architectures = @(@{ Target="aarch64-linux-android"; Abi="arm64-v8a"; Clang="aarch64-linux-android23" })
if (!$Arm64Only) {
    $architectures += @{ Target="armv7-linux-androideabi"; Abi="armeabi-v7a"; Clang="armv7a-linux-androideabi23" }
}
Push-Location $root
try {
    $env:OPENSSL_SRC_PERL = if ($env:IMAIL_ANDROID_OPENSSL_PERL) { $env:IMAIL_ANDROID_OPENSSL_PERL } else { "perl" }
    foreach ($arch in $architectures) {
        $target = $arch.Target
        $envTarget = $target.Replace("-","_")
        $linker = Join-Path $toolchain "$($arch.Clang)-clang.cmd"
        [Environment]::SetEnvironmentVariable("CARGO_TARGET_$($envTarget.ToUpperInvariant())_LINKER", $linker)
        [Environment]::SetEnvironmentVariable("CC_$envTarget", (Join-Path $toolchain "clang.exe").Replace('\', '/'))
        [Environment]::SetEnvironmentVariable("CFLAGS_$envTarget", "--target=$($arch.Clang)")
        [Environment]::SetEnvironmentVariable("AR_$envTarget", (Join-Path $toolchain "llvm-ar.exe").Replace('\', '/'))
        [Environment]::SetEnvironmentVariable("RANLIB_$envTarget", (Join-Path $toolchain "llvm-ranlib.exe").Replace('\', '/'))
        $env:RUSTFLAGS = "-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,-z,common-page-size=16384"
        if (!$SkipNative) { cargo build --locked --release -p imail_android --target $target }
        New-Item -ItemType Directory -Force "$zipRoot/lib/$($arch.Abi)" | Out-Null
        Copy-Item "$env:CARGO_TARGET_DIR/$target/release/libimail_android.so" "$zipRoot/lib/$($arch.Abi)/" -Force
    }
    & "$tools/aapt2.exe" compile --dir $resources -o "$work/resources.zip"
    & "$tools/aapt2.exe" link --manifest "$source/AndroidManifest.xml" -I $jar --min-sdk-version 23 --target-sdk-version 36 --version-code $versionCode --version-name $version --java $work -o "$work/unsigned.apk" "$work/resources.zip"
    $javaFiles = @(Get-ChildItem "$source/java" -File -Filter "*.java" -Recurse | Select-Object -ExpandProperty FullName)
    & "$Jdk/bin/javac.exe" -encoding UTF-8 --release 8 -classpath $jar -d $classes "$work/com/imail/app/R.java" @javaFiles
    $classFiles = @(Get-ChildItem $classes -File -Filter "*.class" -Recurse | Select-Object -ExpandProperty FullName)
    & "$tools/d8.bat" --release --min-api 23 --lib $jar --output $zipRoot @classFiles
    Push-Location $zipRoot
    try {
        $packageFiles = @("classes.dex") +
            @($architectures | ForEach-Object { "lib/$($_.Abi)/libimail_android.so" })
        $packageFiles = @($packageFiles | ForEach-Object { ($_ -replace '^\.\\','').Replace('\','/') })
        & "$Jdk/bin/jar.exe" uf0 "$work/unsigned.apk" @packageFiles
    } finally { Pop-Location }
    & "$tools/zipalign.exe" -P 16 -f 4 "$work/unsigned.apk" "$work/aligned.apk"

    if (!$Keystore) {
        $Keystore = Join-Path $env:CARGO_HOME "imail-android-signing.p12"
        $passwordPath = Join-Path $env:CARGO_HOME "imail-android-signing.password"
        if (!(Test-Path $Keystore)) {
            $bytes = New-Object byte[] 32
            $rng = [Security.Cryptography.RandomNumberGenerator]::Create()
            $rng.GetBytes($bytes)
            $rng.Dispose()
            $secret = [Convert]::ToBase64String($bytes)
            Set-Content -Encoding ascii -LiteralPath $passwordPath -Value $secret
            & "$Jdk/bin/keytool.exe" -genkeypair -keystore $Keystore -storetype PKCS12 -alias $KeyAlias -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=iMail Android" -storepass:file $passwordPath
        }
        $passArg = "file:$passwordPath"
    } else {
        if (!$env:IMAIL_ANDROID_KEYSTORE_PASSWORD) { throw "Set IMAIL_ANDROID_KEYSTORE_PASSWORD for the supplied keystore." }
        $passArg = "env:IMAIL_ANDROID_KEYSTORE_PASSWORD"
    }
    $suffix = if ($Arm64Only) { "arm64" } else { "universal" }
    $apk = "$dist/iMail-Android-$suffix.apk"
    & "$tools/apksigner.bat" sign --ks $Keystore --ks-key-alias $KeyAlias --ks-pass $passArg --out "$work/signed.apk" "$work/aligned.apk"
    & "$tools/apksigner.bat" verify --verbose "$work/signed.apk"
    & "$tools/zipalign.exe" -c -P 16 4 "$work/signed.apk"
    Copy-Item "$work/signed.apk" $apk -Force
    $sumPath = Join-Path $dist "SHA256SUMS.txt"
    $lines = @(Get-Content $sumPath -ErrorAction SilentlyContinue | Where-Object { $_ -and $_ -notmatch "iMail-Android-$suffix\.apk$" })
    $lines += "$((Get-FileHash $apk -Algorithm SHA256).Hash.ToLowerInvariant())  $(Split-Path $apk -Leaf)"
    $lines | Set-Content -Encoding ascii $sumPath
    Get-Item $apk | Select-Object FullName,Length
} finally {
    $env:OPENSSL_SRC_PERL = $previousOpenSslPerl
    Pop-Location
}
