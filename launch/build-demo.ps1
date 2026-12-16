$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
if (!(Test-Path work/app)) {
    New-Item -ItemType Directory work/app | Out-Null
    Copy-Item ../Cargo.lock,../Cargo.toml,../resources,../crates -Destination work/app -Recurse
    New-Item -ItemType Junction -Path work/app/runtime -Target (Resolve-Path ../runtime) | Out-Null
}
$file='crates/vide/src/main.rs'
$s=Get-Content "../$file" -Raw
$pos=$s.IndexOf('self.state.poll();')+'self.state.poll();'.Length
$s.Insert($pos,(Get-Content cues.rs -Raw)) | Set-Content "work/app/$file"
$file='crates/media-library/src/lib.rs'
(Get-Content "../$file" -Raw).Replace('directories::ProjectDirs::from("com", "vide", "vide").map(|p| p.data_local_dir().to_path_buf())','Some(std::env::current_dir().ok()?.join("profile"))') | Set-Content "work/app/$file"
Set-Location work/app
cargo build --release -p vide --offline
if ($LASTEXITCODE) {throw "Capture build failed"}
Copy-Item target/release/vide.exe target/release/vide-take.exe -Force
Set-Location $PSScriptRoot
