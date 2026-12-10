# Releases Geode Mobile: tests, builds the APK and publishes it on GitHub as mobile-v<version in mobile/Cargo.toml>.
#   .\mobile\release.ps1            build only, publish nothing
#   .\mobile\release.ps1 -Publish   also create the GitHub release (the commit must be pushed first)
# Always --latest=false: the desktop app's updater reads releases/latest, which must stay a desktop release.
param([switch]$Publish)
$repo = Split-Path $PSScriptRoot
function Stop-Release($why) { Write-Host "Not released: $why" -ForegroundColor Red; exit 1 }

if (-not (Test-Path "$env:USERPROFILE\.android\geode-release.keystore")) { Stop-Release "the release signing key is not on this machine" }
$version = [regex]::Match((Get-Content -Raw "$PSScriptRoot\Cargo.toml"), '(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
if (-not $version) { Stop-Release "no version in mobile/Cargo.toml" }
$tag = "mobile-v$version"

if ($Publish) {
    if (git -C $repo status --porcelain) { Stop-Release "there are uncommitted changes" }
    if (git -C $repo tag --list $tag) { Stop-Release "$tag exists already: raise the version in mobile/Cargo.toml" }
    if (-not (git -C $repo branch --remotes --contains HEAD)) { Stop-Release "this commit is not pushed" }
}

cargo test --release --manifest-path "$PSScriptRoot\Cargo.toml" --lib
if ($LASTEXITCODE) { Stop-Release "tests failed" }
& "$PSScriptRoot\build-apk.ps1"
if ($LASTEXITCODE) { Stop-Release "the APK did not build" }
New-Item -ItemType Directory -Force "$PSScriptRoot\dist" | Out-Null
$apk = "$PSScriptRoot\dist\geode-mobile-$version.apk"
Copy-Item "$PSScriptRoot\target\release\apk\geode_mobile.apk" $apk -Force
Write-Host "Built $apk"

if ($Publish) {
    gh release create $tag $apk --latest=false --target (git -C $repo rev-parse HEAD) --title "Geode Mobile $version" --generate-notes
    if ($LASTEXITCODE) { Stop-Release "gh release create failed" }
}
