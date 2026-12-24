# Builds the app for sharing: dist\Rust Mayhem.exe
# Change the version at the top of Cargo.toml first.
#   pwsh -ExecutionPolicy Bypass -File release.ps1
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

$target = "x86_64-pc-windows-msvc"
$cargoHome = $env:CARGO_HOME ?? (Join-Path $HOME ".cargo")
$rustHome = & rustc --print sysroot
$flags = @(
    # Runs on computers without the Visual C++ runtime.
    "-Ctarget-feature=+crt-static"
    # Otherwise the program contains the paths on this computer, with the name of the user.
    "--remap-path-prefix=$HOME=home"
    "--remap-path-prefix=$rustHome=rust"
    "--remap-path-prefix=$cargoHome=cargo"
    "--remap-path-prefix=$PSScriptRoot=rust-mayhem"
)

# Cargo.lock has the version too.
cargo update --workspace --quiet
if ($LASTEXITCODE -ne 0) { throw "Cargo.lock could not be updated." }
$packages = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages
$version = "v" + ($packages | Where-Object name -eq "mayhem-app").version

$before = $env:CARGO_ENCODED_RUSTFLAGS
try {
    $env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]0x1f
    # Without this feature Tauri makes a development build, which has the project's path in it.
    $features = "tauri/custom-protocol"
    cargo build --release --locked --package mayhem-app --features $features --target $target --target-dir target
    if ($LASTEXITCODE -ne 0) { throw "The build failed." }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $before
}

$program = "target\$target\release\mayhem-app.exe"
$bytes = [IO.File]::ReadAllBytes((Resolve-Path $program))
foreach ($encoding in [Text.Encoding]::Latin1, [Text.Encoding]::Unicode) {
    if ($encoding.GetString($bytes).Contains("Users\$env:USERNAME", "OrdinalIgnoreCase")) {
        throw "The program contains a path with your user name, so it was not copied to dist."
    }
}

# Only the program. config.json has the webhook link in it and must never be shared.
New-Item -ItemType Directory -Force dist | Out-Null
try {
    Copy-Item $program "dist\Rust Mayhem.exe"
} catch [IO.IOException] {
    throw "dist\Rust Mayhem.exe is still open. Close it and run this again."
}
Write-Host "Done: dist\Rust Mayhem.exe is $version"
Write-Host "On GitHub, begin the name of the release with $version, or the app will not find it."
