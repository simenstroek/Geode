# Builds (and with -Install, installs and starts) the Geode Mobile APK.
# Toolchain lives in %USERPROFILE%\Android (jdk17, sdk with ndk 27.2.12479018); see docs/android-plan.md.
param([switch]$Install)
$root = "$env:USERPROFILE\Android"
$env:JAVA_HOME = "$root\jdk17"
$env:ANDROID_HOME = "$root\sdk"
$env:ANDROID_NDK_ROOT = "$root\sdk\ndk\27.2.12479018"
$env:Path = "$root\jdk17\bin;$root\sdk\platform-tools;$env:Path"

# Signed with the release key when this machine has it (kept outside the repo; back it up: an update installs only
# over an app signed with the same key). Otherwise with the standard Android debug key (public password "android").
$ks = "$env:USERPROFILE\.android\geode-release.keystore"
if (Test-Path $ks) {
    $password = Get-Content -Raw "$env:USERPROFILE\.android\geode-release.password"
} else {
    $ks = "$env:USERPROFILE\.android\debug.keystore"
    $password = "android"
    if (-not (Test-Path $ks)) {
        New-Item -ItemType Directory -Force (Split-Path $ks) | Out-Null
        keytool -genkeypair -keystore $ks -storepass android -alias androiddebugkey -keypass android `
            -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=Android Debug,O=Android,C=US" 2>$null
        if ($LASTEXITCODE) { exit $LASTEXITCODE }
    }
}
$env:CARGO_APK_RELEASE_KEYSTORE = $ks
$env:CARGO_APK_RELEASE_KEYSTORE_PASSWORD = $password

$verb = if ($Install) { "run" } else { "build" }
cargo apk $verb --release --lib --target aarch64-linux-android --manifest-path "$PSScriptRoot\Cargo.toml"
exit $LASTEXITCODE
